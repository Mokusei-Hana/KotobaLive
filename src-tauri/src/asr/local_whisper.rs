use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, OnceLock, RwLock};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use tokio::sync::{mpsc, watch};
use tracing::{debug, info, warn};
use whisper_rs::{FullParams, SamplingStrategy, WhisperContext, WhisperState, WhisperTokenId};

use crate::asr::backend::{
    backend_to_str, load_whisper_context_with_fallback, resolve_backend, ActiveBackendInfo,
    BackendProbe,
};
use crate::asr::hallucination::{
    compute_rms, filter_decoded_segments, sanitize_initial_prompt, DecodedSegment,
};
use crate::asr::vad::{VadRuntimeConfig, VadSegmentEvent, VadSegmenter};
use crate::asr::{AsrEventSink, AsrOutput, AsrProvider, AsrStage, NoopAsrEventSink};
use crate::audio::{AudioChunk, PcmSubscription};
use crate::config::{LocalComputeBackend, VadSettings};
use crate::error::{AppError, AppResult};

const MAX_PENDING_FINALS: usize = 64;
const MAX_GLOSSARY_PROMPT_CHARS: usize = 180;
/// Cap UTF-8 byte length before calling `whisper_ctx.tokenize(text, TOKENIZE_BUF_CAP)`.
/// Whisper uses byte-level BPE (each token consumes >= 1 byte), so `bytes <= 512` guarantees
/// `n_tokens <= 512 < 1024`, avoiding `whisper-rs 0.15.1`'s negative-return `Vec::set_len` UB.
const MAX_GLOSSARY_PROMPT_BYTES: usize = 512;
const TOKENIZE_BUF_CAP: usize = 1024;
const MAX_WHISPER_PROMPT_TOKENS: usize = 224;
const VAD_INPUT_QUEUE_CAP: usize = 512;

#[derive(Debug, Clone)]
pub struct LocalWhisperConfig {
    pub model_path: PathBuf,
    pub language: String,
    pub backend_preference: LocalComputeBackend,
    pub vad: VadSettings,
    pub partial_interval_ms: u32,
    pub initial_glossary_prompt: String,
    pub shared_glossary_prompt: Option<Arc<RwLock<String>>>,
    pub probe_override: Option<BackendProbe>,
}

impl LocalWhisperConfig {
    pub fn new(model_path: PathBuf) -> Self {
        Self {
            model_path,
            language: "ja".to_string(),
            backend_preference: LocalComputeBackend::Auto,
            vad: VadSettings::default(),
            partial_interval_ms: 750,
            initial_glossary_prompt: String::new(),
            shared_glossary_prompt: None,
            probe_override: None,
        }
    }
}

/// Bounded PCM handoff queue between the async broadcast bridge and the `kotoba-vad` thread.
/// Directly closable from `stop()` and `Drop` so `kotoba-vad` never deadlocks on single-threaded
/// Tokio runtimes waiting for an aborted async task to drop its sender.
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
            warn!("VAD intake queue full; evicted oldest 32ms audio chunk");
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

#[derive(Debug)]
struct InferenceJob {
    utterance_id: String,
    stage: AsrStage,
    timestamp_ms: i64,
    duration_ms: u32,
    samples: Vec<f32>,
}

struct QueueInner {
    finals: VecDeque<InferenceJob>,
    latest_partial: Option<InferenceJob>,
    closed: bool,
}

/// Priority inference queue: `Final` utterances always run before `Partial` jobs,
/// and newer `Partial` updates overwrite stale unstarted `Partial` jobs so slow CPUs
/// never build up an inference backlog avalanche.
struct InferenceQueue {
    state: Mutex<QueueInner>,
    ready: Condvar,
}

impl InferenceQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new(QueueInner {
                finals: VecDeque::with_capacity(16),
                latest_partial: None,
                closed: false,
            }),
            ready: Condvar::new(),
        }
    }

    fn push(&self, job: InferenceJob) {
        let mut guard = match self.state.lock() {
            Ok(g) => g,
            Err(_) => return,
        };
        if guard.closed {
            return;
        }
        match job.stage {
            AsrStage::Final => {
                if let Some(pending_partial) = guard.latest_partial.as_ref() {
                    if pending_partial.utterance_id == job.utterance_id
                        || pending_partial.timestamp_ms <= job.timestamp_ms
                    {
                        guard.latest_partial = None;
                    }
                }
                if guard.finals.len() >= MAX_PENDING_FINALS {
                    let dropped = guard.finals.pop_front();
                    warn!(
                        utterance_id = ?dropped.map(|d| d.utterance_id),
                        "Whisper Final queue hit safety cap ({MAX_PENDING_FINALS}); dropped oldest Final"
                    );
                }
                guard.finals.push_back(job);
            }
            AsrStage::Partial => {
                if guard.finals.is_empty() {
                    guard.latest_partial = Some(job);
                }
            }
        }
        self.ready.notify_one();
    }

    fn pop(&self) -> Option<InferenceJob> {
        let mut guard = self.state.lock().ok()?;
        loop {
            if let Some(final_job) = guard.finals.pop_front() {
                return Some(final_job);
            }
            if let Some(partial_job) = guard.latest_partial.take() {
                return Some(partial_job);
            }
            if guard.closed {
                return None;
            }
            guard = self.ready.wait(guard).ok()?;
        }
    }

    fn close_and_clear(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.closed = true;
            guard.latest_partial = None;
            guard.finals.clear();
            self.ready.notify_all();
        }
    }

    fn close_gracefully(&self) {
        if let Ok(mut guard) = self.state.lock() {
            guard.closed = true;
            guard.latest_partial = None;
            self.ready.notify_all();
        }
    }
}

struct RunningPipeline {
    stop_flag: Arc<AtomicBool>,
    stop_tx: watch::Sender<bool>,
    vad_input: Arc<VadInputQueue>,
    queue: Arc<InferenceQueue>,
    bridge_task: tokio::task::JoinHandle<()>,
    vad_thread: Option<JoinHandle<()>>,
    infer_thread: Option<JoinHandle<()>>,
}

/// Local real-time Japanese ASR provider combining Silero VAD V5 (CPU) and
/// `whisper.cpp` (CUDA / Vulkan / CPU with automatic CPU fallback).
pub struct LocalWhisperProvider {
    config: LocalWhisperConfig,
    glossary_prompt: Arc<RwLock<String>>,
    backend_info: Arc<RwLock<ActiveBackendInfo>>,
    event_sink: Arc<dyn AsrEventSink>,
    running: Option<RunningPipeline>,
}

impl LocalWhisperProvider {
    pub fn new(config: LocalWhisperConfig, event_sink: Arc<dyn AsrEventSink>) -> Self {
        let initial_info = if let Some(ref probe) = config.probe_override {
            resolve_backend(config.backend_preference, probe).info
        } else {
            ActiveBackendInfo {
                requested: backend_to_str(config.backend_preference).to_string(),
                active: "cpu".to_string(),
                device_name: "CPU".to_string(),
                fallback_reason: None,
            }
        };
        let glossary_prompt = match &config.shared_glossary_prompt {
            Some(shared) => Arc::clone(shared),
            None => Arc::new(RwLock::new(config.initial_glossary_prompt.clone())),
        };

        Self {
            config,
            glossary_prompt,
            backend_info: Arc::new(RwLock::new(initial_info)),
            event_sink,
            running: None,
        }
    }

    pub fn with_noop_sink(config: LocalWhisperConfig) -> Self {
        Self::new(config, Arc::new(NoopAsrEventSink))
    }

    pub fn active_backend_info(&self) -> ActiveBackendInfo {
        self.backend_info
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| ActiveBackendInfo {
                requested: "cpu".to_string(),
                active: "cpu".to_string(),
                device_name: "CPU".to_string(),
                fallback_reason: None,
            })
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }
}

#[async_trait]
impl AsrProvider for LocalWhisperProvider {
    fn id(&self) -> &'static str {
        "local_whisper"
    }

    async fn start(
        &mut self,
        mut rx: PcmSubscription,
        tx: mpsc::Sender<AsrOutput>,
    ) -> AppResult<()> {
        if self.running.is_some() {
            self.stop().await?;
        }

        let model_path = self.config.model_path.clone();
        let preference = self.config.backend_preference;
        let probe_override = self.config.probe_override.clone();

        // Probe hardware and load BOTH WhisperContext and WhisperState off Tokio threads so
        // DLL/driver probing and GPU OOM fallback never block the async runtime.
        let (decoder, active_info) = tokio::task::spawn_blocking(move || {
            let probe = probe_override.unwrap_or_else(BackendProbe::detect);
            Engine::load(&model_path, preference, &probe)
        })
        .await
        .map_err(|err| AppError::Asr(format!("Whisper model loader task failed: {err}")))??;

        if let Ok(mut guard) = self.backend_info.write() {
            *guard = active_info.clone();
        }
        self.event_sink.on_backend_status(active_info.clone());

        let stop_flag = Arc::new(AtomicBool::new(false));
        let (stop_tx, mut bridge_stop_rx) = watch::channel(false);
        let vad_input = Arc::new(VadInputQueue::new());
        let queue = Arc::new(InferenceQueue::new());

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

        let vad_config = VadRuntimeConfig {
            settings: self.config.vad.clone(),
            partial_interval_ms: self.config.partial_interval_ms,
        };
        let vad_rx_queue = Arc::clone(&vad_input);
        let vad_queue = Arc::clone(&queue);
        let vad_stop = Arc::clone(&stop_flag);
        let (vad_ready_tx, vad_ready_rx) = std::sync::mpsc::sync_channel::<AppResult<()>>(1);
        let vad_thread =
            match thread::Builder::new()
                .name("kotoba-vad".to_string())
                .spawn(move || {
                    run_vad_loop(vad_config, vad_rx_queue, vad_queue, vad_stop, vad_ready_tx);
                }) {
                Ok(handle) => handle,
                Err(err) => {
                    stop_flag.store(true, Ordering::Release);
                    let _ = stop_tx.send(true);
                    vad_input.close_and_clear();
                    queue.close_and_clear();
                    let _ = bridge_task.await;
                    return Err(AppError::Asr(format!("failed to spawn VAD thread: {err}")));
                }
            };

        let vad_init_result = tokio::task::spawn_blocking(move || vad_ready_rx.recv())
            .await
            .map_err(|err| AppError::Asr(format!("VAD readiness wait failed: {err}")))?;
        match vad_init_result {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                stop_flag.store(true, Ordering::Release);
                let _ = stop_tx.send(true);
                vad_input.close_and_clear();
                queue.close_and_clear();
                let _ = bridge_task.await;
                let _ = tokio::task::spawn_blocking(move || vad_thread.join()).await;
                return Err(err);
            }
            Err(_) => {
                stop_flag.store(true, Ordering::Release);
                let _ = stop_tx.send(true);
                vad_input.close_and_clear();
                queue.close_and_clear();
                let _ = bridge_task.await;
                let _ = tokio::task::spawn_blocking(move || vad_thread.join()).await;
                return Err(AppError::Asr(
                    "Silero VAD thread exited before initialization completed".to_string(),
                ));
            }
        }

        let infer_queue = Arc::clone(&queue);
        let infer_stop = Arc::clone(&stop_flag);
        let glossary_prompt = Arc::clone(&self.glossary_prompt);
        let language = if self.config.language.trim().is_empty() {
            "ja".to_string()
        } else {
            self.config.language.trim().to_string()
        };
        let is_gpu = active_info.active != "cpu";

        let infer_thread = match thread::Builder::new()
            .name("kotoba-whisper".to_string())
            .spawn(move || {
                run_whisper_loop(
                    decoder,
                    is_gpu,
                    language,
                    glossary_prompt,
                    infer_queue,
                    tx,
                    infer_stop,
                );
            }) {
            Ok(handle) => handle,
            Err(err) => {
                stop_flag.store(true, Ordering::Release);
                let _ = stop_tx.send(true);
                vad_input.close_and_clear();
                queue.close_and_clear();
                let _ = bridge_task.await;
                let _ = tokio::task::spawn_blocking(move || vad_thread.join()).await;
                return Err(AppError::Asr(format!(
                    "failed to spawn Whisper thread: {err}"
                )));
            }
        };

        self.running = Some(RunningPipeline {
            stop_flag,
            stop_tx,
            vad_input,
            queue,
            bridge_task,
            vad_thread: Some(vad_thread),
            infer_thread: Some(infer_thread),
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
        pipeline.queue.close_and_clear();

        let _ = pipeline.bridge_task.await;

        let vad_thread = pipeline.vad_thread.take();
        let infer_thread = pipeline.infer_thread.take();

        tokio::task::spawn_blocking(move || {
            if let Some(handle) = vad_thread {
                let _ = handle.join();
            }
            if let Some(handle) = infer_thread {
                let _ = handle.join();
            }
        })
        .await
        .map_err(|err| AppError::Asr(format!("failed to join ASR worker threads: {err}")))?;

        info!("LocalWhisperProvider stopped cleanly");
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
            "Updated Whisper initial_prompt"
        );
        Ok(())
    }
}

impl Drop for LocalWhisperProvider {
    fn drop(&mut self) {
        if let Some(mut pipeline) = self.running.take() {
            // Wake both OS threads directly via shared Condvars BEFORE aborting the Tokio task
            // so synchronous Drop never deadlocks even on a single-threaded Tokio runtime.
            pipeline.stop_flag.store(true, Ordering::Release);
            let _ = pipeline.stop_tx.send(true);
            pipeline.vad_input.close_and_clear();
            pipeline.queue.close_and_clear();
            pipeline.bridge_task.abort();
            if let Some(handle) = pipeline.vad_thread.take() {
                let _ = handle.join();
            }
            if let Some(handle) = pipeline.infer_thread.take() {
                let _ = handle.join();
            }
        }
    }
}

fn run_vad_loop(
    vad_config: VadRuntimeConfig,
    vad_input: Arc<VadInputQueue>,
    queue: Arc<InferenceQueue>,
    stop_flag: Arc<AtomicBool>,
    ready_tx: std::sync::mpsc::SyncSender<AppResult<()>>,
) {
    let mut segmenter = match VadSegmenter::new(vad_config) {
        Ok(seg) => {
            let _ = ready_tx.send(Ok(()));
            seg
        }
        Err(err) => {
            warn!(error = %err, "Failed to create Silero VAD segmenter");
            let _ = ready_tx.send(Err(err));
            queue.close_gracefully();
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
                    queue.push(vad_event_to_job(ev));
                }
            }
            Err(err) => {
                warn!(error = %err, "Silero VAD failed on audio chunk");
            }
        }
    }

    if !stop_flag.load(Ordering::Acquire) {
        if let Some(final_ev) = segmenter.flush() {
            queue.push(vad_event_to_job(final_ev));
        }
        queue.close_gracefully();
    } else {
        queue.close_and_clear();
    }
}

fn vad_event_to_job(ev: VadSegmentEvent) -> InferenceJob {
    match ev {
        VadSegmentEvent::Partial {
            utterance_id,
            timestamp_ms,
            duration_ms,
            samples,
        } => InferenceJob {
            utterance_id,
            stage: AsrStage::Partial,
            timestamp_ms,
            duration_ms,
            samples,
        },
        VadSegmentEvent::Final {
            utterance_id,
            timestamp_ms,
            duration_ms,
            samples,
        } => InferenceJob {
            utterance_id,
            stage: AsrStage::Final,
            timestamp_ms,
            duration_ms,
            samples,
        },
    }
}

/// Truncates a UTF-8 prompt safely to both character and byte budgets so `whisper_ctx.tokenize`
/// with `TOKENIZE_BUF_CAP` (1024) can never exceed buffer capacity or trigger upstream UB.
pub(crate) fn clamp_prompt_for_tokenize(prompt: &str) -> Option<String> {
    let sanitized = sanitize_initial_prompt(prompt, MAX_GLOSSARY_PROMPT_CHARS)?;
    let mut out = String::with_capacity(sanitized.len().min(MAX_GLOSSARY_PROMPT_BYTES));
    for ch in sanitized.chars() {
        if out.len() + ch.len_utf8() > MAX_GLOSSARY_PROMPT_BYTES {
            break;
        }
        out.push(ch);
    }
    if out.is_empty() {
        None
    } else {
        Some(out)
    }
}

pub(crate) enum Engine {
    Native(Decoder),
    Cuda(super::worker::Worker),
}

impl Engine {
    pub(crate) fn load(
        path: &std::path::Path,
        preference: LocalComputeBackend,
        probe: &BackendProbe,
    ) -> AppResult<(Self, ActiveBackendInfo)> {
        let decision = resolve_backend(preference, probe);
        if decision.info.active == "cuda" && !cfg!(feature = "asr-cuda") {
            let attempt = crate::releases::installed()
                .ok_or_else(|| AppError::Asr("组件不可用".into()))
                .and_then(|dir| super::worker::Worker::start(&dir, path));
            match attempt {
                Ok(worker) => return Ok((Self::Cuda(worker), decision.info)),
                Err(err) => {
                    let (ctx, state, mut info) =
                        load_whisper_context_with_fallback(path, LocalComputeBackend::Cpu, probe)?;
                    info.requested = decision.info.requested;
                    info.fallback_reason =
                        Some(format!("CUDA 初始化失败：{err}。可重试或修复组件"));
                    return Ok((Self::Native(Decoder::new(ctx, state)), info));
                }
            }
        }
        let (ctx, state, info) = load_whisper_context_with_fallback(path, preference, probe)?;
        Ok((Self::Native(Decoder::new(ctx, state)), info))
    }
}

pub struct Decoder {
    ctx: WhisperContext,
    state: WhisperState,
    prompt: String,
    tokens: Vec<WhisperTokenId>,
}

impl Decoder {
    pub fn new(ctx: WhisperContext, state: WhisperState) -> Self {
        Self {
            ctx,
            state,
            prompt: String::new(),
            tokens: Vec::new(),
        }
    }

    pub fn decode(
        &mut self,
        samples: &[f32],
        language: &str,
        n_threads: i32,
        prompt_snapshot: String,
        stop_flag: &Arc<AtomicBool>,
    ) -> AppResult<Option<String>> {
        if prompt_snapshot != self.prompt {
            self.tokens = if prompt_snapshot.is_empty() {
                Vec::new()
            } else {
                let mut tokens = self
                    .ctx
                    .tokenize(&prompt_snapshot, TOKENIZE_BUF_CAP)
                    .unwrap_or_default();
                tokens.truncate(MAX_WHISPER_PROMPT_TOKENS);
                tokens
            };
            self.prompt = prompt_snapshot;
            debug!(
                prompt = %self.prompt,
                tokens = self.tokens.len(),
                "Refreshed cached Whisper initial_prompt tokens"
            );
        }

        transcribe_segment(
            &mut self.state,
            samples,
            language,
            n_threads,
            &self.tokens,
            stop_flag,
        )
    }
}

#[allow(clippy::too_many_arguments)]
fn run_whisper_loop(
    mut decoder: Engine,
    is_gpu: bool,
    language: String,
    glossary_prompt: Arc<RwLock<String>>,
    queue: Arc<InferenceQueue>,
    tx: mpsc::Sender<AsrOutput>,
    stop_flag: Arc<AtomicBool>,
) {
    let n_threads = optimal_whisper_threads(is_gpu);
    info!(n_threads, is_gpu, language = %language, "Whisper inference worker started");

    while let Some(job) = queue.pop() {
        if stop_flag.load(Ordering::Acquire) {
            break;
        }

        let prompt_snapshot = glossary_prompt
            .read()
            .ok()
            .and_then(|g| clamp_prompt_for_tokenize(&g))
            .unwrap_or_default();
        let started_at = Instant::now();
        let prompt_applied = !prompt_snapshot.is_empty();
        let decoded = match &mut decoder {
            Engine::Native(native) => native.decode(
                &job.samples,
                &language,
                n_threads,
                prompt_snapshot,
                &stop_flag,
            ),
            Engine::Cuda(worker) => {
                worker.decode(&job.samples, &language, &prompt_snapshot, &stop_flag)
            }
        };
        if stop_flag.load(Ordering::Acquire) {
            break;
        }

        let elapsed_ms = started_at.elapsed().as_millis();
        match decoded {
            Ok(Some(text_ja)) => {
                debug!(
                    utterance_id = %job.utterance_id,
                    stage = ?job.stage,
                    audio_ms = job.duration_ms,
                    infer_ms = elapsed_ms,
                    prompt_applied,
                    text = %text_ja,
                    "Whisper transcription produced output"
                );
                let audio_pcm_16k = match job.stage {
                    AsrStage::Final => Some(job.samples),
                    AsrStage::Partial => None,
                };
                let output = AsrOutput {
                    utterance_id: job.utterance_id,
                    stage: job.stage,
                    text_ja,
                    timestamp_ms: job.timestamp_ms,
                    duration_ms: job.duration_ms,
                    audio_pcm_16k,
                };
                if !send_output_interruptible(&tx, output, &stop_flag) {
                    break;
                }
            }
            Ok(None) => {
                debug!(
                    utterance_id = %job.utterance_id,
                    stage = ?job.stage,
                    audio_ms = job.duration_ms,
                    infer_ms = elapsed_ms,
                    "Whisper output suppressed by hallucination/silence filter"
                );
            }
            Err(err) => {
                warn!(
                    utterance_id = %job.utterance_id,
                    error = %err,
                    "Whisper decoding failed for segment"
                );
            }
        }
    }
}

/// Sends an `AsrOutput` to the downstream channel while polling `stop_flag`, ensuring
/// explicit `stop()` or `Drop` never deadlocks even if the downstream consumer stalls.
fn send_output_interruptible(
    tx: &mpsc::Sender<AsrOutput>,
    output: AsrOutput,
    stop_flag: &AtomicBool,
) -> bool {
    let mut pending = Some(output);
    while let Some(item) = pending.take() {
        if stop_flag.load(Ordering::Acquire) {
            return false;
        }
        match tx.try_send(item) {
            Ok(()) => return true,
            Err(mpsc::error::TrySendError::Closed(_)) => return false,
            Err(mpsc::error::TrySendError::Full(returned)) => {
                if returned.stage == AsrStage::Partial {
                    debug!(
                        utterance_id = %returned.utterance_id,
                        "Dropping Partial Whisper output because downstream channel is full"
                    );
                    return true;
                }
                pending = Some(returned);
                thread::sleep(Duration::from_millis(10));
            }
        }
    }
    true
}

fn intern_language_code(language: &str) -> &'static str {
    match language {
        "ja" => "ja",
        "en" => "en",
        "zh" => "zh",
        "ko" => "ko",
        "auto" => "auto",
        other => Box::leak(other.to_string().into_boxed_str()),
    }
}

/// Caches one `FullParams<'static, 'static>` per language code to avoid `whisper-rs 0.15.1`'s
/// `set_language` leaking a `CString::into_raw()` allocation on every single inference call.
fn cached_base_params(language: &str) -> FullParams<'static, 'static> {
    static PARAMS_CACHE: OnceLock<Mutex<HashMap<String, FullParams<'static, 'static>>>> =
        OnceLock::new();
    let cache = PARAMS_CACHE.get_or_init(|| Mutex::new(HashMap::new()));
    let mut guard = cache.lock().unwrap_or_else(|e| e.into_inner());
    guard
        .entry(language.to_string())
        .or_insert_with(|| {
            let static_lang = intern_language_code(language);
            let mut params = FullParams::new(SamplingStrategy::Greedy { best_of: 1 });
            params.set_language(Some(static_lang));
            params.set_translate(false);
            params.set_no_context(true);
            params.set_no_timestamps(true);
            params.set_single_segment(false);
            params.set_print_special(false);
            params.set_print_progress(false);
            params.set_print_realtime(false);
            params.set_print_timestamps(false);
            params.set_suppress_blank(true);
            params.set_suppress_nst(true);
            params.set_temperature(0.0);
            params.set_temperature_inc(0.2);
            params.set_entropy_thold(2.6);
            params.set_logprob_thold(-1.2);
            params.set_no_speech_thold(0.75);
            params
        })
        .clone()
}

unsafe extern "C" fn whisper_abort_callback(user_data: *mut std::ffi::c_void) -> bool {
    if user_data.is_null() {
        return false;
    }
    let flag = &*(user_data as *const AtomicBool);
    flag.load(Ordering::Acquire)
}

/// Runs a single Whisper inference pass over a 16kHz mono `f32` segment and applies
/// Japanese hallucination mitigation. Exposed inside the crate for offline benchmarking.
pub fn transcribe_segment(
    state: &mut WhisperState,
    samples: &[f32],
    language: &str,
    n_threads: i32,
    prompt_tokens: &[WhisperTokenId],
    stop_flag: &Arc<AtomicBool>,
) -> AppResult<Option<String>> {
    if samples.is_empty() {
        return Ok(None);
    }

    let audio_rms = compute_rms(samples);
    let mut params: FullParams<'static, '_> = cached_base_params(language);
    params.set_n_threads(n_threads);

    // Pass pre-tokenized prompt slices instead of `set_initial_prompt` (which leaks `CString::into_raw`
    // in `whisper-rs 0.15.1` because `FullParams` has no `Drop`).
    if !prompt_tokens.is_empty() {
        params.set_tokens(prompt_tokens);
    }

    // SAFETY: `whisper-rs 0.15.1`'s `set_abort_callback_safe` double-boxes closures into
    // `Box<Box<dyn FnMut()>>` while casting back to `*mut F` (UB + leak). Bind directly to the
    // pinned `AtomicBool` behind `stop_flag`, which outlives `state.full(params, samples)`.
    unsafe {
        params.set_abort_callback(Some(whisper_abort_callback));
        params.set_abort_callback_user_data(Arc::as_ptr(stop_flag) as *mut std::ffi::c_void);
    }

    state
        .full(params, samples)
        .map_err(|err| AppError::Asr(format!("whisper full decode failed: {err}")))?;

    if stop_flag.load(Ordering::Acquire) {
        return Ok(None);
    }

    let mut segments = Vec::new();
    for segment in state.as_iter() {
        let text = segment
            .to_str_lossy()
            .map(|c| c.into_owned())
            .unwrap_or_default();
        let no_speech_prob = segment.no_speech_probability();
        segments.push(DecodedSegment {
            text,
            no_speech_prob,
        });
    }

    Ok(filter_decoded_segments(&segments, audio_rms))
}

pub fn optimal_whisper_threads(is_gpu: bool) -> i32 {
    let logical = std::thread::available_parallelism()
        .map(|n| n.get())
        .unwrap_or(4);
    if is_gpu {
        (logical / 4).clamp(2, 4) as i32
    } else {
        (logical / 2).clamp(2, 8) as i32
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inference_queue_prioritizes_finals_and_evicts_stale_partials() {
        let q = InferenceQueue::new();

        q.push(InferenceJob {
            utterance_id: "u1".to_string(),
            stage: AsrStage::Partial,
            timestamp_ms: 100,
            duration_ms: 600,
            samples: vec![0.1; 16],
        });
        q.push(InferenceJob {
            utterance_id: "u1".to_string(),
            stage: AsrStage::Partial,
            timestamp_ms: 100,
            duration_ms: 1400,
            samples: vec![0.2; 32],
        });
        q.push(InferenceJob {
            utterance_id: "u1".to_string(),
            stage: AsrStage::Final,
            timestamp_ms: 100,
            duration_ms: 1800,
            samples: vec![0.3; 48],
        });
        q.push(InferenceJob {
            utterance_id: "u2".to_string(),
            stage: AsrStage::Partial,
            timestamp_ms: 2000,
            duration_ms: 700,
            samples: vec![0.4; 16],
        });
        q.close_gracefully();

        let first = q.pop().expect("first job should be u1 Final");
        assert_eq!(first.utterance_id, "u1");
        assert_eq!(first.stage, AsrStage::Final);
        assert_eq!(first.duration_ms, 1800);
        assert!(q.pop().is_none());
    }

    #[test]
    fn clamp_prompt_enforces_both_char_and_byte_bounds() {
        let long_ja = "星街すいせい、".repeat(40); // 280 chars, 840 bytes
        let clamped = clamp_prompt_for_tokenize(&long_ja).expect("non-empty clamped prompt");
        assert!(clamped.chars().count() <= MAX_GLOSSARY_PROMPT_CHARS);
        assert!(clamped.len() <= MAX_GLOSSARY_PROMPT_BYTES);
    }

    #[test]
    fn interruptible_send_exits_when_stop_flag_set_on_full_channel() {
        let (tx, _rx) = mpsc::channel::<AsrOutput>(1);
        tx.try_send(AsrOutput {
            utterance_id: "fill".to_string(),
            stage: AsrStage::Final,
            text_ja: "テスト".to_string(),
            timestamp_ms: 0,
            duration_ms: 100,
            audio_pcm_16k: None,
        })
        .unwrap();

        let stop_flag = Arc::new(AtomicBool::new(false));
        let stop_clone = Arc::clone(&stop_flag);
        let killer = thread::spawn(move || {
            thread::sleep(Duration::from_millis(30));
            stop_clone.store(true, Ordering::Release);
        });

        let sent = send_output_interruptible(
            &tx,
            AsrOutput {
                utterance_id: "blocked".to_string(),
                stage: AsrStage::Final,
                text_ja: "次".to_string(),
                timestamp_ms: 100,
                duration_ms: 100,
                audio_pcm_16k: None,
            },
            &stop_flag,
        );
        killer.join().unwrap();
        assert!(
            !sent,
            "must abort cleanly when stop_flag fires on full channel"
        );
    }

    #[test]
    fn vad_input_queue_close_unblocks_worker_without_tokio_poll() {
        let q = Arc::new(VadInputQueue::new());
        let q_worker = Arc::clone(&q);
        let worker = thread::spawn(move || {
            assert!(q_worker.pop().is_none());
        });
        thread::sleep(Duration::from_millis(20));
        q.close_and_clear();
        worker.join().expect("worker exits cleanly on close");
    }
}
