use std::collections::VecDeque;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use url::Url;

use crate::audio::TARGET_SAMPLE_RATE;
use crate::config::AsrProviderKind;
use crate::error::{AppError, AppResult};

/// Default ring-buffer retention window for streaming cloud ASR audio alignment (30 seconds @ 16kHz).
pub const DEFAULT_RING_BUFFER_SECONDS: usize = 30;
pub const DEFAULT_RING_BUFFER_SAMPLES: usize = TARGET_SAMPLE_RATE as usize * DEFAULT_RING_BUFFER_SECONDS;

const SENSITIVE_QUERY_KEYS: &[&str] = &[
    "token",
    "api_key",
    "apikey",
    "key",
    "authorization",
    "access_token",
    "secret",
];

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AsrConnectionState {
    Connecting,
    Connected,
    Reconnecting,
    Error,
    Stopped,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AsrConnectionStatusEvent {
    pub provider: String,
    pub state: AsrConnectionState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

impl AsrConnectionStatusEvent {
    pub fn new(
        provider: impl Into<String>,
        state: AsrConnectionState,
        message: Option<String>,
    ) -> Self {
        Self {
            provider: provider.into(),
            state,
            message,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ConnectionTestResult {
    pub ok: bool,
    pub provider: String,
    pub latency_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub status_code: Option<u16>,
    pub message: String,
}

pub fn parse_asr_provider_kind(input: &str) -> AppResult<AsrProviderKind> {
    match input.trim().to_ascii_lowercase().as_str() {
        "local_whisper" | "local" => Ok(AsrProviderKind::LocalWhisper),
        "deepgram" => Ok(AsrProviderKind::Deepgram),
        "openai_compatible" | "openai_compat" | "openai" => Ok(AsrProviderKind::OpenaiCompat),
        other => Err(AppError::InvalidInput(format!(
            "unsupported ASR provider '{other}'; expected one of local_whisper, deepgram, openai_compatible"
        ))),
    }
}

pub fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

/// Converts normalized `[-1.0, 1.0]` 16kHz `f32` PCM samples into little-endian signed 16-bit PCM
/// (`linear16`), suitable for Deepgram live WebSocket binary frames and WAV data payloads.
pub fn f32_pcm_to_linear16_le(samples: &[f32]) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(samples.len() * 2);
    for &sample in samples {
        let clamped = sample.clamp(-1.0, 1.0);
        let scaled = (clamped * 32767.0).round() as i16;
        bytes.extend_from_slice(&scaled.to_le_bytes());
    }
    bytes
}

/// Encodes 16kHz mono `f32` samples into a compact in-memory 16-bit PCM WAV container (44-byte header).
pub fn encode_wav_pcm16_mono_16k(samples: &[f32]) -> Vec<u8> {
    let pcm_bytes = f32_pcm_to_linear16_le(samples);
    let data_len = pcm_bytes.len() as u32;
    let riff_size = 36_u32.saturating_add(data_len);
    let sample_rate = TARGET_SAMPLE_RATE;
    let num_channels: u16 = 1;
    let bits_per_sample: u16 = 16;
    let byte_rate = sample_rate * u32::from(num_channels) * u32::from(bits_per_sample / 8);
    let block_align = num_channels * (bits_per_sample / 8);

    let mut out = Vec::with_capacity(44 + pcm_bytes.len());
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16_u32.to_le_bytes()); // PCM fmt chunk size
    out.extend_from_slice(&1_u16.to_le_bytes()); // PCM audio format
    out.extend_from_slice(&num_channels.to_le_bytes());
    out.extend_from_slice(&sample_rate.to_le_bytes());
    out.extend_from_slice(&byte_rate.to_le_bytes());
    out.extend_from_slice(&block_align.to_le_bytes());
    out.extend_from_slice(&bits_per_sample.to_le_bytes());
    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_len.to_le_bytes());
    out.extend_from_slice(&pcm_bytes);
    out
}

/// Fixed-capacity ring buffer retaining recent 16kHz mono `f32` audio actually streamed
/// over a live WebSocket connection, together with chunk-level wall-clock anchors so
/// Deepgram `start`/`duration` offsets map cleanly back to original PCM clips and timestamps.
pub struct StreamingAudioRingBuffer {
    max_samples: usize,
    samples: VecDeque<f32>,
    /// Absolute sample index (since stream start) corresponding to `samples[0]`.
    base_sample_index: u64,
    /// Monotonic anchors `(stream_sample_index, wall_clock_ms)` recorded at each pushed chunk.
    anchors: VecDeque<(u64, i64)>,
}

impl StreamingAudioRingBuffer {
    pub fn new(max_samples: usize) -> Self {
        let cap = max_samples.max(TARGET_SAMPLE_RATE as usize);
        Self {
            max_samples: cap,
            samples: VecDeque::with_capacity(cap.min(DEFAULT_RING_BUFFER_SAMPLES)),
            base_sample_index: 0,
            anchors: VecDeque::with_capacity(1024),
        }
    }

    pub fn with_default_window() -> Self {
        Self::new(DEFAULT_RING_BUFFER_SAMPLES)
    }

    pub fn reset(&mut self) {
        self.samples.clear();
        self.base_sample_index = 0;
        self.anchors.clear();
    }

    pub fn total_streamed_samples(&self) -> u64 {
        self.base_sample_index + self.samples.len() as u64
    }

    pub fn buffered_len(&self) -> usize {
        self.samples.len()
    }

    pub fn push(&mut self, chunk_samples: &[f32], chunk_timestamp_ms: i64) {
        if chunk_samples.is_empty() {
            return;
        }
        let chunk_start_index = self.total_streamed_samples();
        self.anchors.push_back((chunk_start_index, chunk_timestamp_ms));
        self.samples.extend(chunk_samples.iter().copied());

        if self.samples.len() > self.max_samples {
            let overflow = self.samples.len() - self.max_samples;
            self.samples.drain(..overflow);
            self.base_sample_index += overflow as u64;

            // Keep at most one anchor at or before `base_sample_index` for interpolation.
            while self.anchors.len() > 1 {
                if let Some(&(next_idx, _)) = self.anchors.get(1) {
                    if next_idx <= self.base_sample_index {
                        self.anchors.pop_front();
                        continue;
                    }
                }
                break;
            }
        }
    }

    /// Estimates wall-clock `timestamp_ms` and `duration_ms` without copying PCM samples.
    pub fn estimate_timing(&self, start_sec: f64, duration_sec: f64) -> (i64, u32) {
        let rate = TARGET_SAMPLE_RATE as f64;
        let req_start = (start_sec.max(0.0) * rate).round() as u64;
        let timestamp_ms = self.estimate_wall_clock_ms(req_start);
        let duration_ms = if duration_sec > 0.0 {
            (duration_sec * 1000.0).round() as u32
        } else {
            0
        };
        (timestamp_ms, duration_ms)
    }

    /// Extracts a 16kHz PCM slice only when the requested `[start_sec, start_sec + duration_sec)`
    /// range is completely covered by the ring buffer and non-empty. When the utterance has
    /// scrolled past the retention window or is truncated, returns `None` for PCM while keeping
    /// the reconstructed `timestamp_ms` and `duration_ms`.
    pub fn slice_complete_by_seconds(
        &self,
        start_sec: f64,
        duration_sec: f64,
    ) -> (Option<Vec<f32>>, i64, u32) {
        let rate = TARGET_SAMPLE_RATE as f64;
        let req_start = (start_sec.max(0.0) * rate).round() as u64;
        let req_len = (duration_sec.max(0.0) * rate).round() as u64;
        let req_end = req_start.saturating_add(req_len);

        let base = self.base_sample_index;
        let head = self.total_streamed_samples();
        let timestamp_ms = self.estimate_wall_clock_ms(req_start);
        let duration_ms = if duration_sec > 0.0 {
            (duration_sec * 1000.0).round() as u32
        } else {
            0
        };

        // Allow up to 20ms right-edge rounding slack from server timing offsets.
        const RIGHT_EDGE_SLACK_SAMPLES: u64 = 320;
        if req_len == 0 || req_start < base || req_end > head.saturating_add(RIGHT_EDGE_SLACK_SAMPLES)
        {
            return (None, timestamp_ms, duration_ms);
        }

        let clamped_end = req_end.min(head);
        if clamped_end <= req_start {
            return (None, timestamp_ms, duration_ms);
        }

        let rel_start = (req_start - base) as usize;
        let rel_end = (clamped_end - base) as usize;
        let mut pcm = Vec::with_capacity(rel_end - rel_start);
        pcm.extend(self.samples.range(rel_start..rel_end).copied());
        (Some(pcm), timestamp_ms, duration_ms)
    }

    /// Extracts the 16kHz PCM slice matching `[start_sec, start_sec + duration_sec)` along with
    /// the reconstructed wall-clock `timestamp_ms` and `duration_ms`.
    pub fn slice_by_seconds(&self, start_sec: f64, duration_sec: f64) -> (Vec<f32>, i64, u32) {
        let rate = TARGET_SAMPLE_RATE as f64;
        let req_start = (start_sec.max(0.0) * rate).round() as u64;
        let req_len = (duration_sec.max(0.0) * rate).round() as u64;
        let req_end = req_start.saturating_add(req_len);

        let base = self.base_sample_index;
        let head = self.total_streamed_samples();

        let clamped_start = req_start.clamp(base, head);
        let clamped_end = req_end.clamp(clamped_start, head);

        let rel_start = (clamped_start - base) as usize;
        let rel_end = (clamped_end - base) as usize;

        let mut pcm = Vec::with_capacity(rel_end.saturating_sub(rel_start));
        if rel_end > rel_start {
            pcm.extend(self.samples.range(rel_start..rel_end).copied());
        }

        let timestamp_ms = self.estimate_wall_clock_ms(req_start);
        let duration_ms = if duration_sec > 0.0 {
            (duration_sec * 1000.0).round() as u32
        } else {
            ((pcm.len() as u64 * 1000) / TARGET_SAMPLE_RATE as u64) as u32
        };

        (pcm, timestamp_ms, duration_ms)
    }

    fn estimate_wall_clock_ms(&self, target_sample: u64) -> i64 {
        let mut best: Option<(u64, i64)> = None;
        for &(idx, ts) in &self.anchors {
            if idx <= target_sample {
                best = Some((idx, ts));
            } else {
                break;
            }
        }

        if let Some((anchor_idx, anchor_ms)) = best {
            let delta_samples = target_sample - anchor_idx;
            let delta_ms = ((delta_samples * 1000) / TARGET_SAMPLE_RATE as u64) as i64;
            return anchor_ms + delta_ms;
        }

        if let Some(&(first_idx, first_ms)) = self.anchors.front() {
            let delta_samples = first_idx.saturating_sub(target_sample);
            let delta_ms = ((delta_samples * 1000) / TARGET_SAMPLE_RATE as u64) as i64;
            return first_ms - delta_ms;
        }

        now_unix_ms()
    }
}

/// Strips userinfo credentials and redacts sensitive query parameters (`token`, `api_key`, etc.)
/// before writing any cloud endpoint URL to logs or error messages.
pub fn sanitize_url_for_log(raw_url: &str) -> String {
    match Url::parse(raw_url) {
        Ok(mut parsed) => {
            if !parsed.username().is_empty() {
                let _ = parsed.set_username("REDACTED");
            }
            if parsed.password().is_some() {
                let _ = parsed.set_password(Some("REDACTED"));
            }

            let pairs: Vec<(String, String)> = parsed
                .query_pairs()
                .map(|(k, v)| {
                    let lower = k.to_ascii_lowercase();
                    if SENSITIVE_QUERY_KEYS.contains(&lower.as_str()) {
                        (k.into_owned(), "[REDACTED]".to_string())
                    } else {
                        (k.into_owned(), v.into_owned())
                    }
                })
                .collect();

            if !pairs.is_empty() {
                parsed.set_query(None);
                let mut serializer = parsed.query_pairs_mut();
                for (k, v) in pairs {
                    serializer.append_pair(&k, &v);
                }
            }

            parsed.to_string()
        }
        Err(_) => redact_secret_text(raw_url, &[]),
    }
}

/// Scrubs explicit secret values as well as `Authorization`, `Bearer`, and `Token` credential
/// values so no API key can ever leak into logs or IPC error strings.
pub fn redact_secret_text(input: &str, secrets: &[&str]) -> String {
    let mut out = input.to_string();
    for secret in secrets {
        let trimmed = secret.trim();
        if trimmed.len() >= 4 {
            out = out.replace(trimmed, "[REDACTED]");
        }
    }

    for marker in ["Authorization:", "authorization:", "Bearer ", "bearer ", "Token ", "token "] {
        out = redact_after_marker(&out, marker);
    }

    out
}

fn redact_after_marker(text: &str, marker: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;

    while let Some(pos) = rest.find(marker) {
        result.push_str(&rest[..pos + marker.len()]);
        let after = &rest[pos + marker.len()..];
        let leading_ws = after.len() - after.trim_start_matches([' ', '\t']).len();
        result.push_str(&after[..leading_ws]);
        let value_start = &after[leading_ws..];

        // For "Authorization: Bearer xxx" or "Authorization: Token xxx", redact the full header value
        // up to comma/semicolon/newline/quote; for standalone "Bearer xxx" / "Token xxx", redact the token.
        let end_idx = if marker.ends_with(':') {
            value_start
                .find(['\r', '\n', '"', '\'', ',', ';'])
                .unwrap_or(value_start.len())
        } else {
            value_start
                .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | ';' | ')' | '}'))
                .unwrap_or(value_start.len())
        };

        if end_idx > 0 {
            result.push_str("[REDACTED]");
            rest = &value_start[end_idx..];
        } else {
            rest = value_start;
        }
    }

    result.push_str(rest);
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    #[test]
    fn wav_encoder_produces_valid_16k_mono_pcm16_readable_by_hound() {
        let samples: Vec<f32> = (0..1600)
            .map(|i| ((i as f32 / 16_000.0) * 440.0 * std::f32::consts::TAU).sin() * 0.5)
            .collect();
        let wav_bytes = encode_wav_pcm16_mono_16k(&samples);

        let mut reader = hound::WavReader::new(Cursor::new(wav_bytes)).expect("parse WAV");
        let spec = reader.spec();
        assert_eq!(spec.channels, 1);
        assert_eq!(spec.sample_rate, 16_000);
        assert_eq!(spec.bits_per_sample, 16);
        assert_eq!(spec.sample_format, hound::SampleFormat::Int);

        let decoded: Vec<f32> = reader
            .samples::<i16>()
            .map(|s| s.unwrap() as f32 / 32767.0)
            .collect();
        assert_eq!(decoded.len(), samples.len());
        for (a, b) in samples.iter().zip(decoded.iter()) {
            assert!((a - b).abs() < 1e-3, "sample mismatch: {a} vs {b}");
        }
    }

    #[test]
    fn streaming_ring_buffer_aligns_offsets_and_evicts_past_30s() {
        let mut ring = StreamingAudioRingBuffer::with_default_window();
        // Push 35 seconds of audio (each second filled with its second index / 100.0).
        for sec in 0..35_u32 {
            let chunk = vec![sec as f32 / 100.0; 16_000];
            ring.push(&chunk, 1_000_000 + (sec as i64) * 1000);
        }

        // Only the latest 30 seconds [5s, 35s) remain buffered.
        assert_eq!(ring.buffered_len(), 30 * 16_000);

        // Slice utterance from 32.0s .. 33.5s -> should match exact values and timestamp.
        let (pcm, ts, dur) = ring.slice_by_seconds(32.0, 1.5);
        assert_eq!(pcm.len(), 24_000);
        assert_eq!(ts, 1_032_000);
        assert_eq!(dur, 1_500);
        assert!((pcm[0] - 0.32).abs() < 1e-6);
        assert!((pcm[16_000] - 0.33).abs() < 1e-6);

        // Slicing earlier than the 30s window clamps safely without panicking.
        let (old_pcm, _, _) = ring.slice_by_seconds(2.0, 4.0);
        assert_eq!(old_pcm.len(), 16_000); // only [5s, 6s) overlaps
        assert!((old_pcm[0] - 0.05).abs() < 1e-6);

        // Complete-coverage check returns Some only for un-evicted ranges and None for truncated/expired ranges.
        let (complete_pcm, ts2, dur2) = ring.slice_complete_by_seconds(32.0, 1.5);
        assert_eq!(complete_pcm.as_ref().map(|v| v.len()), Some(24_000));
        assert_eq!(ts2, 1_032_000);
        assert_eq!(dur2, 1_500);

        let (partial_evicted, _, dur_evicted) = ring.slice_complete_by_seconds(2.0, 4.0);
        assert!(partial_evicted.is_none());
        assert_eq!(dur_evicted, 4_000);

        let (fully_evicted, _, _) = ring.slice_complete_by_seconds(0.0, 2.0);
        assert!(fully_evicted.is_none());
    }

    #[test]
    fn url_and_text_redaction_strips_api_keys_and_auth_headers() {
        let dirty_url = "wss://user:supersecret@api.deepgram.com/v1/listen?model=nova-3&token=dg_secret_999&keyterm=%E6%98%9F%E8%A1%97";
        let clean_url = sanitize_url_for_log(dirty_url);
        assert!(!clean_url.contains("supersecret"));
        assert!(!clean_url.contains("dg_secret_999"));
        assert!(clean_url.contains("model=nova-3"));
        assert!(clean_url.contains("token=%5BREDACTED%5D"));

        let dirty_err = "Request failed with Authorization: Token dg_live_abcdef12345 and Bearer sk-proj-987654321";
        let clean_err = redact_secret_text(dirty_err, &["dg_live_abcdef12345", "sk-proj-987654321"]);
        assert!(!clean_err.contains("dg_live_abcdef12345"));
        assert!(!clean_err.contains("sk-proj-987654321"));
        assert!(clean_err.contains("[REDACTED]"));
    }

    #[test]
    fn provider_kind_parser_accepts_both_openai_aliases() {
        assert_eq!(
            parse_asr_provider_kind("local_whisper").unwrap(),
            AsrProviderKind::LocalWhisper
        );
        assert_eq!(
            parse_asr_provider_kind("deepgram").unwrap(),
            AsrProviderKind::Deepgram
        );
        assert_eq!(
            parse_asr_provider_kind("openai_compatible").unwrap(),
            AsrProviderKind::OpenaiCompat
        );
        assert_eq!(
            parse_asr_provider_kind("openai_compat").unwrap(),
            AsrProviderKind::OpenaiCompat
        );
        assert!(parse_asr_provider_kind("azure").is_err());
    }
}
