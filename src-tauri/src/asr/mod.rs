pub(crate) mod worker;
pub mod backend;
pub mod cloud_common;
pub mod deepgram;
pub mod hallucination;
pub mod local_whisper;
pub mod models;
pub mod openai_compat;
pub mod service;
pub mod vad;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use tokio::sync::mpsc;

use crate::audio::PcmSubscription;
use crate::error::AppResult;

pub use backend::{
    load_whisper_context_with_fallback, parse_backend_preference, resolve_backend,
    ActiveBackendInfo, BackendDecision, BackendProbe,
};
pub use cloud_common::{
    encode_wav_pcm16_mono_16k, f32_pcm_to_linear16_le, parse_asr_provider_kind,
    redact_secret_text, sanitize_url_for_log, AsrConnectionState, AsrConnectionStatusEvent,
    ConnectionTestResult, StreamingAudioRingBuffer, DEFAULT_RING_BUFFER_SAMPLES,
    DEFAULT_RING_BUFFER_SECONDS,
};
pub use deepgram::{
    build_deepgram_ws_url, deepgram_supports_keyterm, normalize_keyterms,
    parse_keyterms_from_prompt, test_deepgram_connection, DeepgramConfig, DeepgramProvider,
    MAX_DEEPGRAM_KEYTERMS,
};
pub use local_whisper::{LocalWhisperConfig, LocalWhisperProvider};
pub use models::{
    preset_model_catalog, LocalModelInfo, ModelDownloadProgressEvent, ModelDownloadStatus,
    ModelManager, PresetModelSpec,
};
pub use openai_compat::{
    build_openai_transcription_url, test_openai_compat_connection, OpenAiCompatConfig,
    OpenAiCompatProvider,
};
pub use service::{AsrManager, AsrService};
pub use vad::{VadRuntimeConfig, VadSegmentEvent, VadSegmenter, VAD_FRAME_SAMPLES};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AsrStage {
    Partial,
    Final,
}

#[derive(Debug, Clone)]
pub struct AsrOutput {
    pub utterance_id: String,
    pub stage: AsrStage,
    pub text_ja: String,
    pub timestamp_ms: i64,
    pub duration_ms: u32,
    /// Present only on `AsrStage::Final` for downstream `T11` lightweight audio clip storage.
    pub audio_pcm_16k: Option<Vec<f32>>,
}

/// Lightweight IPC-safe view of `AsrOutput` (omits raw PCM sample buffers).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AsrOutputEvent {
    pub utterance_id: String,
    pub stage: AsrStage,
    pub text_ja: String,
    pub timestamp_ms: i64,
    pub duration_ms: u32,
    pub has_audio_clip: bool,
}

impl From<&AsrOutput> for AsrOutputEvent {
    fn from(value: &AsrOutput) -> Self {
        Self {
            utterance_id: value.utterance_id.clone(),
            stage: value.stage,
            text_ja: value.text_ja.clone(),
            timestamp_ms: value.timestamp_ms,
            duration_ms: value.duration_ms,
            has_audio_clip: value.audio_pcm_16k.is_some(),
        }
    }
}

/// Unified ASR provider boundary shared by local Whisper (`T04`) and cloud providers (`T05`).
#[async_trait]
pub trait AsrProvider: Send + Sync {
    fn id(&self) -> &'static str;
    async fn start(
        &mut self,
        rx: PcmSubscription,
        tx: mpsc::Sender<AsrOutput>,
    ) -> AppResult<()>;
    async fn stop(&mut self) -> AppResult<()>;
    async fn update_glossary_prompt(&mut self, prompt: String) -> AppResult<()>;
    async fn update_glossary_keyterms(&mut self, keyterms: Vec<String>) -> AppResult<()> {
        self.update_glossary_prompt(keyterms.join("\n")).await
    }
}

/// Sink for forwarding ASR backend status, cloud connection status, model download progress,
/// and recognized outputs to Tauri IPC.
pub trait AsrEventSink: Send + Sync + 'static {
    fn on_backend_status(&self, info: ActiveBackendInfo);
    fn on_model_download_progress(&self, progress: ModelDownloadProgressEvent);
    fn on_output(&self, output: AsrOutputEvent);
    fn on_output_with_audio(&self, output: AsrOutput) {
        self.on_output(AsrOutputEvent::from(&output));
    }
    fn on_connection_status(&self, _status: AsrConnectionStatusEvent) {}
    /// Invoked once when an ASR stream starts and before its output forwarder begins delivering utterances.
    fn on_session_started(&self, _provider: &str, _started_at_ms: i64) {}
    /// Invoked after the ASR stream's output channel has fully drained (idempotent on stop/disconnect).
    fn on_session_drained(&self, _provider: &str) {}
}

#[derive(Default)]
pub struct NoopAsrEventSink;

impl AsrEventSink for NoopAsrEventSink {
    fn on_backend_status(&self, _info: ActiveBackendInfo) {}
    fn on_model_download_progress(&self, _progress: ModelDownloadProgressEvent) {}
    fn on_output(&self, _output: AsrOutputEvent) {}
    fn on_connection_status(&self, _status: AsrConnectionStatusEvent) {}
}
