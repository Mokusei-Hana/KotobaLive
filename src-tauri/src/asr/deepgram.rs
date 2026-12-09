use std::collections::{HashSet, VecDeque};
use std::sync::{Arc, RwLock};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_util::stream::{SplitSink, SplitStream};
use futures_util::{SinkExt, StreamExt};
use serde::Deserialize;
use tokio::net::TcpStream;
use tokio::sync::{mpsc, watch};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::{HeaderValue, StatusCode};
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{connect_async, MaybeTlsStream, WebSocketStream};
use tracing::{debug, info, warn};
use url::Url;
use uuid::Uuid;

use crate::asr::cloud_common::{
    f32_pcm_to_linear16_le, redact_secret_text, sanitize_url_for_log, AsrConnectionState,
    AsrConnectionStatusEvent, ConnectionTestResult, StreamingAudioRingBuffer,
};
use crate::asr::{AsrEventSink, AsrOutput, AsrProvider, AsrStage, NoopAsrEventSink};
use crate::audio::{AudioChunk, PcmSubscription, TARGET_SAMPLE_RATE};
use crate::config::DeepgramAsrConfig;
use crate::error::{AppError, AppResult};

/// Deepgram Nova-3 hard ceiling is 500 tokens across all keyterms; capping to 50 concise
/// terms and 250 characters keeps Japanese CJK terms well within budget.
pub const MAX_DEEPGRAM_KEYTERMS: usize = 50;
pub const MAX_DEEPGRAM_KEYTERM_CHARS: usize = 250;

const DEFAULT_KEEPALIVE_INTERVAL: Duration = Duration::from_secs(4);
const DEFAULT_CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
const DEFAULT_RECONNECT_BASE_DELAY: Duration = Duration::from_millis(500);
const DEFAULT_RECONNECT_MAX_DELAY: Duration = Duration::from_secs(15);
const WS_WRITE_TIMEOUT: Duration = Duration::from_secs(5);
const CLOSE_STREAM_DRAIN_TIMEOUT: Duration = Duration::from_millis(600);
const CLOSE_STREAM_TOTAL_TIMEOUT: Duration = Duration::from_millis(900);
const CLOSE_FRAME_WRITE_TIMEOUT: Duration = Duration::from_millis(200);
const HEALTHY_SESSION_MIN_DURATION: Duration = Duration::from_secs(5);
const CONFIGURE_ERROR_WINDOW: Duration = Duration::from_secs(5);
const SILENCE_PEAK_THRESHOLD: f32 = 1e-4;
const PRE_ROLL_CHUNKS: usize = 10; // ~320ms at 32ms/chunk to prevent clipping initial syllables

const KEEPALIVE_FRAME: &str = r#"{"type":"KeepAlive"}"#;
const CLOSE_STREAM_FRAME: &str = r#"{"type":"CloseStream"}"#;

type WsStream = WebSocketStream<MaybeTlsStream<TcpStream>>;

#[derive(Debug, Clone)]
pub struct DeepgramConfig {
    pub endpoint: DeepgramAsrConfig,
    pub language: String,
    pub initial_keyterms: Vec<String>,
    pub shared_keyterms: Option<Arc<RwLock<Vec<String>>>>,
    pub keepalive_interval: Duration,
    pub connect_timeout: Duration,
    pub reconnect_base_delay: Duration,
    pub reconnect_max_delay: Duration,
}

impl DeepgramConfig {
    pub fn from_endpoint(endpoint: DeepgramAsrConfig, language: String) -> Self {
        Self {
            endpoint,
            language,
            initial_keyterms: Vec::new(),
            shared_keyterms: None,
            keepalive_interval: DEFAULT_KEEPALIVE_INTERVAL,
            connect_timeout: DEFAULT_CONNECT_TIMEOUT,
            reconnect_base_delay: DEFAULT_RECONNECT_BASE_DELAY,
            reconnect_max_delay: DEFAULT_RECONNECT_MAX_DELAY,
        }
    }
}

#[derive(Debug, Deserialize)]
struct DeepgramInboundMessage {
    #[serde(rename = "type", default)]
    msg_type: String,
    #[serde(default)]
    is_final: bool,
    #[serde(default)]
    speech_final: bool,
    #[serde(default)]
    start: f64,
    #[serde(default)]
    duration: f64,
    #[serde(default)]
    channel: Option<DeepgramChannel>,
    #[serde(default)]
    err_msg: Option<String>,
    #[serde(default)]
    description: Option<String>,
    #[serde(default)]
    message: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeepgramChannel {
    #[serde(default)]
    alternatives: Vec<DeepgramAlternative>,
}

#[derive(Debug, Deserialize)]
struct DeepgramAlternative {
    #[serde(default)]
    transcript: String,
}

#[derive(Debug)]
enum ConnectError {
    Auth { status: u16, message: String },
    KeytermRejected { status: u16, message: String },
    Client { status: u16, message: String },
    Transient { status: Option<u16>, message: String },
}

impl ConnectError {
    fn status_code(&self) -> Option<u16> {
        match self {
            Self::Auth { status, .. }
            | Self::KeytermRejected { status, .. }
            | Self::Client { status, .. } => Some(*status),
            Self::Transient { status, .. } => *status,
        }
    }

    fn message(&self) -> &str {
        match self {
            Self::Auth { message, .. }
            | Self::KeytermRejected { message, .. }
            | Self::Client { message, .. }
            | Self::Transient { message, .. } => message,
        }
    }
}

enum SessionExit {
    Stopped,
    ConfigureFallbackReconnect,
    KeytermDegradeReconnect,
    Reconnect { reason: String, was_healthy: bool },
}

struct RunningDeepgramSession {
    stop_tx: watch::Sender<bool>,
    glossary_tx: watch::Sender<u64>,
    task: tokio::task::JoinHandle<()>,
}

/// Real-time Deepgram Nova-3 WebSocket streaming ASR provider (`linear16` @ 16kHz mono),
/// featuring 30-second ring-buffer PCM alignment, `keyterm` capability negotiation & graceful
/// fallback, silence `KeepAlive`, exponential-backoff reconnect, and clean `CloseStream` teardown.
pub struct DeepgramProvider {
    config: DeepgramConfig,
    keyterms: Arc<RwLock<Vec<String>>>,
    event_sink: Arc<dyn AsrEventSink>,
    running: Option<RunningDeepgramSession>,
}

impl DeepgramProvider {
    pub fn new(config: DeepgramConfig, event_sink: Arc<dyn AsrEventSink>) -> Self {
        let keyterms = match &config.shared_keyterms {
            Some(shared) => Arc::clone(shared),
            None => Arc::new(RwLock::new(normalize_keyterms(&config.initial_keyterms))),
        };
        Self {
            config,
            keyterms,
            event_sink,
            running: None,
        }
    }

    pub fn with_noop_sink(config: DeepgramConfig) -> Self {
        Self::new(config, Arc::new(NoopAsrEventSink))
    }

    pub fn is_running(&self) -> bool {
        self.running.is_some()
    }

    pub fn update_keyterms(&self, terms: Vec<String>) -> AppResult<()> {
        let normalized = normalize_keyterms(&terms);
        let mut guard = self
            .keyterms
            .write()
            .map_err(|_| AppError::Internal("deepgram keyterms lock poisoned".to_string()))?;
        *guard = normalized;
        if let Some(session) = &self.running {
            let next = session.glossary_tx.borrow().wrapping_add(1);
            let _ = session.glossary_tx.send(next);
        }
        Ok(())
    }
}

/// Deepgram Nova-3 models support `keyterm` prompting across monolingual (including `ja`) and
/// `multi` streams; legacy models (`nova-2`, `whisper`, `enhanced`, `base`) do not.
pub fn deepgram_supports_keyterm(model: &str, language: &str) -> bool {
    let model_norm = model.trim().to_ascii_lowercase();
    let lang_norm = language.trim();
    model_norm.starts_with("nova-3") && !lang_norm.is_empty()
}

pub fn normalize_keyterms(raw: &[String]) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let mut total_chars = 0usize;

    for term in raw {
        let trimmed = term.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !seen.insert(trimmed.to_string()) {
            continue;
        }
        let chars = trimmed.chars().count();
        if total_chars + chars > MAX_DEEPGRAM_KEYTERM_CHARS {
            break;
        }
        total_chars += chars;
        out.push(trimmed.to_string());
        if out.len() >= MAX_DEEPGRAM_KEYTERMS {
            break;
        }
    }

    out
}

/// Parses a Whisper-formatted glossary prompt (e.g. `"星街すいせい（ほしまちすいせい）、白雪みぞれ"`)
/// into normalized plain Deepgram keyterms.
pub fn parse_keyterms_from_prompt(prompt: &str) -> Vec<String> {
    let raw: Vec<String> = prompt
        .split(['、', ',', '\n', ';', '；'])
        .filter_map(|part| {
            let stripped = part
                .split(['（', '('])
                .next()
                .unwrap_or(part)
                .trim();
            if stripped.is_empty() {
                None
            } else {
                Some(stripped.to_string())
            }
        })
        .collect();
    normalize_keyterms(&raw)
}

pub fn build_deepgram_ws_url(
    endpoint: &DeepgramAsrConfig,
    language: &str,
    include_keyterms: bool,
    keyterms: &[String],
) -> AppResult<Url> {
    let base = endpoint.base_url.trim();
    if base.is_empty() {
        return Err(AppError::InvalidInput(
            "Deepgram base_url cannot be empty".to_string(),
        ));
    }

    let mut url = Url::parse(base)
        .map_err(|err| AppError::InvalidInput(format!("invalid Deepgram base_url: {err}")))?;
    if !matches!(url.scheme(), "ws" | "wss") {
        return Err(AppError::InvalidInput(format!(
            "Deepgram base_url must use ws:// or wss://, got '{}'",
            url.scheme()
        )));
    }

    let model = if endpoint.model.trim().is_empty() {
        "nova-3"
    } else {
        endpoint.model.trim()
    };
    let lang = if language.trim().is_empty() {
        "ja"
    } else {
        language.trim()
    };

    // Preserve any user-supplied non-managed query parameters while ensuring managed
    // streaming parameters are deterministic and never duplicated.
    const MANAGED_KEYS: &[&str] = &[
        "model",
        "language",
        "encoding",
        "sample_rate",
        "channels",
        "interim_results",
        "punctuate",
        "smart_format",
        "endpointing",
        "keyterm",
    ];
    let preserved: Vec<(String, String)> = url
        .query_pairs()
        .filter(|(k, _)| !MANAGED_KEYS.contains(&k.to_ascii_lowercase().as_str()))
        .map(|(k, v)| (k.into_owned(), v.into_owned()))
        .collect();

    url.set_query(None);
    {
        let mut query = url.query_pairs_mut();
        for (k, v) in preserved {
            query.append_pair(&k, &v);
        }
        query.append_pair("model", model);
        if !lang.eq_ignore_ascii_case("auto") {
            query.append_pair("language", lang);
        }
        query.append_pair("encoding", "linear16");
        query.append_pair("sample_rate", &TARGET_SAMPLE_RATE.to_string());
        query.append_pair("channels", "1");
        query.append_pair("interim_results", "true");
        query.append_pair("punctuate", "true");
        query.append_pair("smart_format", "true");
        if endpoint.endpointing_ms > 0 {
            query.append_pair("endpointing", &endpoint.endpointing_ms.to_string());
        }
        if include_keyterms {
            for term in normalize_keyterms(keyterms) {
                query.append_pair("keyterm", &term);
            }
        }
    }

    Ok(url)
}

#[async_trait]
impl AsrProvider for DeepgramProvider {
    fn id(&self) -> &'static str {
        "deepgram"
    }

    async fn start(
        &mut self,
        rx: PcmSubscription,
        tx: mpsc::Sender<AsrOutput>,
    ) -> AppResult<()> {
        if self.running.is_some() {
            self.stop().await?;
        }

        let api_key = self.config.endpoint.api_key.trim().to_string();
        if api_key.is_empty() {
            let msg = "Deepgram API Key 未配置，请先在设置中填写有效凭证".to_string();
            self.event_sink
                .on_connection_status(AsrConnectionStatusEvent::new(
                    self.id(),
                    AsrConnectionState::Error,
                    Some(msg.clone()),
                ));
            return Err(AppError::InvalidInput(msg));
        }

        // Validate base URL early before emitting connecting state.
        let _ = build_deepgram_ws_url(&self.config.endpoint, &self.config.language, false, &[])?;

        self.event_sink
            .on_connection_status(AsrConnectionStatusEvent::new(
                self.id(),
                AsrConnectionState::Connecting,
                None,
            ));

        let initial_keyterms = self.snapshot_keyterms();
        let (ws_stream, keyterms_degraded) = connect_with_keyterm_fallback(
            &self.config.endpoint,
            &self.config.language,
            &initial_keyterms,
            false,
            self.config.connect_timeout,
        )
        .await
        .map_err(|err| {
            let message = err.message().to_string();
            self.event_sink
                .on_connection_status(AsrConnectionStatusEvent::new(
                    self.id(),
                    AsrConnectionState::Error,
                    Some(message.clone()),
                ));
            AppError::Asr(message)
        })?;

        self.event_sink
            .on_connection_status(AsrConnectionStatusEvent::new(
                self.id(),
                AsrConnectionState::Connected,
                None,
            ));

        let (stop_tx, stop_rx) = watch::channel(false);
        let (glossary_tx, glossary_rx) = watch::channel(0_u64);

        let task = tokio::spawn(run_deepgram_supervisor(
            self.config.clone(),
            Arc::clone(&self.keyterms),
            ws_stream,
            keyterms_degraded,
            rx,
            tx,
            stop_rx,
            glossary_rx,
            Arc::clone(&self.event_sink),
        ));

        self.running = Some(RunningDeepgramSession {
            stop_tx,
            glossary_tx,
            task,
        });

        Ok(())
    }

    async fn stop(&mut self) -> AppResult<()> {
        let Some(session) = self.running.take() else {
            return Ok(());
        };

        let _ = session.stop_tx.send(true);
        let _ = session.task.await;
        info!("DeepgramProvider stopped cleanly");
        Ok(())
    }

    async fn update_glossary_prompt(&mut self, prompt: String) -> AppResult<()> {
        let parsed = parse_keyterms_from_prompt(&prompt);
        self.update_keyterms(parsed)
    }

    async fn update_glossary_keyterms(&mut self, keyterms: Vec<String>) -> AppResult<()> {
        self.update_keyterms(keyterms)
    }
}

impl DeepgramProvider {
    fn snapshot_keyterms(&self) -> Vec<String> {
        self.keyterms
            .read()
            .map(|g| normalize_keyterms(&g))
            .unwrap_or_default()
    }
}

impl Drop for DeepgramProvider {
    fn drop(&mut self) {
        if let Some(session) = self.running.take() {
            let _ = session.stop_tx.send(true);
            session.task.abort();
        }
    }
}

async fn wait_for_stop(stop_rx: &mut watch::Receiver<bool>) {
    let _ = stop_rx.wait_for(|&stopped| stopped).await;
}

#[allow(clippy::too_many_arguments)]
async fn run_deepgram_supervisor(
    config: DeepgramConfig,
    keyterms: Arc<RwLock<Vec<String>>>,
    initial_ws: WsStream,
    mut keyterms_degraded: bool,
    mut pcm_rx: PcmSubscription,
    out_tx: mpsc::Sender<AsrOutput>,
    mut stop_rx: watch::Receiver<bool>,
    mut glossary_rx: watch::Receiver<u64>,
    event_sink: Arc<dyn AsrEventSink>,
) {
    let mut current_ws = Some(initial_ws);
    let mut reconnect_attempt: u32 = 0;
    let mut configure_disabled = false;

    loop {
        if *stop_rx.borrow() {
            event_sink.on_connection_status(AsrConnectionStatusEvent::new(
                "deepgram",
                AsrConnectionState::Stopped,
                None,
            ));
            return;
        }

        let ws = match current_ws.take() {
            Some(ws) => ws,
            None => {
                let delay = if reconnect_attempt == 0 {
                    Duration::ZERO
                } else {
                    let shift = (reconnect_attempt - 1).min(6);
                    let scaled = config
                        .reconnect_base_delay
                        .saturating_mul(1_u32 << shift);
                    scaled.min(config.reconnect_max_delay)
                };

                if !delay.is_zero() {
                    let sleep = tokio::time::sleep(delay);
                    tokio::pin!(sleep);
                    loop {
                        tokio::select! {
                            biased;
                            _ = wait_for_stop(&mut stop_rx) => {
                                event_sink.on_connection_status(AsrConnectionStatusEvent::new(
                                    "deepgram",
                                    AsrConnectionState::Stopped,
                                    None,
                                ));
                                return;
                            }
                            _ = &mut sleep => break,
                            // Drain stale PCM frames while disconnected so we resume on live audio.
                            maybe_chunk = pcm_rx.recv() => {
                                if maybe_chunk.is_none() {
                                    event_sink.on_connection_status(AsrConnectionStatusEvent::new(
                                        "deepgram",
                                        AsrConnectionState::Stopped,
                                        None,
                                    ));
                                    return;
                                }
                            }
                        }
                    }
                }

                let terms = keyterms
                    .read()
                    .map(|g| normalize_keyterms(&g))
                    .unwrap_or_default();

                let connect_fut = connect_with_keyterm_fallback(
                    &config.endpoint,
                    &config.language,
                    &terms,
                    keyterms_degraded,
                    config.connect_timeout,
                );

                let connect_result = tokio::select! {
                    biased;
                    _ = wait_for_stop(&mut stop_rx) => {
                        event_sink.on_connection_status(AsrConnectionStatusEvent::new(
                            "deepgram",
                            AsrConnectionState::Stopped,
                            None,
                        ));
                        return;
                    }
                    res = connect_fut => res,
                };

                match connect_result {
                    Ok((ws, degraded)) => {
                        keyterms_degraded = degraded;
                        event_sink.on_connection_status(AsrConnectionStatusEvent::new(
                            "deepgram",
                            AsrConnectionState::Connected,
                            None,
                        ));
                        ws
                    }
                    Err(err @ (ConnectError::Auth { .. } | ConnectError::Client { .. })) => {
                        let msg = err.message().to_string();
                        warn!(error = %msg, "Deepgram fatal client/auth error; halting reconnect");
                        event_sink.on_connection_status(AsrConnectionStatusEvent::new(
                            "deepgram",
                            AsrConnectionState::Error,
                            Some(msg),
                        ));
                        return;
                    }
                    Err(err) => {
                        reconnect_attempt = reconnect_attempt.saturating_add(1);
                        let msg = err.message().to_string();
                        warn!(
                            attempt = reconnect_attempt,
                            error = %msg,
                            "Deepgram reconnect attempt failed"
                        );
                        event_sink.on_connection_status(AsrConnectionStatusEvent::new(
                            "deepgram",
                            AsrConnectionState::Reconnecting,
                            Some(msg),
                        ));
                        continue;
                    }
                }
            }
        };

        let exit = run_connected_stream(
            ws,
            &config,
            &keyterms,
            keyterms_degraded,
            configure_disabled,
            &mut pcm_rx,
            &out_tx,
            &mut stop_rx,
            &mut glossary_rx,
        )
        .await;

        match exit {
            SessionExit::Stopped => {
                event_sink.on_connection_status(AsrConnectionStatusEvent::new(
                    "deepgram",
                    AsrConnectionState::Stopped,
                    None,
                ));
                return;
            }
            SessionExit::ConfigureFallbackReconnect => {
                configure_disabled = true;
                reconnect_attempt = 0;
                event_sink.on_connection_status(AsrConnectionStatusEvent::new(
                    "deepgram",
                    AsrConnectionState::Reconnecting,
                    Some("Deepgram 服务端不支持运行中 Configure 热更新，正在携最新术语重连".to_string()),
                ));
            }
            SessionExit::KeytermDegradeReconnect => {
                keyterms_degraded = true;
                reconnect_attempt = 0;
                event_sink.on_connection_status(AsrConnectionStatusEvent::new(
                    "deepgram",
                    AsrConnectionState::Reconnecting,
                    Some("Deepgram 服务端拒绝 keyterm 参数，已自动降级重连".to_string()),
                ));
            }
            SessionExit::Reconnect {
                reason,
                was_healthy,
            } => {
                reconnect_attempt = if was_healthy {
                    1
                } else {
                    reconnect_attempt.saturating_add(1)
                };
                warn!(
                    attempt = reconnect_attempt,
                    was_healthy,
                    reason = %reason,
                    "Deepgram WebSocket disconnected; scheduling reconnect"
                );
                event_sink.on_connection_status(AsrConnectionStatusEvent::new(
                    "deepgram",
                    AsrConnectionState::Reconnecting,
                    Some(reason),
                ));
            }
        }
    }
}

enum WsWriteOutcome {
    Sent,
    Stopped,
    Failed(String),
}

async fn send_ws_message_cancellable(
    ws_sink: &mut SplitSink<WsStream, Message>,
    msg: Message,
    stop_rx: &mut watch::Receiver<bool>,
    timeout: Duration,
    api_key: &str,
) -> WsWriteOutcome {
    if *stop_rx.borrow() {
        return WsWriteOutcome::Stopped;
    }
    tokio::select! {
        biased;
        _ = wait_for_stop(stop_rx) => WsWriteOutcome::Stopped,
        res = tokio::time::timeout(timeout, ws_sink.send(msg)) => match res {
            Ok(Ok(())) => WsWriteOutcome::Sent,
            Ok(Err(err)) => WsWriteOutcome::Failed(redact_secret_text(&err.to_string(), &[api_key])),
            Err(_) => WsWriteOutcome::Failed(format!(
                "WebSocket 写入超时（{}ms）",
                timeout.as_millis()
            )),
        }
    }
}

#[allow(clippy::too_many_arguments)]
async fn run_connected_stream(
    ws_stream: WsStream,
    config: &DeepgramConfig,
    keyterms: &Arc<RwLock<Vec<String>>>,
    keyterms_degraded: bool,
    configure_disabled: bool,
    pcm_rx: &mut PcmSubscription,
    out_tx: &mpsc::Sender<AsrOutput>,
    stop_rx: &mut watch::Receiver<bool>,
    glossary_rx: &mut watch::Receiver<u64>,
) -> SessionExit {
    let (mut ws_sink, mut ws_read) = ws_stream.split();
    let mut ring = StreamingAudioRingBuffer::with_default_window();
    let mut current_utterance_id: Option<String> = None;

    let api_key = config.endpoint.api_key.trim();
    let keepalive_interval = config.keepalive_interval.max(Duration::from_millis(50));
    let tick_period =
        (keepalive_interval / 2).clamp(Duration::from_millis(25), Duration::from_secs(1));
    let mut keepalive_ticker = tokio::time::interval(tick_period);
    keepalive_ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    let trailing_silence_limit = Duration::from_millis(
        (u64::from(config.endpoint.endpointing_ms) + 600).max(1_200),
    );
    let connected_at = Instant::now();
    let mut received_valid_frame = false;
    let mut sent_any_audio = false;
    let mut pending_configure_at: Option<Instant> = None;
    let mut last_sent_at = Instant::now();
    let mut last_audible_at: Option<Instant> = None;
    let mut pre_roll: VecDeque<Arc<AudioChunk>> = VecDeque::with_capacity(PRE_ROLL_CHUNKS + 1);
    let mut silence_gate_paused = false;

    let keyterms_active = config.endpoint.enable_keyterms
        && !keyterms_degraded
        && deepgram_supports_keyterm(&config.endpoint.model, &config.language);

    loop {
        if *stop_rx.borrow() {
            graceful_close_stream(
                &mut ws_sink,
                &mut ws_read,
                &ring,
                &mut current_utterance_id,
                out_tx,
                api_key,
            )
            .await;
            return SessionExit::Stopped;
        }

        let is_healthy =
            received_valid_frame || connected_at.elapsed() >= HEALTHY_SESSION_MIN_DURATION;

        // Use fair (non-biased) select so heavy PCM input can never starve inbound Results/Ping/Close frames.
        tokio::select! {
            _ = wait_for_stop(stop_rx) => {
                graceful_close_stream(
                    &mut ws_sink,
                    &mut ws_read,
                    &ring,
                    &mut current_utterance_id,
                    out_tx,
                    api_key,
                )
                .await;
                return SessionExit::Stopped;
            }
            changed = glossary_rx.changed() => {
                if changed.is_ok() && keyterms_active {
                    if configure_disabled {
                        let _ = tokio::time::timeout(
                            CLOSE_FRAME_WRITE_TIMEOUT,
                            ws_sink.send(Message::Close(None)),
                        )
                        .await;
                        return SessionExit::ConfigureFallbackReconnect;
                    }
                    let terms = keyterms
                        .read()
                        .map(|g| normalize_keyterms(&g))
                        .unwrap_or_default();
                    let payload = serde_json::json!({
                        "type": "Configure",
                        "keyterms": terms,
                    });
                    match send_ws_message_cancellable(
                        &mut ws_sink,
                        Message::Text(payload.to_string().into()),
                        stop_rx,
                        WS_WRITE_TIMEOUT,
                        api_key,
                    )
                    .await
                    {
                        WsWriteOutcome::Sent => {
                            pending_configure_at = Some(Instant::now());
                            last_sent_at = Instant::now();
                        }
                        WsWriteOutcome::Stopped => {
                            graceful_close_stream(
                                &mut ws_sink,
                                &mut ws_read,
                                &ring,
                                &mut current_utterance_id,
                                out_tx,
                                api_key,
                            )
                            .await;
                            return SessionExit::Stopped;
                        }
                        WsWriteOutcome::Failed(safe) => {
                            return SessionExit::Reconnect {
                                reason: format!("发送术语热更新失败：{safe}"),
                                was_healthy: is_healthy,
                            };
                        }
                    }
                }
            }
            _ = keepalive_ticker.tick() => {
                if last_sent_at.elapsed() >= keepalive_interval {
                    debug!("Sending Deepgram KeepAlive frame during idle/silence");
                    match send_ws_message_cancellable(
                        &mut ws_sink,
                        Message::Text(KEEPALIVE_FRAME.into()),
                        stop_rx,
                        WS_WRITE_TIMEOUT,
                        api_key,
                    )
                    .await
                    {
                        WsWriteOutcome::Sent => {
                            last_sent_at = Instant::now();
                        }
                        WsWriteOutcome::Stopped => {
                            graceful_close_stream(
                                &mut ws_sink,
                                &mut ws_read,
                                &ring,
                                &mut current_utterance_id,
                                out_tx,
                                api_key,
                            )
                            .await;
                            return SessionExit::Stopped;
                        }
                        WsWriteOutcome::Failed(safe) => {
                            return SessionExit::Reconnect {
                                reason: format!("发送 KeepAlive 失败：{safe}"),
                                was_healthy: is_healthy,
                            };
                        }
                    }
                }
            }
            maybe_chunk = pcm_rx.recv() => {
                let Some(chunk) = maybe_chunk else {
                    graceful_close_stream(
                        &mut ws_sink,
                        &mut ws_read,
                        &ring,
                        &mut current_utterance_id,
                        out_tx,
                        api_key,
                    )
                    .await;
                    return SessionExit::Stopped;
                };

                let now = Instant::now();
                let peak = chunk
                    .samples
                    .iter()
                    .fold(0.0_f32, |acc, &s| acc.max(s.abs()));
                let is_audible = peak >= SILENCE_PEAK_THRESHOLD;

                // Prime every freshly opened Deepgram stream with at least one real audio chunk
                // (even if silent) before engaging silence gating, preventing NET-0001 timeout.
                if !sent_any_audio {
                    match send_audio_chunk_cancellable(&mut ws_sink, &mut ring, &chunk, stop_rx, api_key).await {
                        WsWriteOutcome::Sent => {
                            sent_any_audio = true;
                            last_sent_at = now;
                            if is_audible {
                                last_audible_at = Some(now);
                            }
                        }
                        WsWriteOutcome::Stopped => {
                            graceful_close_stream(
                                &mut ws_sink,
                                &mut ws_read,
                                &ring,
                                &mut current_utterance_id,
                                out_tx,
                                api_key,
                            )
                            .await;
                            return SessionExit::Stopped;
                        }
                        WsWriteOutcome::Failed(safe) => {
                            return SessionExit::Reconnect {
                                reason: format!("推送首帧音频失败：{safe}"),
                                was_healthy: is_healthy,
                            };
                        }
                    }
                    continue;
                }

                if is_audible {
                    last_audible_at = Some(now);
                    if silence_gate_paused {
                        while let Some(prev) = pre_roll.pop_front() {
                            match send_audio_chunk_cancellable(
                                &mut ws_sink,
                                &mut ring,
                                &prev,
                                stop_rx,
                                api_key,
                            )
                            .await
                            {
                                WsWriteOutcome::Sent => {}
                                WsWriteOutcome::Stopped => {
                                    graceful_close_stream(
                                        &mut ws_sink,
                                        &mut ws_read,
                                        &ring,
                                        &mut current_utterance_id,
                                        out_tx,
                                        api_key,
                                    )
                                    .await;
                                    return SessionExit::Stopped;
                                }
                                WsWriteOutcome::Failed(safe) => {
                                    return SessionExit::Reconnect {
                                        reason: format!("推送预卷音频失败：{safe}"),
                                        was_healthy: is_healthy,
                                    };
                                }
                            }
                        }
                        silence_gate_paused = false;
                    }
                    match send_audio_chunk_cancellable(&mut ws_sink, &mut ring, &chunk, stop_rx, api_key).await {
                        WsWriteOutcome::Sent => {
                            last_sent_at = now;
                        }
                        WsWriteOutcome::Stopped => {
                            graceful_close_stream(
                                &mut ws_sink,
                                &mut ws_read,
                                &ring,
                                &mut current_utterance_id,
                                out_tx,
                                api_key,
                            )
                            .await;
                            return SessionExit::Stopped;
                        }
                        WsWriteOutcome::Failed(safe) => {
                            return SessionExit::Reconnect {
                                reason: format!("推送音频帧失败：{safe}"),
                                was_healthy: is_healthy,
                            };
                        }
                    }
                } else {
                    let within_tail = last_audible_at
                        .map(|t| now.saturating_duration_since(t) <= trailing_silence_limit)
                        .unwrap_or(false);
                    if within_tail {
                        match send_audio_chunk_cancellable(&mut ws_sink, &mut ring, &chunk, stop_rx, api_key).await {
                            WsWriteOutcome::Sent => {
                                last_sent_at = now;
                            }
                            WsWriteOutcome::Stopped => {
                                graceful_close_stream(
                                    &mut ws_sink,
                                    &mut ws_read,
                                    &ring,
                                    &mut current_utterance_id,
                                    out_tx,
                                    api_key,
                                )
                                .await;
                                return SessionExit::Stopped;
                            }
                            WsWriteOutcome::Failed(safe) => {
                                return SessionExit::Reconnect {
                                    reason: format!("推送尾音静音帧失败：{safe}"),
                                    was_healthy: is_healthy,
                                };
                            }
                        }
                    } else {
                        silence_gate_paused = true;
                        pre_roll.push_back(chunk);
                        while pre_roll.len() > PRE_ROLL_CHUNKS {
                            pre_roll.pop_front();
                        }
                    }
                }
            }
            maybe_msg = ws_read.next() => {
                let has_recent_configure = pending_configure_at
                    .map(|t| t.elapsed() <= CONFIGURE_ERROR_WINDOW)
                    .unwrap_or(false);
                match maybe_msg {
                    Some(Ok(Message::Text(text))) => {
                        match handle_deepgram_text_message(
                            text.as_str(),
                            &ring,
                            &mut current_utterance_id,
                            out_tx,
                            keyterms_active,
                            has_recent_configure && !configure_disabled,
                            Some(stop_rx),
                            api_key,
                        )
                        .await
                        {
                            InboundAction::Continue { valid_frame } => {
                                if valid_frame {
                                    received_valid_frame = true;
                                }
                            }
                            InboundAction::ConfigureRejected => {
                                let _ = tokio::time::timeout(
                                    CLOSE_FRAME_WRITE_TIMEOUT,
                                    ws_sink.send(Message::Close(None)),
                                )
                                .await;
                                return SessionExit::ConfigureFallbackReconnect;
                            }
                            InboundAction::DegradeKeyterms => {
                                let _ = tokio::time::timeout(
                                    CLOSE_FRAME_WRITE_TIMEOUT,
                                    ws_sink.send(Message::Close(None)),
                                )
                                .await;
                                return SessionExit::KeytermDegradeReconnect;
                            }
                            InboundAction::Stopped | InboundAction::DownstreamClosed => {
                                graceful_close_stream(
                                    &mut ws_sink,
                                    &mut ws_read,
                                    &ring,
                                    &mut current_utterance_id,
                                    out_tx,
                                    api_key,
                                )
                                .await;
                                return SessionExit::Stopped;
                            }
                        }
                    }
                    Some(Ok(Message::Ping(payload))) => {
                        match send_ws_message_cancellable(
                            &mut ws_sink,
                            Message::Pong(payload),
                            stop_rx,
                            WS_WRITE_TIMEOUT,
                            api_key,
                        )
                        .await
                        {
                            WsWriteOutcome::Sent => {}
                            WsWriteOutcome::Stopped => {
                                graceful_close_stream(
                                    &mut ws_sink,
                                    &mut ws_read,
                                    &ring,
                                    &mut current_utterance_id,
                                    out_tx,
                                    api_key,
                                )
                                .await;
                                return SessionExit::Stopped;
                            }
                            WsWriteOutcome::Failed(safe) => {
                                return SessionExit::Reconnect {
                                    reason: format!("回复 Pong 失败：{safe}"),
                                    was_healthy: is_healthy,
                                };
                            }
                        }
                    }
                    Some(Ok(Message::Pong(_))) | Some(Ok(Message::Binary(_))) | Some(Ok(Message::Frame(_))) => {}
                    Some(Ok(Message::Close(frame))) => {
                        let raw_reason = frame
                            .as_ref()
                            .map(|f| redact_secret_text(&f.reason, &[api_key]))
                            .unwrap_or_default();
                        let lower = raw_reason.to_ascii_lowercase();
                        if keyterms_active && lower.contains("keyterm") {
                            if has_recent_configure && !configure_disabled {
                                warn!(reason = %raw_reason, "Deepgram closed connection after Configure; falling back to URL keyterm reconnect");
                                return SessionExit::ConfigureFallbackReconnect;
                            }
                            warn!(reason = %raw_reason, "Deepgram closed connection rejecting keyterm; degrading to no-keyterm mode");
                            return SessionExit::KeytermDegradeReconnect;
                        }
                        let reason = if raw_reason.is_empty() {
                            "服务端关闭了 WebSocket 连接".to_string()
                        } else {
                            format!("服务端关闭连接（{raw_reason}）")
                        };
                        return SessionExit::Reconnect {
                            reason,
                            was_healthy: is_healthy,
                        };
                    }
                    Some(Err(err)) => {
                        let safe = redact_secret_text(&err.to_string(), &[api_key]);
                        return SessionExit::Reconnect {
                            reason: format!("WebSocket 接收异常：{safe}"),
                            was_healthy: is_healthy,
                        };
                    }
                    None => {
                        return SessionExit::Reconnect {
                            reason: "WebSocket 流已结束".to_string(),
                            was_healthy: is_healthy,
                        };
                    }
                }
            }
        }
    }
}

async fn send_audio_chunk_cancellable(
    ws_sink: &mut SplitSink<WsStream, Message>,
    ring: &mut StreamingAudioRingBuffer,
    chunk: &AudioChunk,
    stop_rx: &mut watch::Receiver<bool>,
    api_key: &str,
) -> WsWriteOutcome {
    let bytes = f32_pcm_to_linear16_le(&chunk.samples);
    let outcome = send_ws_message_cancellable(
        ws_sink,
        Message::Binary(bytes.into()),
        stop_rx,
        WS_WRITE_TIMEOUT,
        api_key,
    )
    .await;
    if matches!(outcome, WsWriteOutcome::Sent) {
        // Advance ring buffer strictly in lockstep with bytes transmitted to Deepgram.
        ring.push(&chunk.samples, chunk.timestamp_ms);
    }
    outcome
}

enum InboundAction {
    Continue { valid_frame: bool },
    ConfigureRejected,
    DegradeKeyterms,
    Stopped,
    DownstreamClosed,
}

#[allow(clippy::too_many_arguments)]
async fn handle_deepgram_text_message(
    raw_json: &str,
    ring: &StreamingAudioRingBuffer,
    current_utterance_id: &mut Option<String>,
    out_tx: &mpsc::Sender<AsrOutput>,
    keyterms_active: bool,
    recent_configure: bool,
    stop_rx: Option<&mut watch::Receiver<bool>>,
    api_key: &str,
) -> InboundAction {
    let parsed: DeepgramInboundMessage = match serde_json::from_str(raw_json) {
        Ok(msg) => msg,
        Err(err) => {
            debug!(error = %err, "Ignored unparseable Deepgram text frame");
            return InboundAction::Continue { valid_frame: false };
        }
    };

    match parsed.msg_type.as_str() {
        "Results" => {
            let transcript = parsed
                .channel
                .as_ref()
                .and_then(|c| c.alternatives.first())
                .map(|a| a.transcript.trim())
                .unwrap_or("");

            let is_final_stage = parsed.is_final || parsed.speech_final;
            if transcript.is_empty() {
                if is_final_stage {
                    *current_utterance_id = None;
                }
                return InboundAction::Continue { valid_frame: true };
            }

            let output = if is_final_stage {
                let (pcm_opt, timestamp_ms, duration_ms) =
                    ring.slice_complete_by_seconds(parsed.start, parsed.duration);
                let utterance_id = current_utterance_id
                    .take()
                    .unwrap_or_else(|| Uuid::new_v4().to_string());
                debug!(
                    utterance_id = %utterance_id,
                    start_s = parsed.start,
                    duration_s = parsed.duration,
                    pcm_samples = pcm_opt.as_ref().map(|v| v.len()).unwrap_or(0),
                    has_audio_clip = pcm_opt.is_some(),
                    text = %transcript,
                    "Deepgram Final transcript received"
                );
                AsrOutput {
                    utterance_id,
                    stage: AsrStage::Final,
                    text_ja: transcript.to_string(),
                    timestamp_ms,
                    duration_ms,
                    audio_pcm_16k: pcm_opt,
                }
            } else {
                let (timestamp_ms, duration_ms) =
                    ring.estimate_timing(parsed.start, parsed.duration);
                let utterance_id = current_utterance_id
                    .get_or_insert_with(|| Uuid::new_v4().to_string())
                    .clone();
                AsrOutput {
                    utterance_id,
                    stage: AsrStage::Partial,
                    text_ja: transcript.to_string(),
                    timestamp_ms,
                    duration_ms,
                    audio_pcm_16k: None,
                }
            };

            if let Some(srx) = stop_rx {
                tokio::select! {
                    biased;
                    _ = wait_for_stop(srx) => return InboundAction::Stopped,
                    res = out_tx.send(output) => {
                        if res.is_err() {
                            return InboundAction::DownstreamClosed;
                        }
                    }
                }
            } else if out_tx.send(output).await.is_err() {
                return InboundAction::DownstreamClosed;
            }
            InboundAction::Continue { valid_frame: true }
        }
        "Error" => {
            let detail = parsed
                .err_msg
                .or(parsed.description)
                .or(parsed.message)
                .unwrap_or_else(|| "unknown Deepgram stream error".to_string());
            let safe_detail = redact_secret_text(&detail, &[api_key]);
            warn!(error = %safe_detail, "Deepgram server returned Error frame");

            let lower = safe_detail.to_ascii_lowercase();
            if keyterms_active {
                if recent_configure
                    && (lower.contains("configure")
                        || lower.contains("keyterm")
                        || lower.contains("unsupported")
                        || lower.contains("unknown")
                        || lower.contains("invalid"))
                {
                    warn!("Deepgram rejected mid-stream Configure frame; reconnecting with URL keyterms");
                    return InboundAction::ConfigureRejected;
                }
                if lower.contains("keyterm") {
                    warn!("Deepgram rejected keyterms mid-stream; degrading to no-keyterm mode");
                    return InboundAction::DegradeKeyterms;
                }
            }
            InboundAction::Continue { valid_frame: false }
        }
        "Metadata" | "SpeechStarted" | "UtteranceEnd" => {
            debug!(msg_type = %parsed.msg_type, "Received Deepgram control event");
            InboundAction::Continue { valid_frame: true }
        }
        other => {
            debug!(msg_type = %other, "Received unhandled Deepgram event type");
            InboundAction::Continue { valid_frame: false }
        }
    }
}

async fn graceful_close_stream(
    ws_sink: &mut SplitSink<WsStream, Message>,
    ws_read: &mut SplitStream<WsStream>,
    ring: &StreamingAudioRingBuffer,
    current_utterance_id: &mut Option<String>,
    out_tx: &mpsc::Sender<AsrOutput>,
    api_key: &str,
) {
    debug!("Sending Deepgram CloseStream control frame before teardown");
    let _ = tokio::time::timeout(CLOSE_STREAM_TOTAL_TIMEOUT, async {
        let send_close_stream = tokio::time::timeout(CLOSE_FRAME_WRITE_TIMEOUT, async {
            ws_sink.send(Message::Text(CLOSE_STREAM_FRAME.into())).await?;
            ws_sink.flush().await
        })
        .await;
        if !matches!(send_close_stream, Ok(Ok(()))) {
            return;
        }

        // Briefly drain any trailing Final transcript flushed by CloseStream without blocking teardown.
        let drain_deadline = tokio::time::Instant::now() + CLOSE_STREAM_DRAIN_TIMEOUT;
        loop {
            let remaining = drain_deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match tokio::time::timeout(remaining, ws_read.next()).await {
                Ok(Some(Ok(Message::Text(text)))) => {
                    let action = handle_deepgram_text_message(
                        text.as_str(),
                        ring,
                        current_utterance_id,
                        out_tx,
                        false,
                        false,
                        None,
                        api_key,
                    )
                    .await;
                    if matches!(action, InboundAction::DownstreamClosed) {
                        break;
                    }
                }
                Ok(Some(Ok(Message::Close(_)))) | Ok(None) | Ok(Some(Err(_))) | Err(_) => break,
                Ok(Some(Ok(_))) => {}
            }
        }

        let _ = tokio::time::timeout(CLOSE_FRAME_WRITE_TIMEOUT, async {
            let _ = ws_sink.send(Message::Close(None)).await;
            let _ = ws_sink.flush().await;
        })
        .await;
    })
    .await;
}

async fn connect_with_keyterm_fallback(
    endpoint: &DeepgramAsrConfig,
    language: &str,
    keyterms: &[String],
    already_degraded: bool,
    timeout: Duration,
) -> Result<(WsStream, bool), ConnectError> {
    let normalized_terms = normalize_keyterms(keyterms);
    let can_try_keyterms = endpoint.enable_keyterms
        && !already_degraded
        && !normalized_terms.is_empty()
        && deepgram_supports_keyterm(&endpoint.model, language);

    if endpoint.enable_keyterms
        && !already_degraded
        && !normalized_terms.is_empty()
        && !deepgram_supports_keyterm(&endpoint.model, language)
    {
        warn!(
            model = %endpoint.model,
            language = %language,
            "Selected Deepgram model/language combination does not support keyterm prompting; skipping keyterms"
        );
    }

    if can_try_keyterms {
        match connect_once(endpoint, language, true, &normalized_terms, timeout).await {
            Ok(ws) => return Ok((ws, false)),
            Err(ConnectError::KeytermRejected { status, message }) => {
                warn!(
                    status,
                    error = %message,
                    "Deepgram rejected keyterm parameters; retrying connection without keyterms"
                );
                let ws = connect_once(endpoint, language, false, &[], timeout).await?;
                return Ok((ws, true));
            }
            Err(err) => return Err(err),
        }
    }

    let ws = connect_once(endpoint, language, false, &[], timeout).await?;
    Ok((ws, already_degraded))
}

async fn connect_once(
    endpoint: &DeepgramAsrConfig,
    language: &str,
    include_keyterms: bool,
    keyterms: &[String],
    timeout: Duration,
) -> Result<WsStream, ConnectError> {
    let url = build_deepgram_ws_url(endpoint, language, include_keyterms, keyterms).map_err(
        |err| ConnectError::Client {
            status: 400,
            message: err.to_string(),
        },
    )?;

    let api_key = endpoint.api_key.trim();
    let safe_url = sanitize_url_for_log(url.as_str());
    info!(
        endpoint = %safe_url,
        keyterms_enabled = include_keyterms,
        keyterms_count = if include_keyterms { keyterms.len() } else { 0 },
        "Connecting to Deepgram WebSocket"
    );

    let mut request = url.as_str().into_client_request().map_err(|err| {
        ConnectError::Client {
            status: 400,
            message: format!(
                "构造 Deepgram WebSocket 请求失败：{}",
                redact_secret_text(&err.to_string(), &[api_key])
            ),
        }
    })?;

    let auth_header = HeaderValue::from_str(&format!("Token {api_key}")).map_err(|_| {
        ConnectError::Client {
            status: 400,
            message: "Deepgram API Key 包含非法 HTTP 头字符".to_string(),
        }
    })?;
    request.headers_mut().insert("Authorization", auth_header);

    let connect_result = tokio::time::timeout(timeout, connect_async(request)).await;
    match connect_result {
        Ok(Ok((ws_stream, _resp))) => Ok(ws_stream),
        Ok(Err(tungstenite::Error::Http(resp))) => {
            let status = resp.status();
            let status_code = status.as_u16();
            let body_text = resp
                .body()
                .as_ref()
                .map(|b| String::from_utf8_lossy(b).into_owned())
                .unwrap_or_default();
            let safe_body = redact_secret_text(body_text.trim(), &[api_key]);

            if status == StatusCode::UNAUTHORIZED || status == StatusCode::FORBIDDEN {
                return Err(ConnectError::Auth {
                    status: status_code,
                    message: format!(
                        "鉴权失败（HTTP {status_code}）：请检查 Deepgram API Key 是否正确或已失效。{safe_body}"
                    ),
                });
            }

            if include_keyterms
                && (status == StatusCode::BAD_REQUEST
                    || status == StatusCode::UNPROCESSABLE_ENTITY)
            {
                let lower = safe_body.to_ascii_lowercase();
                if lower.is_empty()
                    || lower.contains("keyterm")
                    || lower.contains("unsupported")
                    || lower.contains("invalid")
                    || lower.contains("bad request")
                    || lower.contains("limit")
                {
                    return Err(ConnectError::KeytermRejected {
                        status: status_code,
                        message: format!("HTTP {status_code}: {safe_body}"),
                    });
                }
            }

            if status == StatusCode::TOO_MANY_REQUESTS {
                return Err(ConnectError::Transient {
                    status: Some(status_code),
                    message: format!("Deepgram 请求限流或余额不足（HTTP 429）：{safe_body}"),
                });
            }

            if status.is_client_error() {
                let reason = match status_code {
                    404 => format!("Deepgram 端点不存在（HTTP 404）：请检查 Base URL。{safe_body}"),
                    400 | 422 => format!(
                        "Deepgram 模型或参数不可用（HTTP {status_code}）：{safe_body}"
                    ),
                    _ => format!("Deepgram 握手被拒（HTTP {status_code}）：{safe_body}"),
                };
                return Err(ConnectError::Client {
                    status: status_code,
                    message: reason,
                });
            }

            Err(ConnectError::Transient {
                status: Some(status_code),
                message: format!("Deepgram 服务端暂不可用（HTTP {status_code}）：{safe_body}"),
            })
        }
        Ok(Err(err)) => {
            let safe = redact_secret_text(&err.to_string(), &[api_key]);
            Err(ConnectError::Transient {
                status: None,
                message: format!("Deepgram 连接失败：{safe}"),
            })
        }
        Err(_) => Err(ConnectError::Transient {
            status: None,
            message: format!(
                "Deepgram 连接超时（{}ms）：请检查网络或代理设置",
                timeout.as_millis()
            ),
        }),
    }
}

/// Tests Deepgram WebSocket connectivity and API Key validity, gracefully sending `CloseStream`
/// immediately after handshake to avoid leaving dangling billable sessions.
pub async fn test_deepgram_connection(
    cfg: &DeepgramAsrConfig,
    language: &str,
    sample_keyterms: &[String],
) -> ConnectionTestResult {
    let started_at = Instant::now();
    if cfg.api_key.trim().is_empty() {
        return ConnectionTestResult {
            ok: false,
            provider: "deepgram".to_string(),
            latency_ms: 0,
            status_code: None,
            message: "请先填写 Deepgram API Key".to_string(),
        };
    }

    if let Err(err) = build_deepgram_ws_url(cfg, language, false, &[]) {
        return ConnectionTestResult {
            ok: false,
            provider: "deepgram".to_string(),
            latency_ms: 0,
            status_code: None,
            message: err.to_string(),
        };
    }

    match connect_with_keyterm_fallback(
        cfg,
        language,
        sample_keyterms,
        false,
        DEFAULT_CONNECT_TIMEOUT,
    )
    .await
    {
        Ok((mut ws, degraded)) => {
            let _ = ws.send(Message::Text(CLOSE_STREAM_FRAME.into())).await;
            let _ = ws.send(Message::Close(None)).await;
            let latency_ms = started_at.elapsed().as_millis() as u64;
            let msg = if degraded {
                format!(
                    "连接成功（模型 {} 可用；当前服务端不支持 keyterm，运行时将自动降级）",
                    cfg.model
                )
            } else {
                format!("连接成功（模型 {} 就绪）", cfg.model)
            };
            ConnectionTestResult {
                ok: true,
                provider: "deepgram".to_string(),
                latency_ms,
                status_code: Some(101),
                message: msg,
            }
        }
        Err(err) => ConnectionTestResult {
            ok: false,
            provider: "deepgram".to_string(),
            latency_ms: started_at.elapsed().as_millis() as u64,
            status_code: err.status_code(),
            message: err.message().to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keyterm_support_matches_nova3_only_and_repeats_query_params() {
        assert!(deepgram_supports_keyterm("nova-3", "ja"));
        assert!(deepgram_supports_keyterm("nova-3-general", "multi"));
        assert!(!deepgram_supports_keyterm("nova-2", "ja"));
        assert!(!deepgram_supports_keyterm("whisper-large", "ja"));

        let cfg = DeepgramAsrConfig {
            base_url: "wss://api.deepgram.com/v1/listen".to_string(),
            api_key: "dg_test_key".to_string(),
            model: "nova-3".to_string(),
            endpointing_ms: 350,
            enable_keyterms: true,
        };
        let terms = vec!["星街すいせい".to_string(), "白雪みぞれ".to_string()];
        let url = build_deepgram_ws_url(&cfg, "ja", true, &terms).expect("build url");
        let pairs: Vec<(String, String)> = url
            .query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect();

        assert!(pairs.contains(&("model".to_string(), "nova-3".to_string())));
        assert!(pairs.contains(&("language".to_string(), "ja".to_string())));
        assert!(pairs.contains(&("encoding".to_string(), "linear16".to_string())));
        assert!(pairs.contains(&("sample_rate".to_string(), "16000".to_string())));
        assert!(pairs.contains(&("interim_results".to_string(), "true".to_string())));
        assert!(pairs.contains(&("punctuate".to_string(), "true".to_string())));
        assert!(pairs.contains(&("smart_format".to_string(), "true".to_string())));
        assert!(pairs.contains(&("endpointing".to_string(), "350".to_string())));

        let keyterm_values: Vec<&str> = pairs
            .iter()
            .filter(|(k, _)| k == "keyterm")
            .map(|(_, v)| v.as_str())
            .collect();
        assert_eq!(keyterm_values, vec!["星街すいせい", "白雪みぞれ"]);
    }

    #[test]
    fn parses_whisper_style_prompt_into_plain_deepgram_keyterms() {
        let terms = parse_keyterms_from_prompt(
            "星街すいせい（ほしまちすいせい）、白雪みぞれ（しらゆきみぞれ）、星屑パレット",
        );
        assert_eq!(
            terms,
            vec!["星街すいせい", "白雪みぞれ", "星屑パレット"]
        );
    }
}
