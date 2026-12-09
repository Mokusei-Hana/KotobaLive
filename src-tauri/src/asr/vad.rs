use std::collections::VecDeque;

use silero_vad_crs::{SileroVad, DEFAULT_CHUNK_SAMPLES, SAMPLE_RATE};
use uuid::Uuid;

use crate::config::VadSettings;
use crate::error::{AppError, AppResult};

pub const VAD_SAMPLE_RATE: u32 = SAMPLE_RATE as u32;
pub const VAD_FRAME_SAMPLES: usize = DEFAULT_CHUNK_SAMPLES; // 512 samples = 32ms @ 16kHz
pub const VAD_FRAME_MS: u32 = 32;

const PRE_SPEECH_FRAMES: usize = 10; // 320ms onset padding to avoid clipping initial consonants
const POST_SPEECH_PAD_FRAMES: usize = 8; // 256ms release padding to preserve devoiced Japanese endings
const FORCE_SPLIT_LOOKBACK_FRAMES: usize = 38; // ~1216ms lookback window to prefer low-energy valley
const FORCE_SPLIT_OVERLAP_FRAMES: usize = 12; // 384ms sliding overlap carried across forced splits
const FORCE_SPLIT_EMIT_TAIL_FRAMES: usize = 4; // 128ms release margin past valley split point
const DEFAULT_PARTIAL_INTERVAL_MS: u32 = 750;
const MIN_PARTIAL_SPEECH_MS: u32 = 480;
/// Cap sliding-window `Partial` buffers to the latest 8 seconds so long continuous
/// utterances do not repeatedly re-decode 15 seconds of audio; `Final` always emits full audio.
const MAX_PARTIAL_WINDOW_SAMPLES: usize = VAD_SAMPLE_RATE as usize * 8;
const MIN_AUDIBLE_PEAK: f32 = 1e-4;

#[derive(Debug, Clone)]
pub struct VadRuntimeConfig {
    pub settings: VadSettings,
    pub partial_interval_ms: u32,
}

impl From<VadSettings> for VadRuntimeConfig {
    fn from(settings: VadSettings) -> Self {
        Self {
            settings,
            partial_interval_ms: DEFAULT_PARTIAL_INTERVAL_MS,
        }
    }
}

#[derive(Debug, Clone)]
pub enum VadSegmentEvent {
    Partial {
        utterance_id: String,
        timestamp_ms: i64,
        duration_ms: u32,
        samples: Vec<f32>,
    },
    Final {
        utterance_id: String,
        timestamp_ms: i64,
        duration_ms: u32,
        samples: Vec<f32>,
    },
}

/// Streaming Silero VAD V5 segmenter operating strictly on 16kHz mono `f32` audio
/// in 512-sample (32ms) CPU frames. Reused by both local Whisper (`T04`) and
/// OpenAI-compatible chunked cloud ASR (`T05`).
pub struct VadSegmenter {
    vad: SileroVad,
    config: VadRuntimeConfig,
    pending_input: Vec<f32>,
    pre_speech: VecDeque<f32>,
    speaking: bool,
    utterance_id: String,
    utterance_start_ms: i64,
    speech_buffer: Vec<f32>,
    /// Per-frame speech flag (1 entry per 512-sample frame in `speech_buffer`, excluding pre-speech
    /// or overlap context frames) so forced splits only count genuinely new speech after `emit_end`.
    frame_is_speech: Vec<bool>,
    speech_frames: u32,
    silence_frames: u32,
    frames_since_partial: u32,
    speech_peak: f32,
}

impl VadSegmenter {
    pub fn new(config: VadRuntimeConfig) -> AppResult<Self> {
        let vad = SileroVad::new()
            .map_err(|err| AppError::Asr(format!("failed to initialize Silero VAD V5: {err}")))?;

        Ok(Self {
            vad,
            config,
            pending_input: Vec::with_capacity(VAD_FRAME_SAMPLES * 2),
            pre_speech: VecDeque::with_capacity(PRE_SPEECH_FRAMES * VAD_FRAME_SAMPLES),
            speaking: false,
            utterance_id: String::new(),
            utterance_start_ms: 0,
            speech_buffer: Vec::with_capacity(VAD_SAMPLE_RATE as usize * 16),
            frame_is_speech: Vec::with_capacity(512),
            speech_frames: 0,
            silence_frames: 0,
            frames_since_partial: 0,
            speech_peak: 0.0,
        })
    }

    pub fn update_settings(&mut self, settings: VadSettings) {
        self.config.settings = settings;
    }

    pub fn reset(&mut self) {
        self.vad.reset();
        self.pending_input.clear();
        self.pre_speech.clear();
        self.clear_active_utterance();
    }

    pub fn is_speaking(&self) -> bool {
        self.speaking
    }

    /// Pushes arbitrary-length 16kHz mono `f32` audio samples with the wall-clock
    /// timestamp (ms) corresponding to the start of `samples`, returning zero or
    /// more `Partial`/`Final` segment events.
    pub fn push_samples(
        &mut self,
        samples: &[f32],
        chunk_timestamp_ms: i64,
    ) -> AppResult<Vec<VadSegmentEvent>> {
        if samples.is_empty() {
            return Ok(Vec::new());
        }

        let prev_pending_len = self.pending_input.len();
        self.pending_input.extend_from_slice(samples);

        let mut events = Vec::new();
        let mut consumed = 0usize;

        while self.pending_input.len() - consumed >= VAD_FRAME_SAMPLES {
            let frame = &self.pending_input[consumed..consumed + VAD_FRAME_SAMPLES];
            let offset_samples = consumed as i64 - prev_pending_len as i64;
            let offset_ms = (offset_samples * 1000) / VAD_SAMPLE_RATE as i64;
            let frame_ts_ms = chunk_timestamp_ms + offset_ms;

            let mut frame_copy = [0.0_f32; VAD_FRAME_SAMPLES];
            frame_copy.copy_from_slice(frame);
            consumed += VAD_FRAME_SAMPLES;
            match self.process_frame(&frame_copy, frame_ts_ms) {
                Ok(Some(ev)) => events.push(ev),
                Ok(None) => {}
                Err(err) => {
                    self.pending_input.drain(..consumed);
                    return Err(err);
                }
            }
        }

        if consumed > 0 {
            self.pending_input.drain(..consumed);
        }

        Ok(events)
    }

    /// Finalizes any currently active speech segment (e.g. when stopping capture or
    /// at the end of an offline audio clip).
    pub fn flush(&mut self) -> Option<VadSegmentEvent> {
        if !self.speaking {
            self.pending_input.clear();
            self.vad.reset();
            return None;
        }
        if !self.pending_input.is_empty() {
            for &s in &self.pending_input {
                let abs = s.abs();
                if abs > self.speech_peak {
                    self.speech_peak = abs;
                }
            }
            self.speech_buffer.append(&mut self.pending_input);
        }
        let ev = self.finalize_current(false);
        self.vad.reset();
        ev
    }

    fn process_frame(
        &mut self,
        frame: &[f32; VAD_FRAME_SAMPLES],
        frame_ts_ms: i64,
    ) -> AppResult<Option<VadSegmentEvent>> {
        let prob = self
            .vad
            .forward_chunk(frame)
            .map_err(|err| AppError::Asr(format!("Silero VAD inference failed: {err}")))?;

        let start_threshold = self.config.settings.threshold.clamp(0.05, 0.98);
        let end_threshold = (start_threshold - 0.18).max(0.05);
        let min_silence_frames = self
            .config
            .settings
            .min_silence_ms
            .max(VAD_FRAME_MS)
            .div_ceil(VAD_FRAME_MS);
        let max_speech_samples = ((self.config.settings.max_speech_ms.max(2_000) as usize)
            * VAD_SAMPLE_RATE as usize)
            / 1000;
        let partial_interval_frames = self
            .config
            .partial_interval_ms
            .max(200)
            .div_ceil(VAD_FRAME_MS);

        let frame_peak = frame.iter().fold(0.0_f32, |acc, &s| acc.max(s.abs()));

        if !self.speaking {
            if prob >= start_threshold && frame_peak >= MIN_AUDIBLE_PEAK {
                self.speaking = true;
                self.utterance_id = Uuid::new_v4().to_string();
                let pre_ms = ((self.pre_speech.len() as i64) * 1000) / VAD_SAMPLE_RATE as i64;
                self.utterance_start_ms = frame_ts_ms - pre_ms;
                self.speech_buffer.clear();
                self.speech_buffer.extend(self.pre_speech.iter().copied());
                self.speech_buffer.extend_from_slice(frame);
                let pre_frames = self.pre_speech.len() / VAD_FRAME_SAMPLES;
                self.frame_is_speech.clear();
                self.frame_is_speech.resize(pre_frames, false);
                self.frame_is_speech.push(true);
                self.speech_frames = 1;
                self.silence_frames = 0;
                self.frames_since_partial = 0;
                self.speech_peak = frame_peak;
            }
            self.push_pre_speech(frame);
            return Ok(None);
        }

        // Currently inside an active speech segment.
        self.speech_buffer.extend_from_slice(frame);
        self.push_pre_speech(frame);
        if frame_peak > self.speech_peak {
            self.speech_peak = frame_peak;
        }

        let is_speech_frame = prob >= end_threshold;
        self.frame_is_speech.push(is_speech_frame);
        if is_speech_frame {
            self.speech_frames += 1;
            self.silence_frames = 0;
        } else {
            self.silence_frames += 1;
        }

        // 1. Silence endpoint reached -> finalize utterance.
        if self.silence_frames >= min_silence_frames {
            return Ok(self.finalize_current(true));
        }

        // 2. Maximum utterance duration reached -> split at lowest-energy valley with sliding overlap
        //    so words spanning the boundary are never clipped or dropped.
        if self.speech_buffer.len() >= max_speech_samples {
            let ev = self.force_split_with_overlap(
                max_speech_samples,
                frame_ts_ms,
                prob >= end_threshold,
            );
            return Ok(ev);
        }

        // 3. Throttled sliding-window Partial emission while actively speaking.
        self.frames_since_partial += 1;
        let active_speech_ms = self.speech_frames * VAD_FRAME_MS;
        if self.silence_frames <= 3
            && active_speech_ms >= MIN_PARTIAL_SPEECH_MS
            && self.frames_since_partial >= partial_interval_frames
        {
            self.frames_since_partial = 0;
            let partial_slice = if self.speech_buffer.len() > MAX_PARTIAL_WINDOW_SAMPLES {
                &self.speech_buffer[self.speech_buffer.len() - MAX_PARTIAL_WINDOW_SAMPLES..]
            } else {
                &self.speech_buffer[..]
            };
            let duration_ms = ((self.speech_buffer.len() as u64 * 1000) / VAD_SAMPLE_RATE as u64)
                as u32;
            return Ok(Some(VadSegmentEvent::Partial {
                utterance_id: self.utterance_id.clone(),
                timestamp_ms: self.utterance_start_ms,
                duration_ms,
                samples: partial_slice.to_vec(),
            }));
        }

        Ok(None)
    }

    fn finalize_current(&mut self, trim_trailing_silence: bool) -> Option<VadSegmentEvent> {
        let speech_ms = self.speech_frames * VAD_FRAME_MS;
        let min_speech_ms = self.config.settings.min_speech_ms;
        let peak = self.speech_peak;

        if trim_trailing_silence && self.silence_frames > POST_SPEECH_PAD_FRAMES as u32 {
            let excess_frames = (self.silence_frames as usize) - POST_SPEECH_PAD_FRAMES;
            let trim_samples = excess_frames * VAD_FRAME_SAMPLES;
            if self.speech_buffer.len() > trim_samples {
                let new_len = self.speech_buffer.len() - trim_samples;
                self.speech_buffer.truncate(new_len);
            }
        }

        let utterance_id = std::mem::take(&mut self.utterance_id);
        let timestamp_ms = self.utterance_start_ms;
        let samples = std::mem::take(&mut self.speech_buffer);
        self.clear_active_utterance();

        if speech_ms < min_speech_ms || peak < MIN_AUDIBLE_PEAK || samples.is_empty() {
            return None;
        }

        let duration_ms = ((samples.len() as u64 * 1000) / VAD_SAMPLE_RATE as u64) as u32;
        Some(VadSegmentEvent::Final {
            utterance_id,
            timestamp_ms,
            duration_ms,
            samples,
        })
    }

    fn force_split_with_overlap(
        &mut self,
        max_speech_samples: usize,
        frame_ts_ms: i64,
        still_speaking: bool,
    ) -> Option<VadSegmentEvent> {
        let speech_ms = self.speech_frames * VAD_FRAME_MS;
        let min_speech_ms = self.config.settings.min_speech_ms;
        let peak = self.speech_peak;
        let total_len = self.speech_buffer.len();

        let lookback = (FORCE_SPLIT_LOOKBACK_FRAMES * VAD_FRAME_SAMPLES)
            .min(max_speech_samples / 4);
        let overlap = (FORCE_SPLIT_OVERLAP_FRAMES * VAD_FRAME_SAMPLES)
            .min(max_speech_samples / 4);
        let emit_tail = (FORCE_SPLIT_EMIT_TAIL_FRAMES * VAD_FRAME_SAMPLES).min(overlap);

        let valley_idx = find_low_energy_split_index(&self.speech_buffer, lookback);
        let emit_end = (valley_idx + emit_tail).min(total_len);
        let carry_start = emit_end.saturating_sub(overlap);
        let unemitted_len = total_len.saturating_sub(emit_end);

        let emitted = self.speech_buffer[..emit_end].to_vec();
        let carryover = self.speech_buffer[carry_start..].to_vec();

        let utterance_id = std::mem::take(&mut self.utterance_id);
        let timestamp_ms = self.utterance_start_ms;
        let prev_silence_frames = self.silence_frames;
        let prev_flags = std::mem::take(&mut self.frame_is_speech);

        // Keep pre_speech seeded with the trailing context rather than wiping it.
        self.seed_pre_speech_from_tail(&carryover);

        // Always keep the segment active if there are unemitted samples past `emit_end` OR the
        // speaker is still active, so a single boundary dip below `end_threshold` never drops
        // up to ~1s of real speech between two Finals.
        if (still_speaking || unemitted_len > 0) && !carryover.is_empty() {
            let carry_ms = ((carryover.len() as i64) * 1000) / VAD_SAMPLE_RATE as i64;
            let overlap_len = emit_end.saturating_sub(carry_start);
            let overlap_frames = overlap_len / VAD_FRAME_SAMPLES;
            let emit_end_frame = emit_end / VAD_FRAME_SAMPLES;
            let total_frames = total_len / VAD_FRAME_SAMPLES;
            let unemitted_frames = total_frames.saturating_sub(emit_end_frame);

            let mut next_flags = vec![false; overlap_frames];
            let new_speech_frames = if prev_flags.len() >= total_frames {
                let tail_flags = &prev_flags[emit_end_frame..total_frames];
                next_flags.extend_from_slice(tail_flags);
                tail_flags.iter().filter(|&&f| f).count() as u32
            } else {
                next_flags.resize(overlap_frames + unemitted_frames, unemitted_frames > 0);
                unemitted_frames as u32
            };

            let new_tail_peak = self.speech_buffer[emit_end..]
                .iter()
                .fold(0.0_f32, |acc, &s| acc.max(s.abs()));

            self.speaking = true;
            self.utterance_id = Uuid::new_v4().to_string();
            self.utterance_start_ms = frame_ts_ms + (VAD_FRAME_MS as i64) - carry_ms;
            self.speech_buffer = carryover;
            self.frame_is_speech = next_flags;
            // Only count speech frames strictly AFTER `emit_end` so carried overlap alone
            // cannot trigger a duplicate Final when silence follows immediately.
            self.speech_frames = new_speech_frames;
            self.silence_frames = if still_speaking {
                0
            } else {
                prev_silence_frames.min(unemitted_frames.max(1) as u32).max(1)
            };
            self.frames_since_partial = 0;
            self.speech_peak = new_tail_peak;
        } else {
            self.clear_active_utterance();
        }

        if speech_ms < min_speech_ms || peak < MIN_AUDIBLE_PEAK || emitted.is_empty() {
            return None;
        }

        let duration_ms = ((emitted.len() as u64 * 1000) / VAD_SAMPLE_RATE as u64) as u32;
        Some(VadSegmentEvent::Final {
            utterance_id,
            timestamp_ms,
            duration_ms,
            samples: emitted,
        })
    }

    fn seed_pre_speech_from_tail(&mut self, tail: &[f32]) {
        let max_len = PRE_SPEECH_FRAMES * VAD_FRAME_SAMPLES;
        self.pre_speech.clear();
        let start = tail.len().saturating_sub(max_len);
        self.pre_speech.extend(tail[start..].iter().copied());
    }

    fn clear_active_utterance(&mut self) {
        self.speaking = false;
        self.utterance_id.clear();
        self.utterance_start_ms = 0;
        self.speech_buffer.clear();
        self.frame_is_speech.clear();
        self.speech_frames = 0;
        self.silence_frames = 0;
        self.frames_since_partial = 0;
        self.speech_peak = 0.0;
    }

    fn push_pre_speech(&mut self, frame: &[f32; VAD_FRAME_SAMPLES]) {
        let max_len = PRE_SPEECH_FRAMES * VAD_FRAME_SAMPLES;
        self.pre_speech.extend(frame.iter().copied());
        while self.pre_speech.len() > max_len {
            self.pre_speech.pop_front();
        }
    }
}

/// Scans the trailing `lookback_samples` window in 32ms frames and returns the frame boundary
/// with the lowest RMS energy so forced long-utterance splits land in a natural pause/dip.
pub(crate) fn find_low_energy_split_index(samples: &[f32], lookback_samples: usize) -> usize {
    let total = samples.len();
    if total <= VAD_FRAME_SAMPLES || lookback_samples < VAD_FRAME_SAMPLES {
        return total;
    }

    let min_keep = total / 2;
    let search_start = total.saturating_sub(lookback_samples).max(min_keep);
    let aligned_start = search_start - (search_start % VAD_FRAME_SAMPLES);

    let mut best_end = total;
    let mut best_energy = f64::INFINITY;
    let mut pos = aligned_start;

    while pos + VAD_FRAME_SAMPLES <= total {
        let frame = &samples[pos..pos + VAD_FRAME_SAMPLES];
        let energy: f64 = frame.iter().map(|&s| (s as f64) * (s as f64)).sum();
        if energy < best_energy {
            best_energy = energy;
            best_end = pos + VAD_FRAME_SAMPLES;
        }
        pos += VAD_FRAME_SAMPLES;
    }

    best_end
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn silero_vad_ignores_pure_silence_and_low_level_hum() {
        let mut seg = VadSegmenter::new(VadRuntimeConfig::from(VadSettings::default()))
            .expect("init silero vad");

        // 2 seconds of pure digital silence
        let silence = vec![0.0_f32; 16_000 * 2];
        let events = seg.push_samples(&silence, 0).expect("push silence");
        assert!(events.is_empty(), "pure silence should emit no VAD events");
        assert!(seg.flush().is_none());

        // 2 seconds of steady 220Hz sine tone (synthetic BGM/hum, not human speech)
        let mut tone = Vec::with_capacity(16_000 * 2);
        for i in 0..(16_000 * 2) {
            let t = i as f32 / 16_000.0;
            tone.push(0.15 * (2.0 * std::f32::consts::PI * 220.0 * t).sin());
        }
        let tone_events = seg.push_samples(&tone, 2_000).expect("push tone");
        assert!(
            tone_events.is_empty(),
            "steady non-speech sine wave should not trigger speech segments"
        );
    }

    #[test]
    fn low_energy_split_prefers_quiet_valley_and_preserves_overlap() {
        // Construct 60 frames (~1.92s) of loud signal with a quiet valley at frame 48.
        let total_frames = 60usize;
        let mut buf = vec![0.4_f32; total_frames * VAD_FRAME_SAMPLES];
        let valley_frame = 48usize;
        let valley_start = valley_frame * VAD_FRAME_SAMPLES;
        let valley_end = (valley_frame + 1) * VAD_FRAME_SAMPLES;
        for s in &mut buf[valley_start..valley_end] {
            *s = 0.001;
        }

        let split = find_low_energy_split_index(&buf, 20 * VAD_FRAME_SAMPLES);
        assert_eq!(
            split, valley_end,
            "forced split must pick the quiet valley boundary"
        );

        let mut seg = VadSegmenter::new(VadRuntimeConfig::from(VadSettings::default()))
            .expect("init silero vad");
        seg.speaking = true;
        seg.utterance_id = "long-utt-1".to_string();
        seg.utterance_start_ms = 1_000;
        seg.speech_buffer = buf.clone();
        seg.speech_frames = total_frames as u32;
        seg.speech_peak = 0.4;

        let ev = seg
            .force_split_with_overlap(buf.len(), 2_920, true)
            .expect("forced split should emit Final segment");

        let emitted_len = match ev {
            VadSegmentEvent::Final {
                utterance_id,
                samples,
                ..
            } => {
                assert_eq!(utterance_id, "long-utt-1");
                samples.len()
            }
            _ => panic!("expected Final event"),
        };

        // Next utterance stays active with overlap + post-valley tail preserved (zero dropped samples).
        assert!(seg.is_speaking());
        assert_ne!(seg.utterance_id, "long-utt-1");
        assert!(
            emitted_len + seg.speech_buffer.len() > buf.len(),
            "emitted + carryover must overlap rather than hard-cut without overlap"
        );
        let overlap_samples = emitted_len + seg.speech_buffer.len() - buf.len();
        assert!(
            overlap_samples >= 8 * VAD_FRAME_SAMPLES,
            "overlap ({overlap_samples} samples) should be at least 256ms"
        );
        assert!(
            !seg.pre_speech.is_empty(),
            "pre_speech must remain seeded after forced split"
        );
    }

    #[test]
    fn pre_and_post_speech_padding_meet_word_drop_guardrails() {
        let pre_ms = PRE_SPEECH_FRAMES as u32 * VAD_FRAME_MS;
        let post_ms = POST_SPEECH_PAD_FRAMES as u32 * VAD_FRAME_MS;
        assert!(
            (250..=350).contains(&pre_ms),
            "pre-speech padding ({pre_ms}ms) should be in 250..=350ms"
        );
        assert!(
            post_ms >= 220,
            "post-speech padding ({post_ms}ms) should preserve Japanese sentence endings"
        );
    }
}
