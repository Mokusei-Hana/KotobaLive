use crate::error::{AppError, AppResult};

pub const CLIP_SAMPLE_RATE: u32 = 16_000;
pub const CLIP_FILE_EXT: &str = "wav";

/// Standard Microsoft IMA ADPCM WAV format tag (`WAVE_FORMAT_DVI_ADPCM`).
const WAV_FORMAT_PCM: u16 = 0x0001;
const WAV_FORMAT_IMA_ADPCM: u16 = 0x0011;

/// 256-byte mono IMA ADPCM block: 4-byte header (1 sample) + 252 data bytes (504 nibbles) = 505 samples/block.
/// At 16kHz mono, 5 seconds (80,000 samples) occupies ~40.7 KB (~4x smaller than PCM16 WAV, ~24x smaller than 48kHz stereo WAV).
const IMA_BLOCK_ALIGN: usize = 256;
const IMA_SAMPLES_PER_BLOCK: usize = (IMA_BLOCK_ALIGN - 4) * 2 + 1;

const IMA_INDEX_TABLE: [i32; 16] = [
    -1, -1, -1, -1, 2, 4, 6, 8, -1, -1, -1, -1, 2, 4, 6, 8,
];

const IMA_STEP_TABLE: [i32; 89] = [
    7, 8, 9, 10, 11, 12, 13, 14, 16, 17, 19, 21, 23, 25, 28, 31, 34, 37, 41, 45, 50, 55, 60, 66,
    73, 80, 88, 97, 107, 118, 130, 143, 157, 173, 190, 209, 230, 253, 279, 307, 337, 371, 408, 449,
    494, 544, 598, 658, 724, 796, 876, 963, 1060, 1166, 1282, 1411, 1552, 1707, 1878, 2066, 2272,
    2499, 2749, 3024, 3327, 3660, 4026, 4428, 4871, 5358, 5894, 6484, 7132, 7845, 8630, 9493,
    10442, 11487, 12635, 13899, 15289, 16818, 18500, 20350, 22385, 24623, 27086, 29794, 32767,
];

#[inline]
fn f32_to_i16(sample: f32) -> i16 {
    let clamped = if sample.is_finite() {
        sample.clamp(-1.0, 1.0)
    } else {
        0.0
    };
    (clamped * 32767.0).round() as i16
}

#[inline]
fn encode_nibble(sample: i32, predictor: &mut i32, step_index: &mut i32) -> u8 {
    let step = IMA_STEP_TABLE[*step_index as usize];
    let mut diff = sample - *predictor;
    let mut nibble = 0u8;

    if diff < 0 {
        nibble = 8;
        diff = -diff;
    }

    let mut delta = step >> 3;
    if diff >= step {
        nibble |= 4;
        diff -= step;
        delta += step;
    }
    if diff >= (step >> 1) {
        nibble |= 2;
        diff -= step >> 1;
        delta += step >> 1;
    }
    if diff >= (step >> 2) {
        nibble |= 1;
        delta += step >> 2;
    }

    if (nibble & 8) != 0 {
        *predictor -= delta;
    } else {
        *predictor += delta;
    }
    *predictor = (*predictor).clamp(-32768, 32767);
    *step_index = (*step_index + IMA_INDEX_TABLE[nibble as usize]).clamp(0, 88);

    nibble
}

#[inline]
fn decode_nibble(nibble: u8, predictor: &mut i32, step_index: &mut i32) -> i16 {
    let step = IMA_STEP_TABLE[*step_index as usize];
    let mut delta = step >> 3;
    if (nibble & 4) != 0 {
        delta += step;
    }
    if (nibble & 2) != 0 {
        delta += step >> 1;
    }
    if (nibble & 1) != 0 {
        delta += step >> 2;
    }

    if (nibble & 8) != 0 {
        *predictor -= delta;
    } else {
        *predictor += delta;
    }
    *predictor = (*predictor).clamp(-32768, 32767);
    *step_index = (*step_index + IMA_INDEX_TABLE[(nibble & 0x0F) as usize]).clamp(0, 88);

    *predictor as i16
}

/// Encodes 16kHz mono `f32` PCM samples into a compact standard Microsoft IMA ADPCM WAV container.
pub fn encode_ima_adpcm_wav(samples_f32: &[f32], sample_rate: u32) -> Vec<u8> {
    let rate = if sample_rate == 0 {
        CLIP_SAMPLE_RATE
    } else {
        sample_rate
    };
    let total_samples = samples_f32.len();
    let num_blocks = if total_samples == 0 {
        0
    } else {
        total_samples.div_ceil(IMA_SAMPLES_PER_BLOCK)
    };
    let data_bytes_len = num_blocks * IMA_BLOCK_ALIGN;

    // RIFF header (12) + fmt chunk (28) + fact chunk (12) + data chunk header (8) = 60 bytes
    let total_wav_size = 60 + data_bytes_len;
    let mut out = Vec::with_capacity(total_wav_size);

    let riff_chunk_size = (total_wav_size - 8) as u32;
    let avg_bytes_per_sec =
        ((rate as u64 * IMA_BLOCK_ALIGN as u64) / IMA_SAMPLES_PER_BLOCK as u64) as u32;

    // RIFF header
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_chunk_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");

    // fmt chunk (20 bytes payload: 16 standard + 2 cbSize + 2 samplesPerBlock)
    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&20u32.to_le_bytes());
    out.extend_from_slice(&WAV_FORMAT_IMA_ADPCM.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes()); // mono
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&avg_bytes_per_sec.to_le_bytes());
    out.extend_from_slice(&(IMA_BLOCK_ALIGN as u16).to_le_bytes());
    out.extend_from_slice(&4u16.to_le_bytes()); // 4 bits per sample
    out.extend_from_slice(&2u16.to_le_bytes()); // cbSize
    out.extend_from_slice(&(IMA_SAMPLES_PER_BLOCK as u16).to_le_bytes());

    // fact chunk (exact sample length so decoders trim block-end padding accurately)
    out.extend_from_slice(b"fact");
    out.extend_from_slice(&4u32.to_le_bytes());
    out.extend_from_slice(&(total_samples as u32).to_le_bytes());

    // data chunk
    out.extend_from_slice(b"data");
    out.extend_from_slice(&(data_bytes_len as u32).to_le_bytes());

    let mut step_index = 0i32;

    for block_idx in 0..num_blocks {
        let block_start = block_idx * IMA_SAMPLES_PER_BLOCK;
        let first_sample = f32_to_i16(samples_f32[block_start]);
        let mut predictor = first_sample as i32;

        // 4-byte IMA block header: i16 predictor, u8 step_index, u8 reserved(0)
        out.extend_from_slice(&first_sample.to_le_bytes());
        out.push(step_index as u8);
        out.push(0u8);

        let mut sample_offset = 1usize;
        while sample_offset < IMA_SAMPLES_PER_BLOCK {
            let s1_idx = block_start + sample_offset;
            let s2_idx = s1_idx + 1;

            let s1 = samples_f32.get(s1_idx).copied().map(f32_to_i16).unwrap_or(0) as i32;
            let n1 = encode_nibble(s1, &mut predictor, &mut step_index);

            let s2 = samples_f32.get(s2_idx).copied().map(f32_to_i16).unwrap_or(0) as i32;
            let n2 = encode_nibble(s2, &mut predictor, &mut step_index);

            out.push((n1 & 0x0F) | ((n2 & 0x0F) << 4));
            sample_offset += 2;
        }
    }

    out
}

/// Encodes mono 16-bit signed PCM into a standard uncompressed RIFF/WAVE file
/// universally supported by WebAudio, `<audio>`, and Windows `PlaySoundW`.
pub fn encode_pcm16_wav(samples_i16: &[i16], sample_rate: u32) -> Vec<u8> {
    let rate = if sample_rate == 0 {
        CLIP_SAMPLE_RATE
    } else {
        sample_rate
    };
    let data_bytes_len = (samples_i16.len() * 2) as u32;
    let riff_size = 36 + data_bytes_len;

    let mut out = Vec::with_capacity(44 + data_bytes_len as usize);
    out.extend_from_slice(b"RIFF");
    out.extend_from_slice(&riff_size.to_le_bytes());
    out.extend_from_slice(b"WAVE");

    out.extend_from_slice(b"fmt ");
    out.extend_from_slice(&16u32.to_le_bytes());
    out.extend_from_slice(&WAV_FORMAT_PCM.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&rate.to_le_bytes());
    out.extend_from_slice(&(rate * 2).to_le_bytes());
    out.extend_from_slice(&2u16.to_le_bytes());
    out.extend_from_slice(&16u16.to_le_bytes());

    out.extend_from_slice(b"data");
    out.extend_from_slice(&data_bytes_len.to_le_bytes());
    for &sample in samples_i16 {
        out.extend_from_slice(&sample.to_le_bytes());
    }
    out
}

/// Decodes a mono IMA ADPCM (`0x0011`) or linear PCM16 (`0x0001`) WAV buffer into `(sample_rate, samples_i16)`.
pub fn decode_wav_to_pcm16(wav_bytes: &[u8]) -> AppResult<(u32, Vec<i16>)> {
    if wav_bytes.len() < 12 || &wav_bytes[0..4] != b"RIFF" || &wav_bytes[8..12] != b"WAVE" {
        return Err(AppError::InvalidInput("invalid WAV header".to_string()));
    }

    let mut offset = 12usize;
    let mut format_tag = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut block_align = 0u16;
    let mut bits_per_sample = 0u16;
    let mut samples_per_block = 0u16;
    let mut fact_samples: Option<usize> = None;
    let mut data_slice: Option<&[u8]> = None;

    while offset + 8 <= wav_bytes.len() {
        let chunk_id = &wav_bytes[offset..offset + 4];
        let chunk_size = u32::from_le_bytes([
            wav_bytes[offset + 4],
            wav_bytes[offset + 5],
            wav_bytes[offset + 6],
            wav_bytes[offset + 7],
        ]) as usize;
        offset += 8;

        let end = offset.saturating_add(chunk_size).min(wav_bytes.len());
        let payload = &wav_bytes[offset..end];

        match chunk_id {
            b"fmt " => {
                if payload.len() < 16 {
                    return Err(AppError::InvalidInput("truncated WAV fmt chunk".to_string()));
                }
                format_tag = u16::from_le_bytes([payload[0], payload[1]]);
                channels = u16::from_le_bytes([payload[2], payload[3]]);
                sample_rate =
                    u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
                block_align = u16::from_le_bytes([payload[12], payload[13]]);
                bits_per_sample = u16::from_le_bytes([payload[14], payload[15]]);
                if format_tag == WAV_FORMAT_IMA_ADPCM && payload.len() >= 20 {
                    samples_per_block = u16::from_le_bytes([payload[18], payload[19]]);
                }
            }
            b"fact" => {
                if payload.len() >= 4 {
                    fact_samples = Some(u32::from_le_bytes([
                        payload[0], payload[1], payload[2], payload[3],
                    ]) as usize);
                }
            }
            b"data" => {
                data_slice = Some(payload);
            }
            _ => {}
        }

        // RIFF chunks are word-aligned (padded by 1 byte when chunk_size is odd).
        offset = end + (chunk_size & 1);
    }

    if channels != 1 || sample_rate == 0 {
        return Err(AppError::InvalidInput(format!(
            "unsupported WAV format: channels={channels}, sample_rate={sample_rate}"
        )));
    }
    let data = data_slice
        .ok_or_else(|| AppError::InvalidInput("WAV missing data chunk".to_string()))?;

    match format_tag {
        WAV_FORMAT_PCM => {
            if bits_per_sample != 16 {
                return Err(AppError::InvalidInput(format!(
                    "unsupported PCM bits_per_sample: {bits_per_sample}"
                )));
            }
            let mut samples = Vec::with_capacity(data.len() / 2);
            for pair in data.chunks_exact(2) {
                samples.push(i16::from_le_bytes([pair[0], pair[1]]));
            }
            Ok((sample_rate, samples))
        }
        WAV_FORMAT_IMA_ADPCM => {
            let align = block_align as usize;
            if align < 4 {
                return Err(AppError::InvalidInput(
                    "invalid IMA ADPCM block_align".to_string(),
                ));
            }
            let max_spb = (align - 4).saturating_mul(2).saturating_add(1);
            let spb = if samples_per_block > 0 {
                let declared = samples_per_block as usize;
                if declared > max_spb {
                    return Err(AppError::InvalidInput(format!(
                        "invalid IMA ADPCM samples_per_block {declared} exceeds block capacity {max_spb}"
                    )));
                }
                declared
            } else {
                max_spb
            };

            let block_count = data.len() / align;
            let total_samples = block_count.checked_mul(spb).ok_or_else(|| {
                AppError::InvalidInput("IMA ADPCM decoded sample count overflow".to_string())
            })?;
            let reserve = fact_samples.map_or(total_samples, |exact| exact.min(total_samples));
            let mut samples = Vec::with_capacity(reserve);

            for block in data.chunks_exact(align) {
                let mut predictor = i16::from_le_bytes([block[0], block[1]]) as i32;
                let mut step_index = (block[2] as i32).clamp(0, 88);
                samples.push(predictor as i16);

                let mut decoded_in_block = 1usize;
                for &byte in &block[4..] {
                    if decoded_in_block >= spb {
                        break;
                    }
                    samples.push(decode_nibble(byte & 0x0F, &mut predictor, &mut step_index));
                    decoded_in_block += 1;

                    if decoded_in_block >= spb {
                        break;
                    }
                    samples.push(decode_nibble(
                        (byte >> 4) & 0x0F,
                        &mut predictor,
                        &mut step_index,
                    ));
                    decoded_in_block += 1;
                }
            }

            if let Some(exact) = fact_samples {
                if exact < samples.len() {
                    samples.truncate(exact);
                }
            }

            Ok((sample_rate, samples))
        }
        other => Err(AppError::InvalidInput(format!(
            "unsupported WAV format tag: 0x{other:04x}"
        ))),
    }
}

/// Decodes a stored clip (IMA ADPCM or PCM16 WAV) and produces a universally playable PCM16 WAV
/// along with `(sample_rate, duration_ms, pcm16_wav_bytes)`.
pub fn transcode_clip_to_pcm16_wav(raw_bytes: &[u8]) -> AppResult<(u32, u32, Vec<u8>)> {
    let (sample_rate, samples) = decode_wav_to_pcm16(raw_bytes)?;
    let duration_ms = ((samples.len() as u64 * 1000) / sample_rate as u64) as u32;
    let pcm_wav = encode_pcm16_wav(&samples, sample_rate);
    Ok((sample_rate, duration_ms, pcm_wav))
}

/// Lightweight zero-dependency standard Base64 encoder for returning WAV payloads over IPC.
pub fn encode_base64(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    let mut chunks = input.chunks_exact(3);

    for chunk in &mut chunks {
        let n = ((chunk[0] as u32) << 16) | ((chunk[1] as u32) << 8) | (chunk[2] as u32);
        out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
        out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
        out.push(TABLE[(n & 0x3F) as usize] as char);
    }

    let rem = chunks.remainder();
    match rem.len() {
        1 => {
            let n = (rem[0] as u32) << 16;
            out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
            out.push('=');
            out.push('=');
        }
        2 => {
            let n = ((rem[0] as u32) << 16) | ((rem[1] as u32) << 8);
            out.push(TABLE[((n >> 18) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 12) & 0x3F) as usize] as char);
            out.push(TABLE[((n >> 6) & 0x3F) as usize] as char);
            out.push('=');
        }
        _ => {}
    }

    out
}
