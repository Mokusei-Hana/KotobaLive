use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

/// Universally playable WAV audio payload returned to the frontend (WebAudio / `<audio>`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioClipData {
    pub clip_id: String,
    pub mime_type: String,
    pub wav_base64: String,
    pub sample_rate: u32,
    pub duration_ms: u32,
}

#[derive(Default)]
struct PlaybackState {
    playing_id: Option<String>,
    /// Naturally 2-byte aligned WAV payload kept alive for the lifetime of asynchronous
    /// Windows `PlaySoundW(SND_MEMORY | SND_ASYNC)` playback.
    active_wav_words: Option<Box<[u16]>>,
}

/// Zero-dependency native clip playback controller backed by Windows `PlaySoundW` (`winmm.dll`).
/// Safely owns the active WAV memory buffer and stops playback before swapping or dropping buffers.
pub struct PlaybackController {
    state: Mutex<PlaybackState>,
}

impl Default for PlaybackController {
    fn default() -> Self {
        Self::new()
    }
}

impl PlaybackController {
    pub fn new() -> Self {
        Self {
            state: Mutex::new(PlaybackState::default()),
        }
    }

    pub fn playing_id(&self) -> Option<String> {
        self.state
            .lock()
            .ok()
            .and_then(|guard| guard.playing_id.clone())
    }

    /// Starts asynchronous playback of a standard PCM16 WAV buffer, immediately interrupting
    /// any previously playing clip.
    pub fn play_pcm16_wav(&self, clip_id: String, pcm16_wav: &[u8]) -> AppResult<()> {
        if pcm16_wav.len() < 44 {
            return Err(AppError::InvalidInput(
                "WAV buffer too short for playback".to_string(),
            ));
        }

        let mut guard = self
            .state
            .lock()
            .map_err(|_| AppError::Internal("playback lock poisoned".to_string()))?;

        stop_native_playback();
        guard.active_wav_words = None;
        guard.playing_id = None;

        let aligned_words = bytes_to_u16_words(pcm16_wav);
        guard.active_wav_words = Some(aligned_words);

        #[cfg(target_os = "windows")]
        {
            use windows::Win32::Media::Audio::{
                PlaySoundW, SND_ASYNC, SND_MEMORY, SND_NODEFAULT,
            };
            use windows_core::PCWSTR;

            let ptr = guard
                .active_wav_words
                .as_ref()
                .expect("buffer just inserted")
                .as_ptr();
            // SAFETY: `aligned_words` is a 2-byte-aligned valid RIFF/WAVE memory image owned by
            // `PlaybackState` and kept alive until `stop_native_playback()` completes on the next
            // `play`, `stop`, or `Drop`.
            let ok = unsafe {
                PlaySoundW(
                    PCWSTR::from_raw(ptr),
                    None,
                    SND_MEMORY | SND_ASYNC | SND_NODEFAULT,
                )
            };
            if !ok.as_bool() {
                guard.active_wav_words = None;
                return Err(AppError::Internal(
                    "Windows PlaySoundW failed to start audio clip playback".to_string(),
                ));
            }
        }

        guard.playing_id = Some(clip_id);
        Ok(())
    }

    /// Immediately stops any currently playing clip and releases its memory buffer.
    pub fn stop(&self) -> AppResult<()> {
        let mut guard = self
            .state
            .lock()
            .map_err(|_| AppError::Internal("playback lock poisoned".to_string()))?;

        stop_native_playback();
        guard.active_wav_words = None;
        guard.playing_id = None;
        Ok(())
    }
}

impl Drop for PlaybackController {
    fn drop(&mut self) {
        stop_native_playback();
        if let Ok(mut guard) = self.state.lock() {
            guard.active_wav_words = None;
            guard.playing_id = None;
        }
    }
}

fn bytes_to_u16_words(bytes: &[u8]) -> Box<[u16]> {
    let word_len = bytes.len().div_ceil(2);
    let mut words = Vec::with_capacity(word_len);
    for pair in bytes.chunks(2) {
        let lo = pair[0];
        let hi = pair.get(1).copied().unwrap_or(0);
        words.push(u16::from_le_bytes([lo, hi]));
    }
    words.into_boxed_slice()
}

fn stop_native_playback() {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_PURGE};
        use windows_core::PCWSTR;

        // SAFETY: Passing NULL with `SND_PURGE` stops all active waveform sounds played by this process.
        unsafe {
            let _ = PlaySoundW(PCWSTR::null(), None, SND_PURGE);
        }
    }
}
