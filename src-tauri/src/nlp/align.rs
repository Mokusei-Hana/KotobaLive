use super::RubySegment;

/// Converts full-width Katakana (`ァ`..=`ヶ`, `ヽ`, `ヾ`) and half-width Katakana
/// (`ｦ`..=`ﾟ`, including voiced/semi-voiced combinations like `ｶﾞ` → `が`, `ﾊﾟ` → `ぱ`)
/// into Hiragana, leaving other characters (including `ー`, Hiragana, ASCII, punctuation) intact.
pub fn katakana_to_hiragana(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if ('\u{30A1}'..='\u{30F6}').contains(&c) || matches!(c, '\u{30FD}' | '\u{30FE}') {
            out.push(char::from_u32(c as u32 - 0x60).unwrap_or(c));
            continue;
        }
        if ('\u{FF66}'..='\u{FF9F}').contains(&c) {
            let next = chars.peek().copied();
            if let Some((hira, consumed_next)) = halfwidth_katakana_to_hiragana(c, next) {
                out.push(hira);
                if consumed_next {
                    chars.next();
                }
                continue;
            }
        }
        out.push(c);
    }

    out
}

fn halfwidth_katakana_to_hiragana(c: char, next: Option<char>) -> Option<(char, bool)> {
    let voiced = next == Some('\u{FF9E}');
    let semi_voiced = next == Some('\u{FF9F}');

    if voiced {
        let combined = match c {
            'ｳ' => Some('ゔ'),
            'ｶ' => Some('が'),
            'ｷ' => Some('ぎ'),
            'ｸ' => Some('ぐ'),
            'ｹ' => Some('げ'),
            'ｺ' => Some('ご'),
            'ｻ' => Some('ざ'),
            'ｼ' => Some('じ'),
            'ｽ' => Some('ず'),
            'ｾ' => Some('ぜ'),
            'ｿ' => Some('ぞ'),
            'ﾀ' => Some('だ'),
            'ﾁ' => Some('ぢ'),
            'ﾂ' => Some('づ'),
            'ﾃ' => Some('で'),
            'ﾄ' => Some('ど'),
            'ﾊ' => Some('ば'),
            'ﾋ' => Some('び'),
            'ﾌ' => Some('ぶ'),
            'ﾍ' => Some('べ'),
            'ﾎ' => Some('ぼ'),
            _ => None,
        };
        if let Some(hira) = combined {
            return Some((hira, true));
        }
    }

    if semi_voiced {
        let combined = match c {
            'ﾊ' => Some('ぱ'),
            'ﾋ' => Some('ぴ'),
            'ﾌ' => Some('ぷ'),
            'ﾍ' => Some('ぺ'),
            'ﾎ' => Some('ぽ'),
            _ => None,
        };
        if let Some(hira) = combined {
            return Some((hira, true));
        }
    }

    let base = match c {
        'ｦ' => 'を',
        'ｧ' => 'ぁ',
        'ｨ' => 'ぃ',
        'ｩ' => 'ぅ',
        'ｪ' => 'ぇ',
        'ｫ' => 'ぉ',
        'ｬ' => 'ゃ',
        'ｭ' => 'ゅ',
        'ｮ' => 'ょ',
        'ｯ' => 'っ',
        'ｰ' => 'ー',
        'ｱ' => 'あ',
        'ｲ' => 'い',
        'ｳ' => 'う',
        'ｴ' => 'え',
        'ｵ' => 'お',
        'ｶ' => 'か',
        'ｷ' => 'き',
        'ｸ' => 'く',
        'ｹ' => 'け',
        'ｺ' => 'こ',
        'ｻ' => 'さ',
        'ｼ' => 'し',
        'ｽ' => 'す',
        'ｾ' => 'せ',
        'ｿ' => 'そ',
        'ﾀ' => 'た',
        'ﾁ' => 'ち',
        'ﾂ' => 'つ',
        'ﾃ' => 'て',
        'ﾄ' => 'と',
        'ﾅ' => 'な',
        'ﾆ' => 'に',
        'ﾇ' => 'ぬ',
        'ﾈ' => 'ね',
        'ﾉ' => 'の',
        'ﾊ' => 'は',
        'ﾋ' => 'ひ',
        'ﾌ' => 'ふ',
        'ﾍ' => 'へ',
        'ﾎ' => 'ほ',
        'ﾏ' => 'ま',
        'ﾐ' => 'み',
        'ﾑ' => 'む',
        'ﾒ' => 'め',
        'ﾓ' => 'も',
        'ﾔ' => 'や',
        'ﾕ' => 'ゆ',
        'ﾖ' => 'よ',
        'ﾗ' => 'ら',
        'ﾘ' => 'り',
        'ﾙ' => 'る',
        'ﾚ' => 'れ',
        'ﾛ' => 'ろ',
        'ﾜ' => 'わ',
        'ﾝ' => 'ん',
        'ﾞ' => '゛',
        'ﾟ' => '゜',
        _ => return None,
    };
    Some((base, false))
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

/// Returns true if `c` is a full/half-width Katakana character or prolonged sound mark (`ー`).
#[inline]
pub fn is_katakana_or_prolonged(c: char) -> bool {
    ('\u{30A1}'..='\u{30FA}').contains(&c)
        || matches!(c, '\u{30FC}' | '\u{30FD}' | '\u{30FE}')
        || ('\u{FF66}'..='\u{FF9F}').contains(&c)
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

#[allow(clippy::too_many_arguments)]
fn collect_alignments(
    runs: &[SurfaceRun],
    reading: &[char],
    min_suffix: &[usize],
    run_idx: usize,
    read_pos: usize,
    dead: &mut [bool],
    current: &mut Vec<RubySegment>,
    solutions: &mut Vec<Vec<RubySegment>>,
    limit: usize,
) {
    if solutions.len() >= limit {
        return;
    }
    if run_idx == runs.len() {
        if read_pos == reading.len() {
            solutions.push(current.clone());
        }
        return;
    }
    if read_pos + min_suffix[run_idx] > reading.len() {
        return;
    }

    let stride = reading.len() + 1;
    let state_key = run_idx * stride + read_pos;
    if dead[state_key] {
        return;
    }

    let solutions_before = solutions.len();

    match &runs[run_idx] {
        SurfaceRun::NonKanji { text, match_chars } => {
            let end = read_pos + match_chars.len();
            if end <= reading.len() && reading[read_pos..end] == match_chars[..] {
                current.push(RubySegment {
                    text: text.clone(),
                    reading: None,
                });
                collect_alignments(
                    runs,
                    reading,
                    min_suffix,
                    run_idx + 1,
                    end,
                    dead,
                    current,
                    solutions,
                    limit,
                );
                current.pop();
            }
        }
        SurfaceRun::Kanji { text, char_count } => {
            if run_idx + 1 == runs.len() {
                if read_pos < reading.len() {
                    let seg_reading: String = reading[read_pos..].iter().collect();
                    current.push(RubySegment {
                        text: text.clone(),
                        reading: Some(seg_reading),
                    });
                    solutions.push(current.clone());
                    current.pop();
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
                    if solutions.len() >= limit {
                        break;
                    }
                    if !next_anchor.is_empty()
                        && (end + next_anchor.len() > reading.len()
                            || reading[end..end + next_anchor.len()] != *next_anchor)
                    {
                        continue;
                    }
                    let seg_reading: String = reading[read_pos..end].iter().collect();
                    current.push(RubySegment {
                        text: text.clone(),
                        reading: Some(seg_reading),
                    });
                    collect_alignments(
                        runs,
                        reading,
                        min_suffix,
                        run_idx + 1,
                        end,
                        dead,
                        current,
                        solutions,
                        limit,
                    );
                    current.pop();
                }
            }
        }
    }

    if solutions.len() == solutions_before {
        dead[state_key] = true;
    }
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

    let mut dead = vec![false; runs.len() * (reading_chars.len() + 1)];
    let mut current = Vec::with_capacity(runs.len());
    let mut solutions = Vec::with_capacity(2);
    collect_alignments(
        &runs,
        &reading_chars,
        &min_suffix,
        0,
        0,
        &mut dead,
        &mut current,
        &mut solutions,
        2,
    );
    // Only commit fine-grained kanji/okurigana alignment when the split is unambiguous;
    // ambiguous infix kana (e.g. `物の怪` -> `もののけ`) safely fall through to whole-middle ruby.
    if solutions.len() == 1 {
        return solutions.pop().unwrap();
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
