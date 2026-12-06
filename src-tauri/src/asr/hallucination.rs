/// Decoded segment metadata extracted from `whisper.cpp` before post-filtering.
#[derive(Debug, Clone)]
pub struct DecodedSegment {
    pub text: String,
    pub no_speech_prob: f32,
}

/// High-confidence Japanese & multilingual YouTube/subtitle Whisper hallucination phrases
/// commonly emitted during silence, applause, or pure background music.
/// Matched ONLY against the entire normalized utterance (never stripped from real sentences).
const STRICT_HALLUCINATION_PHRASES: &[&str] = &[
    "ご視聴ありがとうございました",
    "ご視聴ありがとうございます",
    "ご視聴いただきありがとうございました",
    "ご視聴いただきありがとうございます",
    "最後までご視聴いただきありがとうございました",
    "最後までご視聴ありがとうございました",
    "ご覧いただきありがとうございました",
    "ご覧いただきありがとうございます",
    "チャンネル登録よろしくお願いします",
    "チャンネル登録お願いします",
    "チャンネル登録と高評価よろしくお願いします",
    "チャンネル登録高評価よろしくお願いします",
    "高評価よろしくお願いします",
    "グッドボタンよろしくお願いします",
    "また次の動画でお会いしましょう",
    "次の動画でお会いしましょう",
    "次回もお楽しみに",
    "字幕",
    "日本語字幕",
    "字幕作成",
    "字幕提供",
    "amaraorg",
    "mbcニュース",
    "エンディング",
    "音楽",
    "拍手",
    "無音",
    "bgm",
    "blank_audio",
    "thankyouforwatching",
    "thanksforwatching",
    "subtitlesby",
    "you",
    "bye",
];

/// Polite short phrases that legitimately appear in Japanese live streams when spoken clearly,
/// so they are only suppressed when Whisper reports high `no_speech_prob` or audio energy is weak.
const SOFT_HALLUCINATION_PHRASES: &[&str] = &[
    "ありがとうございました",
    "ありがとうございます",
    "お疲れ様でした",
    "おつかれさまでした",
    "おやすみなさい",
    "おわり",
    "終わり",
    "バイバイ",
    "はい",
    "ん",
    "あ",
];

const NO_SPEECH_HARD_DROP: f32 = 0.88;
const NO_SPEECH_SOFT_DROP: f32 = 0.72;
const NO_SPEECH_SHORT_SEGMENT_DROP: f32 = 0.78;
const LOW_ENERGY_RMS_THRESHOLD: f32 = 0.004;
const SOFT_SHORT_RMS_THRESHOLD: f32 = 0.008;

/// Computes RMS energy of a 16kHz normalized `f32` audio buffer.
pub fn compute_rms(samples: &[f32]) -> f32 {
    if samples.is_empty() {
        return 0.0;
    }
    let sum_sq: f64 = samples.iter().map(|&s| (s as f64) * (s as f64)).sum();
    (sum_sq / samples.len() as f64).sqrt() as f32
}

/// Sanitizes a glossary/initial prompt for `whisper.cpp` (strips NUL bytes,
/// collapses newlines, and bounds Unicode character length).
pub fn sanitize_initial_prompt(prompt: &str, max_chars: usize) -> Option<String> {
    if max_chars == 0 {
        return None;
    }
    let cleaned: String = prompt
        .replace('\0', "")
        .replace(['\r', '\n'], " ")
        .trim()
        .chars()
        .take(max_chars)
        .collect();
    if cleaned.is_empty() {
        None
    } else {
        Some(cleaned)
    }
}

/// Filters Whisper decoded segments to mitigate silence/BGM hallucinations and
/// repetitive decoding loops. Returns `None` when the output should be suppressed.
pub fn filter_decoded_segments(segments: &[DecodedSegment], audio_rms: f32) -> Option<String> {
    if segments.is_empty() {
        return None;
    }

    let mut kept_texts = Vec::with_capacity(segments.len());
    let mut prob_sum = 0.0_f32;
    let mut prob_count = 0usize;

    for seg in segments {
        if seg.no_speech_prob >= NO_SPEECH_HARD_DROP {
            continue;
        }
        let cleaned = strip_non_speech_annotations(&seg.text);
        if cleaned.is_empty() {
            continue;
        }
        if seg.no_speech_prob >= NO_SPEECH_SOFT_DROP && audio_rms < LOW_ENERGY_RMS_THRESHOLD {
            continue;
        }
        if seg.no_speech_prob >= NO_SPEECH_SHORT_SEGMENT_DROP
            && cleaned.chars().count() <= 4
            && audio_rms < SOFT_SHORT_RMS_THRESHOLD
        {
            continue;
        }
        prob_sum += seg.no_speech_prob;
        prob_count += 1;
        kept_texts.push(cleaned);
    }

    if kept_texts.is_empty() {
        return None;
    }

    let combined = collapse_spaces(&kept_texts.join(" "));
    if combined.is_empty() || is_only_punctuation_or_symbols(&combined) {
        return None;
    }

    let normalized = normalize_for_match(&combined);
    if normalized.is_empty() {
        return None;
    }

    if STRICT_HALLUCINATION_PHRASES
        .iter()
        .any(|&phrase| normalized == phrase)
    {
        return None;
    }

    let avg_no_speech_prob = if prob_count > 0 {
        prob_sum / prob_count as f32
    } else {
        0.0
    };
    if (avg_no_speech_prob >= 0.68
        || (avg_no_speech_prob >= 0.45 && audio_rms < LOW_ENERGY_RMS_THRESHOLD))
        && SOFT_HALLUCINATION_PHRASES
            .iter()
            .any(|&phrase| normalized == phrase)
    {
        return None;
    }

    if is_repetitive_hallucination(&combined) {
        return None;
    }

    Some(combined)
}

/// Removes bracketed non-speech sound tags (`[音楽]`, `(拍手)`, `【BGM】`, `[BLANK_AUDIO]`, etc.)
/// and standalone musical note markers.
fn strip_non_speech_annotations(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;

    while i < chars.len() {
        let open = chars[i];
        let close_opt = match open {
            '[' => Some(']'),
            '(' => Some(')'),
            '（' => Some('）'),
            '【' => Some('】'),
            '*' => Some('*'),
            _ => None,
        };

        if let Some(close) = close_opt {
            if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == close) {
                let inner: String = chars[i + 1..i + 1 + rel_end].iter().collect();
                if is_non_speech_cue(&inner) {
                    i += rel_end + 2;
                    continue;
                }
            }
        }

        if !matches!(open, '♪' | '♫' | '🎵' | '🎶' | '♬') {
            out.push(open);
        }
        i += 1;
    }

    collapse_spaces(&out)
}

fn is_non_speech_cue(inner: &str) -> bool {
    let lower = inner.trim().to_ascii_lowercase();
    if lower.is_empty() {
        return true;
    }
    matches!(
        lower.as_str(),
        "音楽"
            | "拍手"
            | "笑"
            | "笑い"
            | "歓声"
            | "無音"
            | "咳"
            | "ため息"
            | "bgm"
            | "music"
            | "applause"
            | "laughter"
            | "laughing"
            | "silence"
            | "blank_audio"
            | "inaudible"
            | "cheering"
            | "singing"
            | "se"
            | "効果音"
            | "字幕"
    ) || lower.contains("音楽")
        || lower.contains("music")
        || lower.contains("applause")
        || lower.contains("blank_audio")
}

fn collapse_spaces(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut last_space = true;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !last_space {
                out.push(' ');
                last_space = true;
            }
        } else {
            out.push(ch);
            last_space = false;
        }
    }
    out.trim().to_string()
}

fn is_only_punctuation_or_symbols(s: &str) -> bool {
    s.chars().all(|c| {
        c.is_whitespace()
            || c.is_ascii_punctuation()
            || matches!(
                c,
                '。' | '、'
                    | '！'
                    | '？'
                    | '…'
                    | '‥'
                    | '・'
                    | 'ー'
                    | '〜'
                    | '～'
                    | '「'
                    | '」'
                    | '『'
                    | '』'
                    | '（'
                    | '）'
                    | '【'
                    | '】'
                    | '♪'
                    | '♫'
            )
    })
}

fn normalize_for_match(s: &str) -> String {
    s.chars()
        .filter(|&c| {
            !c.is_whitespace()
                && !c.is_ascii_punctuation()
                && !matches!(
                    c,
                    '。' | '、'
                        | '！'
                        | '？'
                        | '…'
                        | '‥'
                        | '・'
                        | '「'
                        | '」'
                        | '『'
                        | '』'
                        | '（'
                        | '）'
                        | '【'
                        | '】'
                        | '♪'
                        | '♫'
                        | '〜'
                        | '～'
                )
        })
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

/// Detects degenerate single-character or N-gram repetition loops produced by Whisper decoding.
fn is_repetitive_hallucination(text: &str) -> bool {
    let compact: Vec<char> = text
        .chars()
        .filter(|c| !c.is_whitespace() && !matches!(c, '。' | '、' | ',' | '.' | '!' | '！'))
        .collect();
    let len = compact.len();
    if len < 8 {
        return false;
    }

    // 1. Consecutive identical character run >= 8 (e.g. "ああああああああ").
    let mut run = 1usize;
    for w in compact.windows(2) {
        if w[0] == w[1] {
            run += 1;
            if run >= 8 {
                return true;
            }
        } else {
            run = 1;
        }
    }

    // 2. Repeated short phrase (2..=16 chars) appearing >= 4 consecutive times.
    let max_unit = (len / 4).min(16);
    for unit_len in 2..=max_unit {
        let mut idx = 0usize;
        while idx + unit_len * 4 <= len {
            let unit = &compact[idx..idx + unit_len];
            let mut reps = 1usize;
            while idx + (reps + 1) * unit_len <= len
                && &compact[idx + reps * unit_len..idx + (reps + 1) * unit_len] == unit
            {
                reps += 1;
            }
            if reps >= 4 && reps * unit_len * 100 >= len * 65 {
                return true;
            }
            idx += 1;
        }
    }

    // 3. Extremely low lexical diversity on longer outputs (compression-ratio proxy).
    if len >= 24 {
        let mut unique = compact.clone();
        unique.sort_unstable();
        unique.dedup();
        if (unique.len() as f32 / len as f32) < 0.16 {
            return true;
        }
    }

    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn suppresses_strict_hallucinations_and_music_cues() {
        let yt = vec![DecodedSegment {
            text: "ご視聴ありがとうございました。".to_string(),
            no_speech_prob: 0.25,
        }];
        assert_eq!(filter_decoded_segments(&yt, 0.05), None);

        let bgm = vec![DecodedSegment {
            text: "♪ [音楽] (拍手) ♪".to_string(),
            no_speech_prob: 0.30,
        }];
        assert_eq!(filter_decoded_segments(&bgm, 0.05), None);

        let high_nosp = vec![DecodedSegment {
            text: "こんにちは".to_string(),
            no_speech_prob: 0.88,
        }];
        assert_eq!(filter_decoded_segments(&high_nosp, 0.05), None);
    }

    #[test]
    fn suppresses_repetitive_loops_but_preserves_normal_japanese() {
        let loop_seg = vec![DecodedSegment {
            text: "ありがとう、ありがとう、ありがとう、ありがとう、ありがとう".to_string(),
            no_speech_prob: 0.10,
        }];
        assert_eq!(filter_decoded_segments(&loop_seg, 0.05), None);

        let loud_thanks = vec![DecodedSegment {
            text: "ありがとうございました！".to_string(),
            no_speech_prob: 0.08,
        }];
        assert_eq!(
            filter_decoded_segments(&loud_thanks, 0.05).as_deref(),
            Some("ありがとうございました！")
        );

        let weak_thanks = vec![DecodedSegment {
            text: "ありがとうございました".to_string(),
            no_speech_prob: 0.55,
        }];
        assert_eq!(filter_decoded_segments(&weak_thanks, 0.003), None);

        let real_sentence = vec![DecodedSegment {
            text: "今日は渋谷のライブに来てくれて本当にありがとう！".to_string(),
            no_speech_prob: 0.04,
        }];
        assert_eq!(
            filter_decoded_segments(&real_sentence, 0.06).as_deref(),
            Some("今日は渋谷のライブに来てくれて本当にありがとう！")
        );
    }

    #[test]
    fn preserves_short_idol_mc_interjections_and_soft_greetings() {
        // Short lively MC exclamation with moderate Whisper no_speech_prob over live BGM
        let exclamation = vec![DecodedSegment {
            text: "かわいい！".to_string(),
            no_speech_prob: 0.66,
        }];
        assert_eq!(
            filter_decoded_segments(&exclamation, 0.05).as_deref(),
            Some("かわいい！")
        );

        // Softly spoken genuine greeting (low no_speech_prob, gentle volume)
        let soft_thanks = vec![DecodedSegment {
            text: "ありがとうございます".to_string(),
            no_speech_prob: 0.18,
        }];
        assert_eq!(
            filter_decoded_segments(&soft_thanks, 0.005).as_deref(),
            Some("ありがとうございます")
        );

        // Lively farewell over stage BGM
        let bye_bgm = vec![DecodedSegment {
            text: "バイバイ！".to_string(),
            no_speech_prob: 0.52,
        }];
        assert_eq!(
            filter_decoded_segments(&bye_bgm, 0.04).as_deref(),
            Some("バイバイ！")
        );
    }
}
