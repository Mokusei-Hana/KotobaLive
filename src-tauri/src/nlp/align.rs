use super::RubySegment;

/// Converts Katakana characters (`ァ`..=`ヶ`) to Hiragana (`ぁ`..=`ゖ`),
/// leaving all other characters (including `ー`, Hiragana, ASCII, punctuation) unchanged.
pub fn katakana_to_hiragana(input: &str) -> String {
    input
        .chars()
        .map(|c| {
            if ('\u{30A1}'..='\u{30F6}').contains(&c) {
                char::from_u32(c as u32 - 0x60).unwrap_or(c)
            } else {
                c
            }
        })
        .collect()
}

/// Returns true if `c` is a CJK ideograph or ideographic iteration/symbol mark (`々`, `〆`, `〇`).
#[inline]
pub fn is_kanji(c: char) -> bool {
    ('\u{4E00}'..='\u{9FFF}').contains(&c)
        || ('\u{3400}'..='\u{4DBF}').contains(&c)
        || ('\u{F900}'..='\u{FAFF}').contains(&c)
        || matches!(c, '\u{3005}' | '\u{3006}' | '\u{3007}')
}

/// Returns true if `c` is a Hiragana character (`ぁ`..=`ゖ`, `ゝ`, `ゞ`).
#[inline]
pub fn is_hiragana(c: char) -> bool {
    ('\u{3041}'..='\u{3096}').contains(&c) || matches!(c, '\u{309D}' | '\u{309E}')
}

/// Returns true if `c` is a Katakana character or prolonged sound mark (`ー`).
#[inline]
pub fn is_katakana_or_prolonged(c: char) -> bool {
    ('\u{30A1}'..='\u{30FA}').contains(&c) || matches!(c, '\u{30FC}' | '\u{30FD}' | '\u{30FE}')
}

/// Returns true if `s` consists solely of Hiragana/Katakana (and prolonged sound marks).
pub fn is_all_kana(s: &str) -> bool {
    !s.is_empty()
        && s.chars()
            .all(|c| is_hiragana(c) || is_katakana_or_prolonged(c))
}

/// Returns true if `s` contains at least one Kanji character.
pub fn contains_kanji(s: &str) -> bool {
    s.chars().any(is_kanji)
}

#[derive(Debug)]
enum SurfaceRun {
    Kanji {
        text: String,
        char_count: usize,
    },
    NonKanji {
        text: String,
        match_chars: Vec<char>,
    },
}

/// Splits a surface string (known to contain at least one Kanji) into alternating
/// Kanji and NonKanji runs. Small `ヶ`/`ヵ` adjacent to Kanji (e.g. `一ヶ月`, `霞ヶ関`)
/// are absorbed into the Kanji run because their reading is typically `か`/`が`, not `け`.
fn split_surface_runs(surface: &str) -> Vec<SurfaceRun> {
    let chars: Vec<char> = surface.chars().collect();
    let mut runs: Vec<SurfaceRun> = Vec::new();
    let mut i = 0;

    while i < chars.len() {
        let is_kanji_char = |idx: usize| -> bool {
            let c = chars[idx];
            if is_kanji(c) {
                return true;
            }
            if matches!(c, 'ヶ' | 'ヵ') {
                let prev_is_kanji = idx > 0 && is_kanji(chars[idx - 1]);
                let next_is_kanji = idx + 1 < chars.len() && is_kanji(chars[idx + 1]);
                return prev_is_kanji || next_is_kanji;
            }
            false
        };

        if is_kanji_char(i) {
            let start = i;
            while i < chars.len() && is_kanji_char(i) {
                i += 1;
            }
            let text: String = chars[start..i].iter().collect();
            runs.push(SurfaceRun::Kanji {
                text,
                char_count: i - start,
            });
        } else {
            let start = i;
            while i < chars.len() && !is_kanji_char(i) {
                i += 1;
            }
            let text: String = chars[start..i].iter().collect();
            let match_chars: Vec<char> = katakana_to_hiragana(&text).chars().collect();
            runs.push(SurfaceRun::NonKanji { text, match_chars });
        }
    }

    runs
}

fn match_runs(
    runs: &[SurfaceRun],
    reading: &[char],
    min_suffix: &[usize],
    run_idx: usize,
    read_pos: usize,
    failed: &mut [bool],
    out: &mut Vec<RubySegment>,
) -> bool {
    if run_idx == runs.len() {
        return read_pos == reading.len();
    }
    if read_pos + min_suffix[run_idx] > reading.len() {
        return false;
    }

    let stride = reading.len() + 1;
    let state_key = run_idx * stride + read_pos;
    if failed[state_key] {
        return false;
    }

    match &runs[run_idx] {
        SurfaceRun::NonKanji { text, match_chars } => {
            let end = read_pos + match_chars.len();
            if end <= reading.len() && reading[read_pos..end] == match_chars[..] {
                out.push(RubySegment {
                    text: text.clone(),
                    reading: None,
                });
                if match_runs(runs, reading, min_suffix, run_idx + 1, end, failed, out) {
                    return true;
                }
                out.pop();
            }
        }
        SurfaceRun::Kanji { text, char_count } => {
            if run_idx + 1 == runs.len() {
                if read_pos < reading.len() {
                    let seg_reading: String = reading[read_pos..].iter().collect();
                    out.push(RubySegment {
                        text: text.clone(),
                        reading: Some(seg_reading),
                    });
                    return true;
                }
            } else {
                let max_end = reading.len() - min_suffix[run_idx + 1];
                let next_anchor = match &runs[run_idx + 1] {
                    SurfaceRun::NonKanji { match_chars, .. } => match_chars.as_slice(),
                    SurfaceRun::Kanji { .. } => &[],
                };

                // Prefer readings at least as long as the kanji count, then fall back to shorter ones.
                let min_preferred = (read_pos + *char_count).min(max_end + 1);
                let primary_range = min_preferred..=max_end;
                let fallback_range = (read_pos + 1)..min_preferred;

                for end in primary_range.chain(fallback_range) {
                    if !next_anchor.is_empty()
                        && (end + next_anchor.len() > reading.len()
                            || reading[end..end + next_anchor.len()] != *next_anchor)
                    {
                        continue;
                    }
                    let seg_reading: String = reading[read_pos..end].iter().collect();
                    out.push(RubySegment {
                        text: text.clone(),
                        reading: Some(seg_reading),
                    });
                    if match_runs(runs, reading, min_suffix, run_idx + 1, end, failed, out) {
                        return true;
                    }
                    out.pop();
                }
            }
        }
    }

    failed[state_key] = true;
    false
}

/// Aligns a token's `surface` with its Hiragana `reading_hira` to produce minimal,
/// okurigana-aware `RubySegment` spans.
///
/// Invariant: concatenating `seg.text` for all returned segments always equals `surface`.
pub fn align_ruby(surface: &str, reading_hira: &str) -> Vec<RubySegment> {
    if surface.is_empty() {
        return Vec::new();
    }

    if !contains_kanji(surface) || reading_hira.is_empty() || reading_hira == "*" {
        return vec![RubySegment {
            text: surface.to_string(),
            reading: None,
        }];
    }

    let runs = split_surface_runs(surface);
    if runs.len() == 1 {
        return vec![RubySegment {
            text: surface.to_string(),
            reading: Some(reading_hira.to_string()),
        }];
    }

    let reading_chars: Vec<char> = reading_hira.chars().collect();
    let mut min_suffix = vec![0_usize; runs.len() + 1];
    for idx in (0..runs.len()).rev() {
        let min_here = match &runs[idx] {
            SurfaceRun::Kanji { .. } => 1,
            SurfaceRun::NonKanji { match_chars, .. } => match_chars.len(),
        };
        min_suffix[idx] = min_suffix[idx + 1] + min_here;
    }

    let mut failed = vec![false; runs.len() * (reading_chars.len() + 1)];
    let mut aligned = Vec::with_capacity(runs.len());
    if match_runs(
        &runs,
        &reading_chars,
        &min_suffix,
        0,
        0,
        &mut failed,
        &mut aligned,
    ) {
        return aligned;
    }

    // Partial fallback: strip matching leading/trailing kana anchors if possible,
    // and attach the remaining reading to the middle span.
    let mut start_run = 0;
    let mut end_run = runs.len();
    let mut read_start = 0;
    let mut read_end = reading_chars.len();

    let mut prefix_seg: Option<RubySegment> = None;
    if let Some(SurfaceRun::NonKanji { text, match_chars }) = runs.first() {
        if read_start + match_chars.len() < read_end
            && reading_chars[read_start..read_start + match_chars.len()] == match_chars[..]
        {
            prefix_seg = Some(RubySegment {
                text: text.clone(),
                reading: None,
            });
            start_run += 1;
            read_start += match_chars.len();
        }
    }

    let mut suffix_seg: Option<RubySegment> = None;
    if end_run > start_run {
        if let Some(SurfaceRun::NonKanji { text, match_chars }) = runs.get(end_run - 1) {
            if read_start + match_chars.len() < read_end
                && reading_chars[read_end - match_chars.len()..read_end] == match_chars[..]
            {
                suffix_seg = Some(RubySegment {
                    text: text.clone(),
                    reading: None,
                });
                end_run -= 1;
                read_end -= match_chars.len();
            }
        }
    }

    if start_run < end_run && read_start < read_end {
        let middle_text: String = runs[start_run..end_run]
            .iter()
            .map(|r| match r {
                SurfaceRun::Kanji { text, .. } | SurfaceRun::NonKanji { text, .. } => text.as_str(),
            })
            .collect();
        let middle_reading: String = reading_chars[read_start..read_end].iter().collect();

        let mut fallback = Vec::with_capacity(3);
        if let Some(seg) = prefix_seg {
            fallback.push(seg);
        }
        fallback.push(RubySegment {
            text: middle_text,
            reading: Some(middle_reading),
        });
        if let Some(seg) = suffix_seg {
            fallback.push(seg);
        }
        return fallback;
    }

    // Ultimate safe fallback: whole surface receives the entire reading.
    vec![RubySegment {
        text: surface.to_string(),
        reading: Some(reading_hira.to_string()),
    }]
}
