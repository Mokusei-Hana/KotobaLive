use rubato::{
    Resampler, SincFixedIn, SincInterpolationParameters, SincInterpolationType, WindowFunction,
};

use crate::error::{AppError, AppResult};

pub const TARGET_SAMPLE_RATE: u32 = 16_000;
/// 32ms at 16kHz — aligns directly with downstream Silero VAD V5 512-sample frames.
pub const OUTPUT_CHUNK_SAMPLES: usize = 512;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SampleFormat {
    F32,
    I16,
    I24Packed,
    I24InI32,
    I32,
    U8,
}

impl SampleFormat {
    pub fn bytes_per_sample(self) -> usize {
        match self {
            SampleFormat::U8 => 1,
            SampleFormat::I16 => 2,
            SampleFormat::I24Packed => 3,
            SampleFormat::F32 | SampleFormat::I24InI32 | SampleFormat::I32 => 4,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct AudioInputFormat {
    pub sample_rate: u32,
    pub channels: u16,
    pub sample_format: SampleFormat,
}

impl AudioInputFormat {
    pub fn block_align(&self) -> usize {
        self.channels as usize * self.sample_format.bytes_per_sample()
    }
}

/// Decodes interleaved PCM/Float bytes and downmixes to mono `f32` in `[-1.0, 1.0]`.
pub fn decode_to_mono_f32(raw: &[u8], format: &AudioInputFormat, out: &mut Vec<f32>) {
    out.clear();
    let channels = format.channels.max(1) as usize;
    let bps = format.sample_format.bytes_per_sample();
    let frame_bytes = channels * bps;
    if frame_bytes == 0 || raw.len() < frame_bytes {
        return;
    }

    let frames = raw.len() / frame_bytes;
    out.reserve(frames);
    let inv_ch = 1.0_f32 / channels as f32;

    match format.sample_format {
        SampleFormat::F32 => {
            for frame in raw.chunks_exact(frame_bytes) {
                let mut sum = 0.0_f32;
                for ch in frame.chunks_exact(4) {
                    let v = f32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]);
                    if v.is_finite() {
                        sum += v;
                    }
                }
                out.push((sum * inv_ch).clamp(-1.0, 1.0));
            }
        }
        SampleFormat::I16 => {
            const SCALE: f32 = 1.0 / 32768.0;
            for frame in raw.chunks_exact(frame_bytes) {
                let mut sum = 0.0_f32;
                for ch in frame.chunks_exact(2) {
                    let v = i16::from_le_bytes([ch[0], ch[1]]) as f32 * SCALE;
                    sum += v;
                }
                out.push((sum * inv_ch).clamp(-1.0, 1.0));
            }
        }
        SampleFormat::I24Packed => {
            const SCALE: f32 = 1.0 / 8_388_608.0;
            for frame in raw.chunks_exact(frame_bytes) {
                let mut sum = 0.0_f32;
                for ch in frame.chunks_exact(3) {
                    // Sign-extend 24-bit little-endian into i32.
                    let raw24 = ((ch[0] as i32) | ((ch[1] as i32) << 8) | ((ch[2] as i32) << 16))
                        << 8
                        >> 8;
                    sum += raw24 as f32 * SCALE;
                }
                out.push((sum * inv_ch).clamp(-1.0, 1.0));
            }
        }
        SampleFormat::I24InI32 => {
            const SCALE: f32 = 1.0 / 8_388_608.0;
            for frame in raw.chunks_exact(frame_bytes) {
                let mut sum = 0.0_f32;
                for ch in frame.chunks_exact(4) {
                    let v = i32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]) >> 8;
                    sum += v as f32 * SCALE;
                }
                out.push((sum * inv_ch).clamp(-1.0, 1.0));
            }
        }
        SampleFormat::I32 => {
            const SCALE: f32 = 1.0 / 2_147_483_648.0;
            for frame in raw.chunks_exact(frame_bytes) {
                let mut sum = 0.0_f32;
                for ch in frame.chunks_exact(4) {
                    let v = i32::from_le_bytes([ch[0], ch[1], ch[2], ch[3]]) as f32 * SCALE;
                    sum += v;
                }
                out.push((sum * inv_ch).clamp(-1.0, 1.0));
            }
        }
        SampleFormat::U8 => {
            const SCALE: f32 = 1.0 / 128.0;
            for frame in raw.chunks_exact(frame_bytes) {
                let mut sum = 0.0_f32;
                for &b in frame {
                    sum += (b as f32 - 128.0) * SCALE;
                }
                out.push((sum * inv_ch).clamp(-1.0, 1.0));
            }
        }
    }
}

/// Resamples mono `f32` audio from any hardware sample rate to `16kHz / mono / f32`
/// and emits fixed `OUTPUT_CHUNK_SAMPLES` (512) blocks.
pub struct AudioResampler {
    input_rate: u32,
    sinc: Option<SincFixedIn<f32>>,
    in_chunk_size: usize,
    pending_in: Vec<f32>,
    pending_out: Vec<f32>,
    scratch_out: [Vec<f32>; 1],
}

impl AudioResampler {
    pub fn new(input_rate: u32) -> AppResult<Self> {
        if input_rate == 0 {
            return Err(AppError::AudioCapture(
                "Invalid audio source sample rate: 0 Hz".to_string(),
            ));
        }

        if input_rate == TARGET_SAMPLE_RATE {
            return Ok(Self {
                input_rate,
                sinc: None,
                in_chunk_size: OUTPUT_CHUNK_SAMPLES,
                pending_in: Vec::new(),
                pending_out: Vec::with_capacity(OUTPUT_CHUNK_SAMPLES * 2),
                scratch_out: [Vec::new()],
            });
        }

        // ~10ms input chunk balances low latency and low resampling overhead.
        let in_chunk_size = ((input_rate as usize) / 100).max(160);
        let ratio = TARGET_SAMPLE_RATE as f64 / input_rate as f64;
        let params = SincInterpolationParameters {
            sinc_len: 64,
            f_cutoff: 0.95,
            interpolation: SincInterpolationType::Linear,
            oversampling_factor: 128,
            window: WindowFunction::BlackmanHarris2,
        };

        let sinc = SincFixedIn::<f32>::new(ratio, 1.0, params, in_chunk_size, 1)
            .map_err(|err| AppError::AudioCapture(format!("Failed to initialize resampler: {err}")))?;
        let out_capacity = sinc.output_frames_max();

        Ok(Self {
            input_rate,
            sinc: Some(sinc),
            in_chunk_size,
            pending_in: Vec::with_capacity(in_chunk_size * 2),
            pending_out: Vec::with_capacity(OUTPUT_CHUNK_SAMPLES * 2),
            scratch_out: [vec![0.0_f32; out_capacity]],
        })
    }

    pub fn input_rate(&self) -> u32 {
        self.input_rate
    }

    /// Clears buffered samples and filter state (used on WASAPI discontinuity boundaries so
    /// pre-gap and post-gap audio are never blended into the same output chunk).
    pub fn reset(&mut self) {
        if let Some(sinc) = self.sinc.as_mut() {
            sinc.reset();
        }
        self.pending_in.clear();
        self.pending_out.clear();
    }

    /// Pushes mono `f32` samples at `input_rate` and invokes `on_chunk` for every complete
    /// 512-sample (32ms) block at `16kHz / mono / f32`.
    pub fn push_mono<F>(&mut self, samples: &[f32], mut on_chunk: F) -> AppResult<()>
    where
        F: FnMut(Vec<f32>),
    {
        if samples.is_empty() {
            return Ok(());
        }

        if let Some(sinc) = self.sinc.as_mut() {
            self.pending_in.extend_from_slice(samples);
            let mut offset = 0usize;
            while self.pending_in.len() - offset >= self.in_chunk_size {
                let slice = &self.pending_in[offset..offset + self.in_chunk_size];
                let inputs = [slice];
                let (_, out_len) = sinc
                    .process_into_buffer(&inputs, &mut self.scratch_out, None)
                    .map_err(|err| AppError::AudioCapture(format!("Resample failed: {err}")))?;
                for &s in &self.scratch_out[0][..out_len] {
                    self.pending_out.push(s.clamp(-1.0, 1.0));
                }
                offset += self.in_chunk_size;
            }
            if offset > 0 {
                self.pending_in.drain(..offset);
            }
        } else {
            for &s in samples {
                self.pending_out.push(s.clamp(-1.0, 1.0));
            }
        }

        while self.pending_out.len() >= OUTPUT_CHUNK_SAMPLES {
            let chunk: Vec<f32> = self.pending_out.drain(..OUTPUT_CHUNK_SAMPLES).collect();
            on_chunk(chunk);
        }

        Ok(())
    }

    /// Pushes `frame_count` silent samples (used when WASAPI sets `AUDCLNT_BUFFERFLAGS_SILENT`).
    pub fn push_silence<F>(&mut self, frame_count: usize, on_chunk: F) -> AppResult<()>
    where
        F: FnMut(Vec<f32>),
    {
        if frame_count == 0 {
            return Ok(());
        }
        let zeros = vec![0.0_f32; frame_count];
        self.push_mono(&zeros, on_chunk)
    }
}

#[derive(Default)]
pub struct LevelAccumulator {
    sum_sq: f64,
    peak: f32,
    count: usize,
}

impl LevelAccumulator {
    pub fn push(&mut self, samples: &[f32]) {
        for &s in samples {
            let abs = s.abs();
            if abs > self.peak {
                self.peak = abs;
            }
            self.sum_sq += (s as f64) * (s as f64);
        }
        self.count += samples.len();
    }

    pub fn take_level(&mut self) -> Option<(f32, f32)> {
        if self.count == 0 {
            return None;
        }
        let rms = (self.sum_sq / self.count as f64).sqrt() as f32;
        let peak = self.peak;
        self.sum_sq = 0.0;
        self.peak = 0.0;
        self.count = 0;
        Some((rms.clamp(0.0, 1.0), peak.clamp(0.0, 1.0)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn estimate_frequency_hz(samples: &[f32], sample_rate: u32) -> f32 {
        // Count positive-going zero crossings after skipping initial filter warmup.
        let skip = samples.len() / 4;
        let tail = &samples[skip..];
        let mut crossings = 0usize;
        for w in tail.windows(2) {
            if w[0] <= 0.0 && w[1] > 0.0 {
                crossings += 1;
            }
        }
        let duration_sec = tail.len() as f32 / sample_rate as f32;
        crossings as f32 / duration_sec
    }

    #[test]
    fn resamples_48khz_stereo_f32_sine_without_pitch_shift() {
        let format = AudioInputFormat {
            sample_rate: 48_000,
            channels: 2,
            sample_format: SampleFormat::F32,
        };
        let freq = 440.0_f32;
        let frames = 48_000; // 1.0 second
        let mut raw = Vec::with_capacity(frames * format.block_align());
        for i in 0..frames {
            let v = 0.5 * (TAU * freq * (i as f32) / 48_000.0).sin();
            raw.extend_from_slice(&v.to_le_bytes());
            raw.extend_from_slice(&v.to_le_bytes());
        }

        let mut mono = Vec::new();
        decode_to_mono_f32(&raw, &format, &mut mono);
        assert_eq!(mono.len(), frames);

        let mut resampler = AudioResampler::new(48_000).unwrap();
        let mut out_16k = Vec::new();
        for block in mono.chunks(480) {
            resampler
                .push_mono(block, |chunk| {
                    assert_eq!(chunk.len(), OUTPUT_CHUNK_SAMPLES);
                    out_16k.extend_from_slice(&chunk);
                })
                .unwrap();
        }

        // Expect ~16000 samples (minus small sinc + framing tail)
        assert!(out_16k.len() >= 15_000 && out_16k.len() <= 16_000);
        let est = estimate_frequency_hz(&out_16k, TARGET_SAMPLE_RATE);
        assert!(
            (est - freq).abs() < 4.0,
            "expected ~{freq}Hz, estimated {est}Hz"
        );
    }

    #[test]
    fn resamples_44100hz_stereo_i16_and_16khz_passthrough() {
        // 44.1kHz stereo i16 -> 16kHz mono f32
        let format = AudioInputFormat {
            sample_rate: 44_100,
            channels: 2,
            sample_format: SampleFormat::I16,
        };
        let freq = 660.0_f32;
        let frames = 44_100;
        let mut raw = Vec::with_capacity(frames * format.block_align());
        for i in 0..frames {
            let s = (0.4 * (TAU * freq * (i as f32) / 44_100.0).sin() * 32767.0) as i16;
            raw.extend_from_slice(&s.to_le_bytes());
            raw.extend_from_slice(&s.to_le_bytes());
        }
        let mut mono = Vec::new();
        decode_to_mono_f32(&raw, &format, &mut mono);

        let mut resampler = AudioResampler::new(44_100).unwrap();
        let mut out_16k = Vec::new();
        resampler
            .push_mono(&mono, |chunk| out_16k.extend_from_slice(&chunk))
            .unwrap();
        let est = estimate_frequency_hz(&out_16k, TARGET_SAMPLE_RATE);
        assert!(
            (est - freq).abs() < 4.0,
            "expected ~{freq}Hz, estimated {est}Hz"
        );

        // 16kHz direct passthrough
        let mut passthrough = AudioResampler::new(16_000).unwrap();
        let input = vec![0.25_f32; OUTPUT_CHUNK_SAMPLES * 2];
        let mut chunks = 0usize;
        passthrough
            .push_mono(&input, |chunk| {
                assert_eq!(chunk.len(), OUTPUT_CHUNK_SAMPLES);
                assert!((chunk[0] - 0.25).abs() < 1e-6);
                chunks += 1;
            })
            .unwrap();
        assert_eq!(chunks, 2);
    }
}
