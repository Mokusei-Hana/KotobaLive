use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};
use tracing::warn;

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
/// Safely owns the active WAV memory buffer and confirms playback has stopped before releasing memory.
pub struct PlaybackController {
    request_seq: AtomicU64,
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
            request_seq: AtomicU64::new(0),
            state: Mutex::new(PlaybackState::default()),
        }
    }

    /// Allocates a new monotonic playback request sequence number, invalidating any earlier
    /// in-flight decode/load calls so they cannot start playback after a newer request or stop.
    pub fn begin_play_request(&self) -> u64 {
        self.request_seq.fetch_add(1, Ordering::AcqRel) + 1
    }

    /// Invalidates all in-flight playback requests without waiting on disk/decode work.
    pub fn invalidate_requests(&self) {
        self.request_seq.fetch_add(1, Ordering::AcqRel);
    }

    pub fn is_request_current(&self, req_seq: u64) -> bool {
        self.request_seq.load(Ordering::Acquire) == req_seq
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
        let req_seq = self.begin_play_request();
        self.play_pcm16_wav_if_current(req_seq, clip_id, pcm16_wav)
    }

    /// Starts asynchronous playback only if `req_seq` is still the latest playback request.
    /// Stale requests (superseded by a newer play, `stop`, cache clear, or shutdown) return `Ok(())`.
    pub fn play_pcm16_wav_if_current(
        &self,
        req_seq: u64,
        clip_id: String,
        pcm16_wav: &[u8],
    ) -> AppResult<()> {
        if pcm16_wav.len() < 44 {
            return Err(AppError::InvalidInput(
                "WAV buffer too short for playback".to_string(),
            ));
        }

        let mut guard = self
            .state
            .lock()
            .map_err(|_| AppError::Internal("playback lock poisoned".to_string()))?;

        if self.request_seq.load(Ordering::Acquire) != req_seq {
            return Ok(());
        }

        if guard.active_wav_words.is_some() && !stop_native_playback() {
            return Err(AppError::Internal(
                "Windows PlaySoundW failed to stop active audio clip before switching".to_string(),
            ));
        }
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
            // `PlaybackState` and kept alive until `stop_native_playback()` confirms playback has
            // stopped on the next `play`, `stop`, or `Drop`.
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

    /// Immediately invalidates pending play requests, stops any currently playing clip,
    /// and releases its memory buffer only after Windows confirms playback has stopped.
    pub fn stop(&self) -> AppResult<()> {
        self.invalidate_requests();

        let mut guard = self
            .state
            .lock()
            .map_err(|_| AppError::Internal("playback lock poisoned".to_string()))?;

        if guard.active_wav_words.is_some() {
            if !stop_native_playback() {
                return Err(AppError::Internal(
                    "Windows PlaySoundW failed to stop active audio playback".to_string(),
                ));
            }
            guard.active_wav_words = None;
        } else {
            let _ = stop_native_playback();
        }
        guard.playing_id = None;
        Ok(())
    }
}

impl Drop for PlaybackController {
    fn drop(&mut self) {
        self.invalidate_requests();
        if let Ok(mut guard) = self.state.lock() {
            if let Some(buf) = guard.active_wav_words.take() {
                if !stop_native_playback() {
                    warn!("PlaySoundW failed to stop during PlaybackController drop; leaking WAV buffer to prevent UAF");
                    std::mem::forget(buf);
                }
            }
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

fn stop_native_playback() -> bool {
    #[cfg(target_os = "windows")]
    {
        use windows::Win32::Media::Audio::{PlaySoundW, SND_FLAGS};
        use windows_core::PCWSTR;

        // SAFETY: Passing NULL with flags `0` is the documented Win32 API call to stop all
        // asynchronous waveform playback initiated by this process (`SND_PURGE` is unsupported).
        unsafe { PlaySoundW(PCWSTR::null(), None, SND_FLAGS(0)).as_bool() }
    }
    #[cfg(not(target_os = "windows"))]
    {
        true
    }
}
