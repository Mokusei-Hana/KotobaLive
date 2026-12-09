use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use reqwest::multipart::{Form, Part};
use reqwest::Client;
use serde::Deserialize;
use tokio::sync::{mpsc, oneshot, watch};
use tracing::{debug, info, warn};
use url::Url;

use crate::asr::cloud_common::{
    encode_wav_pcm16_mono_16k, redact_secret_text, sanitize_url_for_log, AsrConnectionState,
    AsrConnectionStatusEvent, ConnectionTestResult,
};
use crate::asr::hallucination::sanitize_initial_prompt;
use crate::asr::vad::{VadRuntimeConfig, VadSegmentEvent, VadSegmenter};
use crate::asr::{AsrEventSink, AsrOutput, AsrProvider, AsrStage, NoopAsrEventSink};
use crate::audio::{AudioChunk, PcmSubscription, TARGET_SAMPLE_RATE};
use crate::config::{OpenAiAsrConfig, VadSettings};
use crate::error::{AppError, AppResult};

const VAD_INPUT_QUEUE_CAP: usize = 512;
const PENDING_UPLOAD_CAP: usize = 64;
const OPENAI_PROMPT_CHAR_BUDGET: usize = 180;
const MIN_TIMEOUT_MS: u64 = 2_000;
const MAX_TIMEOUT_MS: u64 = 120_000;

#[derive(Debug, Clone)]
pub struct OpenAiCompatConfig {
    pub endpoint: OpenAiAsrConfig,
    pub language: String,
    pub vad: VadSettings,
    pub initial_glossary_prompt: String,
    pub shared_glossary_prompt: Option<Arc<RwLock<String>>>,
}

impl OpenAiCompatConfig {
    pub fn from_endpoint(endpoint: OpenAiAsrConfig, language: String, vad: VadSettings) -> Self {
        Self {
            endpoint,
            language,
            vad,
            initial_glossary_prompt: String::new(),
            shared_glossary_prompt: None,
        }
    }
}

#[derive(Debug, Deserialize)]
struct OpenAiTranscriptionResponse {
    text: String,
}

#[derive(Debug)]
struct PendingSegment {
    utterance_id: String,
    timestamp_ms: i64,
    duration_ms: u32,
    samples: Vec<f32>,
}

struct VadInputQueue {
    state: Mutex<(VecDeque<Arc<AudioChunk>>, bool)>,
    ready: Condvar,
}

impl VadInputQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new((VecDeque::with_capacity(VAD_INPUT_QUEUE_CAP), false)),
            ready: Condvar::new(),
        }
    }

    fn push(&self, chunk: Arc<AudioChunk>) -> bool {
        let Ok(mut guard) = self.state.lock() else {
            return false;
        };
        if guard.1 {
            return false;
        }
        if guard.0.len() >= VAD_INPUT_QUEUE_CAP {
            guard.0.pop_front();
            warn!("OpenAI ASR VAD intake queue full; dropped oldest 32ms chunk");
        }
        guard.0.push_back(chunk);
        self.ready.notify_one();
        true
    }

    fn pop(&self) -> Option<Arc<AudioChunk>> {
        let mut guard = self.state.lock().ok()?;
        loop {
            if let Some(chunk) = guard.0.pop_front() {
                return Some(chunk);
            }
            if guard.1 {
                return None;
            }
            guard = self.ready.wait(guard).ok()?;
        }
    }

    fn close_gracefully(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.1 = true;
            self.ready.notify_all();
        }
    }

    fn close_and_clear(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.1 = true;
            guard.0.clear();
            self.ready.notify_all();
        }
    }
}

struct RunningOpenAiPipeline {
    stop_flag: Arc<AtomicBool>,
    stop_tx: watch::Sender<bool>,
    vad_input: Arc<VadInputQueue>,
    bridge_task: tokio::task::JoinHandle<()>,
    upload_task: tokio::task::JoinHandle<()>,
    vad_thread: Option<JoinHandle<()>>,
}

/// OpenAI-compatible HTTP multipart transcription adapter (`/audio/transcriptions`),
/// reusing `T04`'s Silero VAD V5 to upload speech-bounded in-memory WAV segments.
pub struct OpenAiCompatProvider {
    config: OpenAiCompatConfig,
    glossary_prompt: Arc<RwLock<String>>,
    event_sink: Arc<dyn AsrEventSink>,
    running: Option<RunningOpenAiPipeline>,
}

impl OpenAiCompatProvider {
    pub fn new(config: OpenAiCompatConfig, event_sink: Arc<dyn AsrEventSink>) -> Self {
        let glossary_prompt = match &config.shared_glossary_prompt {
            Some(shared) => Arc::clone(shared),
            None => Arc::new(RwLock::new(config.initial_glossary_prompt.clone())),
        };
        Self {
            config,
            glossary_prompt,
            event_sink,
            running: None,
        }
    }

    pub fn with_noop_sink(config: OpenAiCompatConfig) -> Self {
        Self::new(config, Arc::new(NoopAsrEventSink))
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }
}

pub fn build_openai_transcription_url(base_url: &str) -> AppResult<Url> {
    let trimmed = base_url.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidInput(
            "OpenAI-compatible ASR base_url cannot be empty".to_string(),
        ));
    }

    let mut parsed = Url::parse(trimmed).map_err(|err| {
        AppError::InvalidInput(format!("invalid OpenAI-compatible ASR base_url: {err}"))
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(AppError::InvalidInput(format!(
            "OpenAI-compatible ASR base_url must use http:// or https://, got '{}'",
            parsed.scheme()
        )));
    }
    parsed.set_fragment(None);

    let trimmed_path = parsed.path().trim_end_matches('/');
    if !trimmed_path.ends_with("/audio/transcriptions") {
        let new_path = if trimmed_path.is_empty() {
            "/audio/transcriptions".to_string()
        } else {
            format!("{trimmed_path}/audio/transcriptions")
        };
        parsed.set_path(&new_path);
    }
    Ok(parsed)
}

#[async_trait]
impl AsrProvider for OpenAiCompatProvider {
    fn id(&self) -> &'static str {
        "openai_compatible"
    }

    async fn start(
        &mut self,
        mut rx: PcmSubscription,
        tx: mpsc::Sender<AsrOutput>,
    ) -> AppResult<()> {
        if self.running.is_some() {
            self.stop().await?;
        }

        let endpoint_url = match build_openai_transcription_url(&self.config.endpoint.base_url) {
            Ok(url) => url,
            Err(err) => {
                self.event_sink
                    .on_connection_status(AsrConnectionStatusEvent::new(
                        self.id(),
                        AsrConnectionState::Error,
                        Some(err.to_string()),
                    ));
                return Err(err);
            }
        };
        let model = self.config.endpoint.model.trim().to_string();
        if model.is_empty() {
            let msg = "OpenAI-compatible ASR model cannot be empty".to_string();
            self.event_sink
                .on_connection_status(AsrConnectionStatusEvent::new(
                    self.id(),
                    AsrConnectionState::Error,
                    Some(msg.clone()),
                ));
            return Err(AppError::InvalidInput(msg));
        }

        let timeout_ms = self
            .config
            .endpoint
            .timeout_ms
            .clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
        let client = Client::builder()
            .timeout(Duration::from_millis(timeout_ms))
            .build()
            .map_err(|err| AppError::Asr(format!("failed to build HTTP client: {err}")))?;

        let api_key = self.config.endpoint.api_key.trim().to_string();
        let language = normalize_language(&self.config.language);

        self.event_sink
            .on_connection_status(AsrConnectionStatusEvent::new(
                self.id(),
                AsrConnectionState::Connecting,
                None,
            ));

        let stop_flag = Arc::new(AtomicBool::new(false));
        let (stop_tx, mut bridge_stop_rx) = watch::channel(false);
        let upload_stop_rx = stop_tx.subscribe();
        let vad_input = Arc::new(VadInputQueue::new());
        let (seg_tx, seg_rx) = mpsc::channel::<PendingSegment>(PENDING_UPLOAD_CAP);
        let (vad_ready_tx, vad_ready_rx) = oneshot::channel::<Result<(), String>>();

        let vad_config = VadRuntimeConfig::from(self.config.vad.clone());
        let vad_rx_queue = Arc::clone(&vad_input);
        let vad_stop = Arc::clone(&stop_flag);
        let vad_thread = match thread::Builder::new()
            .name("kotoba-openai-vad".to_string())
            .spawn(move || {
                run_openai_vad_loop(vad_config, vad_rx_queue, seg_tx, vad_stop, vad_ready_tx);
            }) {
            Ok(handle) => handle,
            Err(err) => {
                let msg = format!("failed to spawn OpenAI ASR VAD thread: {err}");
                self.event_sink
                    .on_connection_status(AsrConnectionStatusEvent::new(
                        self.id(),
                        AsrConnectionState::Error,
                        Some(msg.clone()),
                    ));
                return Err(AppError::Asr(msg));
            }
        };

        let vad_init = match vad_ready_rx.await {
            Ok(Ok(())) => Ok(()),
            Ok(Err(msg)) => Err(msg),
            Err(_) => Err("OpenAI ASR VAD 线程在初始化完成前异常退出".to_string()),
        };
        if let Err(msg) = vad_init {
            stop_flag.store(true, Ordering::Release);
            let _ = stop_tx.send(true);
            vad_input.close_and_clear();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = vad_thread.join();
            })
            .await;
            self.event_sink
                .on_connection_status(AsrConnectionStatusEvent::new(
                    self.id(),
                    AsrConnectionState::Error,
                    Some(msg.clone()),
                ));
            return Err(AppError::Asr(msg));
        }

        let bridge_vad_input = Arc::clone(&vad_input);
        let bridge_task = tokio::spawn(async move {
            loop {
                if *bridge_stop_rx.borrow() {
                    break;
                }
                tokio::select! {
                    biased;
                    _ = bridge_stop_rx.wait_for(|&stopped| stopped) => break,
                    maybe_chunk = rx.recv() => {
                        let Some(chunk) = maybe_chunk else {
                            bridge_vad_input.close_gracefully();
                            break;
                        };
                        if !bridge_vad_input.push(chunk) {
                            break;
                        }
                    }
                }
            }
        });

        let safe_url = sanitize_url_for_log(endpoint_url.as_str());
        info!(
            endpoint = %safe_url,
            model = %model,
            language = %language,
            timeout_ms,
            "OpenAiCompatProvider started"
        );

        let glossary_prompt = Arc::clone(&self.glossary_prompt);
        let event_sink = Arc::clone(&self.event_sink);
        let upload_task = tokio::spawn(run_openai_upload_loop(
            client,
            endpoint_url,
            api_key,
            model,
            language,
            glossary_prompt,
            seg_rx,
            tx,
            upload_stop_rx,
            event_sink,
        ));

        self.event_sink
            .on_connection_status(AsrConnectionStatusEvent::new(
                self.id(),
                AsrConnectionState::Connected,
                None,
            ));

        self.running = Some(RunningOpenAiPipeline {
            stop_flag,
            stop_tx,
            vad_input,
            bridge_task,
            upload_task,
            vad_thread: Some(vad_thread),
        });

        Ok(())
    }

    async fn stop(&mut self) -> AppResult<()> {
        let Some(mut pipeline) = self.running.take() else {
            return Ok(());
        };

        pipeline.stop_flag.store(true, Ordering::Release);
        let _ = pipeline.stop_tx.send(true);
        pipeline.vad_input.close_and_clear();

        let _ = pipeline.bridge_task.await;
        let _ = pipeline.upload_task.await;

        let vad_thread = pipeline.vad_thread.take();
        tokio::task::spawn_blocking(move || {
            if let Some(handle) = vad_thread {
                let _ = handle.join();
            }
        })
        .await
        .map_err(|err| AppError::Asr(format!("failed to join OpenAI ASR VAD thread: {err}")))?;

        self.event_sink
            .on_connection_status(AsrConnectionStatusEvent::new(
                self.id(),
                AsrConnectionState::Stopped,
                None,
            ));
        info!("OpenAiCompatProvider stopped cleanly");
        Ok(())
    }

    async fn update_glossary_prompt(&mut self, prompt: String) -> AppResult<()> {
        let mut guard = self
            .glossary_prompt
            .write()
            .map_err(|_| AppError::Internal("glossary prompt lock poisoned".to_string()))?;
        *guard = prompt;
        debug!(
            prompt_len = guard.chars().count(),
            "Updated OpenAI-compatible ASR glossary prompt"
        );
        Ok(())
    }
}

impl Drop for OpenAiCompatProvider {
    fn drop(&mut self) {
        if let Some(mut pipeline) = self.running.take() {
            pipeline.stop_flag.store(true, Ordering::Release);
            let _ = pipeline.stop_tx.send(true);
            pipeline.vad_input.close_and_clear();
            pipeline.bridge_task.abort();
            pipeline.upload_task.abort();
            if let Some(handle) = pipeline.vad_thread.take() {
                let _ = handle.join();
            }
        }
    }
}

fn normalize_language(language: &str) -> String {
    let trimmed = language.trim();
    if trimmed.is_empty() {
        "ja".to_string()
    } else {
        trimmed.to_string()
    }
}

fn run_openai_vad_loop(
    vad_config: VadRuntimeConfig,
    vad_input: Arc<VadInputQueue>,
    seg_tx: mpsc::Sender<PendingSegment>,
    stop_flag: Arc<AtomicBool>,
    ready_tx: oneshot::Sender<Result<(), String>>,
) {
    let mut segmenter = match VadSegmenter::new(vad_config) {
        Ok(seg) => {
            let _ = ready_tx.send(Ok(()));
            seg
        }
        Err(err) => {
            let msg = format!("Silero VAD 初始化失败：{err}");
            warn!(error = %err, "Failed to initialize Silero VAD for OpenAI-compatible ASR");
            let _ = ready_tx.send(Err(msg));
            return;
        }
    };

    while let Some(chunk) = vad_input.pop() {
        if stop_flag.load(Ordering::Acquire) {
            break;
        }
        match segmenter.push_samples(&chunk.samples, chunk.timestamp_ms) {
            Ok(events) => {
                for ev in events {
                    if let VadSegmentEvent::Final {
                        utterance_id,
                        timestamp_ms,
                        duration_ms,
                        samples,
                    } = ev
                    {
                        enqueue_segment(
                            &seg_tx,
                            PendingSegment {
                                utterance_id,
                                timestamp_ms,
                                duration_ms,
                                samples,
                            },
                        );
                    }
                }
            }
            Err(err) => {
                warn!(error = %err, "Silero VAD failed on OpenAI ASR chunk");
            }
        }
    }

    if !stop_flag.load(Ordering::Acquire) {
        if let Some(VadSegmentEvent::Final {
            utterance_id,
            timestamp_ms,
            duration_ms,
            samples,
        }) = segmenter.flush()
        {
            enqueue_segment(
                &seg_tx,
                PendingSegment {
                    utterance_id,
                    timestamp_ms,
                    duration_ms,
                    samples,
                },
            );
        }
    }
}

fn enqueue_segment(seg_tx: &mpsc::Sender<PendingSegment>, seg: PendingSegment) {
    match seg_tx.try_send(seg) {
        Ok(()) => {}
        Err(mpsc::error::TrySendError::Full(dropped)) => {
            warn!(
                utterance_id = %dropped.utterance_id,
                "OpenAI ASR upload queue full; dropped segment to avoid backlog"
            );
        }
        Err(mpsc::error::TrySendError::Closed(_)) => {}
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_openai_upload_loop(
    client: Client,
    endpoint_url: Url,
    api_key: String,
    model: String,
    language: String,
    glossary_prompt: Arc<RwLock<String>>,
    mut seg_rx: mpsc::Receiver<PendingSegment>,
    out_tx: mpsc::Sender<AsrOutput>,
    mut stop_rx: watch::Receiver<bool>,
    event_sink: Arc<dyn AsrEventSink>,
) {
    let safe_url = sanitize_url_for_log(endpoint_url.as_str());
    let mut had_error = false;
    let mut prompt_degraded = false;

    loop {
        let seg = tokio::select! {
            biased;
            _ = stop_rx.wait_for(|&stopped| stopped) => break,
            maybe_seg = seg_rx.recv() => match maybe_seg {
                Some(seg) => seg,
                None => break,
            }
        };

        let mut prompt = if prompt_degraded {
            None
        } else {
            glossary_prompt
                .read()
                .ok()
                .and_then(|g| sanitize_initial_prompt(&g, OPENAI_PROMPT_CHAR_BUDGET))
        };

        let wav_bytes = encode_wav_pcm16_mono_16k(&seg.samples);
        let started_at = Instant::now();
        let req_fut = send_transcription_request(
            &client,
            &endpoint_url,
            &api_key,
            &model,
            &language,
            prompt.as_deref(),
            &wav_bytes,
        );

        let mut result = tokio::select! {
            biased;
            _ = stop_rx.wait_for(|&stopped| stopped) => break,
            res = req_fut => res,
        };

        // If an endpoint/model rejects the optional `prompt` field with HTTP 400/422, retry once
        // without `prompt` and remember the capability fallback for the rest of this session.
        if prompt.is_some() {
            if let Err((Some(400 | 422), ref reason)) = result {
                if reason.to_ascii_lowercase().contains("prompt") {
                    warn!(
                        endpoint = %safe_url,
                        model = %model,
                        error = %reason,
                        "OpenAI-compatible ASR rejected prompt parameter; retrying without prompt"
                    );
                    let retry_fut = send_transcription_request(
                        &client,
                        &endpoint_url,
                        &api_key,
                        &model,
                        &language,
                        None,
                        &wav_bytes,
                    );
                    let retry_res = tokio::select! {
                        biased;
                        _ = stop_rx.wait_for(|&stopped| stopped) => break,
                        res = retry_fut => res,
                    };
                    if retry_res.is_ok() {
                        prompt_degraded = true;
                        prompt = None;
                        result = retry_res;
                    }
                }
            }
        }

        let elapsed_ms = started_at.elapsed().as_millis();
        match result {
            Ok(transcript) => {
                if had_error {
                    had_error = false;
                    event_sink.on_connection_status(AsrConnectionStatusEvent::new(
                        "openai_compatible",
                        AsrConnectionState::Connected,
                        None,
                    ));
                }

                let cleaned = transcript.trim().to_string();
                if cleaned.is_empty() {
                    debug!(
                        utterance_id = %seg.utterance_id,
                        elapsed_ms,
                        "OpenAI-compatible ASR returned empty transcript"
                    );
                    continue;
                }

                debug!(
                    utterance_id = %seg.utterance_id,
                    audio_ms = seg.duration_ms,
                    elapsed_ms,
                    prompt_applied = prompt.is_some(),
                    text = %cleaned,
                    "OpenAI-compatible ASR produced final transcript"
                );

                let output = AsrOutput {
                    utterance_id: seg.utterance_id,
                    stage: AsrStage::Final,
                    text_ja: cleaned,
                    timestamp_ms: seg.timestamp_ms,
                    duration_ms: seg.duration_ms,
                    audio_pcm_16k: Some(seg.samples),
                };

                let sent = tokio::select! {
                    biased;
                    _ = stop_rx.wait_for(|&stopped| stopped) => false,
                    res = out_tx.send(output) => res.is_ok(),
                };
                if !sent {
                    break;
                }
            }
            Err((status_code, reason)) => {
                had_error = true;
                warn!(
                    endpoint = %safe_url,
                    status_code = ?status_code,
                    elapsed_ms,
                    error = %reason,
                    "OpenAI-compatible ASR request failed"
                );
                event_sink.on_connection_status(AsrConnectionStatusEvent::new(
                    "openai_compatible",
                    AsrConnectionState::Error,
                    Some(reason),
                ));
            }
        }
    }
}

async fn send_transcription_request(
    client: &Client,
    endpoint_url: &Url,
    api_key: &str,
    model: &str,
    language: &str,
    prompt: Option<&str>,
    wav_bytes: &[u8],
) -> Result<String, (Option<u16>, String)> {
    let file_part = Part::bytes(wav_bytes.to_vec())
        .file_name("utterance.wav")
        .mime_str("audio/wav")
        .map_err(|err| (None, format!("failed to build multipart audio payload: {err}")))?;

    let mut form = Form::new()
        .part("file", file_part)
        .text("model", model.to_string())
        .text("response_format", "json");

    if !language.is_empty() && !language.eq_ignore_ascii_case("auto") {
        form = form.text("language", language.to_string());
    }
    if let Some(p) = prompt {
        if !p.is_empty() {
            form = form.text("prompt", p.to_string());
        }
    }

    let mut req = client.post(endpoint_url.clone()).multipart(form);
    if !api_key.is_empty() {
        req = req.bearer_auth(api_key);
    }

    let safe_endpoint = sanitize_url_for_log(endpoint_url.as_str());
    let resp = req.send().await.map_err(|err| {
        let is_timeout = err.is_timeout();
        let safe = redact_secret_text(&err.without_url().to_string(), &[api_key]);
        if is_timeout {
            (
                None,
                format!("请求超时：请检查网络或端点可达性 ({safe_endpoint}: {safe})"),
            )
        } else {
            (None, format!("网络请求失败 ({safe_endpoint}): {safe}"))
        }
    })?;

    let status = resp.status();
    let status_code = status.as_u16();
    let body = resp.text().await.map_err(|err| {
        let is_timeout = err.is_timeout();
        let safe = redact_secret_text(&err.without_url().to_string(), &[api_key]);
        if is_timeout {
            (Some(status_code), format!("读取转录响应超时：{safe}"))
        } else {
            (Some(status_code), format!("读取转录响应体失败：{safe}"))
        }
    })?;
    let safe_body = redact_secret_text(body.trim(), &[api_key]);

    if !status.is_success() {
        let message = format_openai_http_error(status_code, &safe_body);
        return Err((Some(status_code), message));
    }

    let parsed = serde_json::from_str::<OpenAiTranscriptionResponse>(&body).map_err(|_| {
        let snippet = extract_error_snippet(&safe_body);
        let detail = if snippet.is_empty() {
            "响应缺少合法的 JSON `text` 字段".to_string()
        } else {
            format!("服务端返回了非标准 JSON 响应：{snippet}")
        };
        (Some(status_code), detail)
    })?;

    Ok(parsed.text)
}

fn format_openai_http_error(status: u16, safe_body: &str) -> String {
    let snippet = extract_error_snippet(safe_body);
    match status {
        401 | 403 => format!("鉴权失败（HTTP {status}）：请检查 API Key 是否有效。{snippet}"),
        404 => format!("接口或模型不存在（HTTP 404）：请检查 Base URL 与模型名称。{snippet}"),
        429 => format!("请求限流或配额不足（HTTP 429）：请检查账户余额或速率限制。{snippet}"),
        400 | 422 => format!("请求参数或模型不可用（HTTP {status}）：{snippet}"),
        500..=599 => format!("云端服务异常（HTTP {status}）：{snippet}"),
        _ => format!("转录请求失败（HTTP {status}）：{snippet}"),
    }
}

fn extract_error_snippet(body: &str) -> String {
    if body.is_empty() {
        return String::new();
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(msg) = val
            .pointer("/error/message")
            .or_else(|| val.get("message"))
            .or_else(|| val.get("detail"))
            .and_then(|v| v.as_str())
        {
            return truncate_chars(msg.trim(), 180);
        }
    }
    truncate_chars(body, 180)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}

/// Tests OpenAI-compatible ASR endpoint reachability, credentials, and model availability
/// using a minimal 300ms in-memory WAV probe against `/audio/transcriptions`.
pub async fn test_openai_compat_connection(
    cfg: &OpenAiAsrConfig,
    language: &str,
) -> ConnectionTestResult {
    let started_at = Instant::now();
    let endpoint_url = match build_openai_transcription_url(&cfg.base_url) {
        Ok(url) => url,
        Err(err) => {
            return ConnectionTestResult {
                ok: false,
                provider: "openai_compatible".to_string(),
                latency_ms: 0,
                status_code: None,
                message: err.to_string(),
            };
        }
    };

    let model = cfg.model.trim();
    if model.is_empty() {
        return ConnectionTestResult {
            ok: false,
            provider: "openai_compatible".to_string(),
            latency_ms: 0,
            status_code: None,
            message: "请先填写转录模型名称（如 gpt-4o-mini-transcribe / whisper-large-v3-turbo）"
                .to_string(),
        };
    }

    let timeout_ms = cfg.timeout_ms.clamp(MIN_TIMEOUT_MS, 20_000);
    let client = match Client::builder()
        .timeout(Duration::from_millis(timeout_ms))
        .build()
    {
        Ok(c) => c,
        Err(err) => {
            return ConnectionTestResult {
                ok: false,
                provider: "openai_compatible".to_string(),
                latency_ms: started_at.elapsed().as_millis() as u64,
                status_code: None,
                message: format!("HTTP 客户端初始化失败：{err}"),
            };
        }
    };

    // 300ms minimal silent WAV (~9.6KB) exceeds OpenAI's 0.1s minimum audio duration.
    let probe_samples = vec![0.0_f32; (TARGET_SAMPLE_RATE as usize * 3) / 10];
    let wav_bytes = encode_wav_pcm16_mono_16k(&probe_samples);
    let api_key = cfg.api_key.trim();
    let lang = normalize_language(language);

    match send_transcription_request(
        &client,
        &endpoint_url,
        api_key,
        model,
        &lang,
        None,
        &wav_bytes,
    )
    .await
    {
        Ok(_) => ConnectionTestResult {
            ok: true,
            provider: "openai_compatible".to_string(),
            latency_ms: started_at.elapsed().as_millis() as u64,
            status_code: Some(200),
            message: format!("连接成功（模型 {model} 可用）"),
        },
        Err((status_code, message)) => ConnectionTestResult {
            ok: false,
            provider: "openai_compatible".to_string(),
            latency_ms: started_at.elapsed().as_millis() as u64,
            status_code,
            message,
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_transcription_url_from_base_or_full_path() {
        assert_eq!(
            build_openai_transcription_url("https://api.openai.com/v1")
                .unwrap()
                .as_str(),
            "https://api.openai.com/v1/audio/transcriptions"
        );
        assert_eq!(
            build_openai_transcription_url("https://api.groq.com/openai/v1/")
                .unwrap()
                .as_str(),
            "https://api.groq.com/openai/v1/audio/transcriptions"
        );
        assert_eq!(
            build_openai_transcription_url("http://127.0.0.1:8080/v1/audio/transcriptions")
                .unwrap()
                .as_str(),
            "http://127.0.0.1:8080/v1/audio/transcriptions"
        );
        assert_eq!(
            build_openai_transcription_url(
                "https://demo.openai.azure.com/openai/deployments/whisper?api-version=2024-06-01#frag"
            )
            .unwrap()
            .as_str(),
            "https://demo.openai.azure.com/openai/deployments/whisper/audio/transcriptions?api-version=2024-06-01"
        );
        assert!(build_openai_transcription_url("wss://api.openai.com/v1").is_err());
    }
}
