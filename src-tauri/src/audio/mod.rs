pub mod capabilities;
pub mod resampler;
#[cfg(target_os = "windows")]
pub(crate) mod windows_icon;
#[cfg(target_os = "windows")]
pub mod windows_wasapi;

use std::sync::Arc;

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use tracing::warn;

use crate::error::AppResult;

pub use capabilities::{
    detect_capabilities, detect_os_info, ensure_process_loopback_supported, evaluate_capabilities,
    process_loopback_fallback_notice, AudioCaptureCapabilities, MIN_PROCESS_LOOPBACK_BUILD,
};
pub use resampler::{OUTPUT_CHUNK_SAMPLES, TARGET_SAMPLE_RATE};

/// Bounded broadcast capacity: 512 chunks * 32ms (~16.4 seconds of 16kHz mono f32 audio).
pub const PCM_CHANNEL_CAPACITY: usize = 512;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "mode", rename_all = "snake_case")]
pub enum AudioSourceMode {
    SystemDevice {
        #[serde(default)]
        device_id: Option<String>,
    },
    ProcessLoopback {
        pid: u32,
        #[serde(default)]
        window_hwnd: Option<u64>,
    },
    Microphone {
        #[serde(default)]
        device_id: Option<String>,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioOutputDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioInputDevice {
    pub id: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioProcessSession {
    pub pid: u32,
    #[serde(default)]
    pub window_hwnd: Option<u64>,
    pub process_name: String,
    pub display_name: String,
    pub is_active: bool,
    #[serde(default)]
    pub has_audio_session: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub icon_data_url: Option<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AudioChunk {
    pub samples: Vec<f32>, // 16kHz, mono, [-1.0, 1.0]
    pub timestamp_ms: i64,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct AudioLevelEvent {
    pub rms: f32,
    pub peak: f32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AudioRuntimeStatus {
    pub running: bool,
    pub active_mode: Option<AudioSourceMode>,
    pub degraded_from_process: bool,
    pub target_label: Option<String>,
    pub rms_level: f32,
}

impl Default for AudioRuntimeStatus {
    fn default() -> Self {
        Self {
            running: false,
            active_mode: None,
            degraded_from_process: false,
            target_label: None,
            rms_level: 0.0,
        }
    }
}

/// Sink for forwarding throttled level meters and lifecycle status transitions
/// (e.g. to Tauri frontend events or test observers).
pub trait AudioEventSink: Send + Sync + 'static {
    fn on_level(&self, level: AudioLevelEvent);
    fn on_status(&self, status: AudioRuntimeStatus);
}

#[derive(Default)]
pub struct NoopEventSink;

impl AudioEventSink for NoopEventSink {
    fn on_level(&self, _level: AudioLevelEvent) {}
    fn on_status(&self, _status: AudioRuntimeStatus) {}
}

/// Downstream bounded PCM stream consumer for `T04` (local VAD/Whisper) and `T05` (cloud ASR).
/// When the subscriber lags behind, the oldest frames are dropped automatically without
/// backpressuring the audio capture thread.
pub struct PcmSubscription {
    rx: broadcast::Receiver<Arc<AudioChunk>>,
}

impl PcmSubscription {
    pub fn new(rx: broadcast::Receiver<Arc<AudioChunk>>) -> Self {
        Self { rx }
    }

    pub async fn recv(&mut self) -> Option<Arc<AudioChunk>> {
        loop {
            match self.rx.recv().await {
                Ok(chunk) => return Some(chunk),
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    warn!(
                        skipped,
                        "PCM subscriber lagged; dropped oldest 16kHz audio chunks"
                    );
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }

    pub fn blocking_recv(&mut self) -> Option<Arc<AudioChunk>> {
        loop {
            match self.rx.blocking_recv() {
                Ok(chunk) => return Some(chunk),
                Err(broadcast::error::RecvError::Lagged(skipped)) => {
                    warn!(
                        skipped,
                        "PCM subscriber lagged; dropped oldest 16kHz audio chunks"
                    );
                }
                Err(broadcast::error::RecvError::Closed) => return None,
            }
        }
    }

    pub fn try_recv(&mut self) -> Result<Arc<AudioChunk>, broadcast::error::TryRecvError> {
        loop {
            match self.rx.try_recv() {
                Ok(chunk) => return Ok(chunk),
                Err(broadcast::error::TryRecvError::Lagged(skipped)) => {
                    warn!(
                        skipped,
                        "PCM subscriber lagged; dropped oldest 16kHz audio chunks"
                    );
                }
                Err(err) => return Err(err),
            }
        }
    }
}

/// Platform-agnostic audio capture boundary.
/// Windows implements this via WASAPI; future macOS/Linux backends implement the same trait.
pub trait AudioCapture: Send + Sync {
    fn capabilities(&self) -> AudioCaptureCapabilities;
    fn list_output_devices(&self) -> AppResult<Vec<AudioOutputDevice>>;
    fn list_input_devices(&self) -> AppResult<Vec<AudioInputDevice>>;
    fn list_processes(&self) -> AppResult<Vec<AudioProcessSession>>;
    fn start_capture(
        &self,
        source: AudioSourceMode,
        degraded_from_process: bool,
    ) -> AppResult<AudioRuntimeStatus>;
    fn stop_capture(&self) -> AppResult<AudioRuntimeStatus>;
    fn status(&self) -> AudioRuntimeStatus;
    fn subscribe_pcm(&self) -> PcmSubscription;
}

#[cfg(target_os = "windows")]
pub fn create_audio_capture(sink: Arc<dyn AudioEventSink>) -> Arc<dyn AudioCapture> {
    Arc::new(windows_wasapi::WindowsWasapiCapture::new(sink))
}

#[cfg(not(target_os = "windows"))]
pub fn create_audio_capture(_sink: Arc<dyn AudioEventSink>) -> Arc<dyn AudioCapture> {
    Arc::new(UnsupportedAudioCapture::new())
}

#[cfg(not(target_os = "windows"))]
struct UnsupportedAudioCapture {
    pcm_tx: broadcast::Sender<Arc<AudioChunk>>,
}

#[cfg(not(target_os = "windows"))]
impl UnsupportedAudioCapture {
    fn new() -> Self {
        let (pcm_tx, _) = broadcast::channel(PCM_CHANNEL_CAPACITY);
        Self { pcm_tx }
    }
}

#[cfg(not(target_os = "windows"))]
impl AudioCapture for UnsupportedAudioCapture {
    fn capabilities(&self) -> AudioCaptureCapabilities {
        detect_capabilities()
    }

    fn list_output_devices(&self) -> AppResult<Vec<AudioOutputDevice>> {
        Ok(Vec::new())
    }

    fn list_input_devices(&self) -> AppResult<Vec<AudioInputDevice>> {
        Ok(Vec::new())
    }

    fn list_processes(&self) -> AppResult<Vec<AudioProcessSession>> {
        Ok(Vec::new())
    }

    fn start_capture(
        &self,
        _source: AudioSourceMode,
        _degraded_from_process: bool,
    ) -> AppResult<AudioRuntimeStatus> {
        Err(crate::error::AppError::AudioCapture(
            "Audio capture backend is currently implemented for Windows WASAPI only".to_string(),
        ))
    }

    fn stop_capture(&self) -> AppResult<AudioRuntimeStatus> {
        Ok(AudioRuntimeStatus::default())
    }

    fn status(&self) -> AudioRuntimeStatus {
        AudioRuntimeStatus::default()
    }

    fn subscribe_pcm(&self) -> PcmSubscription {
        PcmSubscription::new(self.pcm_tx.subscribe())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn bounded_pcm_subscription_drops_oldest_chunks_without_blocking() {
        let (tx, rx) = broadcast::channel::<Arc<AudioChunk>>(4);
        let mut sub = PcmSubscription::new(rx);

        for idx in 0..10_i64 {
            let _ = tx.send(Arc::new(AudioChunk {
                samples: vec![idx as f32; 4],
                timestamp_ms: idx,
            }));
        }

        // Oldest 6 chunks (0..6) were evicted; subscriber cleanly resumes from chunk 6.
        let first = sub.try_recv().expect("should receive latest buffered chunk");
        assert_eq!(first.timestamp_ms, 6);
        assert_eq!(first.samples[0], 6.0);
    }
}
