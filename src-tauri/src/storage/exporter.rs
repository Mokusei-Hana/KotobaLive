use std::fmt::Write as FmtWrite;
use std::fs::{self, OpenOptions};
use std::io::Write as IoWrite;
use std::path::Path;

use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::config::SubtitleDisplayMode;
use crate::error::{AppError, AppResult};
use crate::storage::repository::{SessionSummary, UtteranceRecord};

/// Threshold distinguishing Unix epoch timestamps (ms since 1970, > 2001-09-09) from relative offsets.
const EPOCH_MS_THRESHOLD: i64 = 1_000_000_000_000;
const FALLBACK_DURATION_MS: u64 = 1_500;
const MIN_SUBTITLE_DURATION_MS: u64 = 500;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ExportFormat {
    Srt,
    #[serde(alias = "md")]
    Markdown,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ExportSessionResult {
    pub output_path: String,
    pub format: ExportFormat,
    pub utterance_count: usize,
    pub bytes_written: usize,
}

/// Formats utterances as a standard SubRip (`.srt`) subtitle file.
pub fn format_srt(
    utterances: &[UtteranceRecord],
    session_started_at: i64,
    include_translation: bool,
) -> String {
    let mode = if include_translation {
        SubtitleDisplayMode::Bilingual
    } else {
        SubtitleDisplayMode::OriginalOnly
    };
    format_srt_with_mode(utterances, session_started_at, mode)
}

/// Formats utterances as a standard SubRip (`.srt`) subtitle file with explicit content mode.
pub fn format_srt_with_mode(
    utterances: &[UtteranceRecord],
    session_started_at: i64,
    mode: SubtitleDisplayMode,
) -> String {
    if utterances.is_empty() {
        return String::new();
    }

    let base_ts = resolve_base_timestamp(utterances, session_started_at);
    let mut out = String::with_capacity(utterances.len() * 96);

    for (idx, utt) in utterances.iter().enumerate() {
        let start_ms = utt.timestamp_ms.saturating_sub(base_ts).max(0) as u64;
        let raw_duration = if utt.duration_ms > 0 {
            (utt.duration_ms as u64).max(MIN_SUBTITLE_DURATION_MS)
        } else {
            FALLBACK_DURATION_MS
        };
        let mut end_ms = start_ms.saturating_add(raw_duration);

        if let Some(next) = utterances.get(idx + 1) {
            let next_start_ms = next.timestamp_ms.saturating_sub(base_ts).max(0) as u64;
            if next_start_ms > start_ms.saturating_add(300) && end_ms > next_start_ms {
                end_ms = next_start_ms;
            }
        }

        let _ = writeln!(out, "{}", idx + 1);
        let _ = writeln!(
            out,
            "{} --> {}",
            format_srt_timestamp(start_ms),
            format_srt_timestamp(end_ms)
        );

        let ja_clean = sanitize_srt_text(&utt.text_ja);
        let tr_opt = utt
            .translation
            .as_deref()
            .map(sanitize_srt_text)
            .filter(|s| !s.is_empty());

        match mode {
            SubtitleDisplayMode::OriginalOnly => {
                out.push_str(&ja_clean);
                out.push('\n');
            }
            SubtitleDisplayMode::TranslatedOnly => {
                if let Some(tr) = tr_opt {
                    out.push_str(&tr);
                } else {
                    out.push_str(&ja_clean);
                }
                out.push('\n');
            }
            SubtitleDisplayMode::Bilingual => {
                out.push_str(&ja_clean);
                out.push('\n');
                if let Some(tr) = tr_opt {
                    out.push_str(&tr);
                    out.push('\n');
                }
            }
        }

        out.push('\n');
    }

    out
}

/// Formats a session and its utterances as a structured UTF-8 Markdown transcript.
pub fn format_markdown(
    session: &SessionSummary,
    utterances: &[UtteranceRecord],
    include_translation: bool,
) -> String {
    let mode = if include_translation {
        SubtitleDisplayMode::Bilingual
    } else {
        SubtitleDisplayMode::OriginalOnly
    };
    format_markdown_with_mode(session, utterances, mode)
}

/// Formats a session and its utterances as a structured UTF-8 Markdown transcript with explicit content mode.
pub fn format_markdown_with_mode(
    session: &SessionSummary,
    utterances: &[UtteranceRecord],
    mode: SubtitleDisplayMode,
) -> String {
    let base_ts = resolve_base_timestamp(utterances, session.started_at);
    let mut out = String::with_capacity(utterances.len() * 128 + 256);

    let title_single_line = flatten_single_line(&session.title);
    let _ = writeln!(out, "# {}\n", title_single_line);
    let _ = writeln!(
        out,
        "- **开始时间**: {}",
        format_utc_datetime_ms(session.started_at)
    );
    if let Some(ended) = session.ended_at {
        let _ = writeln!(out, "- **结束时间**: {}", format_utc_datetime_ms(ended));
    }
    let source_label = flatten_single_line(&session.source_label);
    if !source_label.is_empty() {
        let _ = writeln!(
            out,
            "- **音频来源**: {} (`{}`)",
            source_label,
            session.source_mode
        );
    } else {
        let _ = writeln!(out, "- **音频来源**: `{}`", session.source_mode);
    }
    let _ = writeln!(out, "- **识别引擎**: `{}`", session.asr_provider);
    let _ = writeln!(out, "- **字幕条数**: {}\n", utterances.len());
    out.push_str("---\n\n");

    for utt in utterances {
        let rel_ms = utt.timestamp_ms.saturating_sub(base_ts).max(0) as u64;
        let _ = writeln!(out, "### [{}]", format_md_timestamp(rel_ms));
        let ja_md = escape_md_body_text(utt.text_ja.trim());
        let tr_opt = utt
            .translation
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());

        match mode {
            SubtitleDisplayMode::OriginalOnly => {
                out.push_str(&ja_md);
                out.push('\n');
            }
            SubtitleDisplayMode::TranslatedOnly => {
                if let Some(tr) = tr_opt {
                    out.push_str(&escape_md_body_text(tr));
                } else {
                    out.push_str(&ja_md);
                }
                out.push('\n');
            }
            SubtitleDisplayMode::Bilingual => {
                out.push_str(&ja_md);
                out.push('\n');
                if let Some(tr) = tr_opt {
                    out.push('\n');
                    write_md_blockquote(&mut out, tr);
                }
            }
        }
        out.push('\n');
    }

    out
}

pub fn export_session_to_file(
    session: &SessionSummary,
    utterances: &[UtteranceRecord],
    format: ExportFormat,
    include_translation: bool,
    output_path: &Path,
) -> AppResult<ExportSessionResult> {
    let mode = if include_translation {
        SubtitleDisplayMode::Bilingual
    } else {
        SubtitleDisplayMode::OriginalOnly
    };
    export_session_to_file_with_mode(session, utterances, format, mode, output_path)
}

pub fn export_session_to_file_with_mode(
    session: &SessionSummary,
    utterances: &[UtteranceRecord],
    format: ExportFormat,
    mode: SubtitleDisplayMode,
    output_path: &Path,
) -> AppResult<ExportSessionResult> {
    let path_str = output_path.to_string_lossy().trim().to_string();
    if path_str.is_empty() {
        return Err(AppError::InvalidInput(
            "export output_path cannot be empty".to_string(),
        ));
    }

    let content = match format {
        ExportFormat::Srt => format_srt_with_mode(utterances, session.started_at, mode),
        ExportFormat::Markdown => format_markdown_with_mode(session, utterances, mode),
    };

    let parent_dir = match output_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            fs::create_dir_all(parent)?;
            parent
        }
        _ => Path::new("."),
    };

    write_file_atomic(parent_dir, output_path, content.as_bytes())?;

    Ok(ExportSessionResult {
        output_path: path_str,
        format,
        utterance_count: utterances.len(),
        bytes_written: content.len(),
    })
}

fn write_file_atomic(parent_dir: &Path, target_path: &Path, bytes: &[u8]) -> AppResult<()> {
    let tmp_name = format!(
        ".kotobalive-export-{}-{}.tmp",
        std::process::id(),
        Uuid::new_v4().simple()
    );
    let tmp_path = parent_dir.join(tmp_name);
    let write_res = (|| -> AppResult<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&tmp_path, target_path)?;
        Ok(())
    })();
    if write_res.is_err() {
        let _ = fs::remove_file(&tmp_path);
    }
    write_res
}

/// Normalizes line endings and strips blank/whitespace-only lines inside an SRT cue
/// so players never prematurely terminate the cue block.
fn sanitize_srt_text(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len());
    for line in normalized.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str(trimmed);
    }
    out
}

/// Collapses newlines in headings / metadata fields so Markdown headers remain single-line.
fn flatten_single_line(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;
    for ch in raw.trim().chars() {
        if matches!(ch, '\r' | '\n') {
            if !prev_space && !out.is_empty() {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = ch.is_whitespace();
        }
    }
    out.trim().to_string()
}

/// Escapes leading Markdown block-level syntax tokens on body lines (`#`, `>`, fences, thematic
/// breaks, and list markers) so raw ASR/LLM text cannot break document structure.
fn escape_md_body_text(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len() + 8);
    for (idx, line) in normalized.split('\n').enumerate() {
        if idx > 0 {
            out.push('\n');
        }
        out.push_str(&escape_md_line_prefix(line));
    }
    out
}

fn write_md_blockquote(out: &mut String, raw: &str) {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    for line in normalized.split('\n') {
        if line.trim().is_empty() {
            out.push_str(">\n");
        } else {
            let escaped = escape_md_line_prefix(line);
            let _ = writeln!(out, "> {escaped}");
        }
    }
}

fn escape_md_line_prefix(line: &str) -> String {
    let leading_spaces = line.bytes().take_while(|&b| b == b' ').count();
    let rest = &line[leading_spaces..];
    if rest.is_empty() || leading_spaces > 3 {
        return line.to_string();
    }

    let needs_escape = rest.starts_with('#')
        || rest.starts_with('>')
        || rest.starts_with("```")
        || rest.starts_with("~~~")
        || is_md_thematic_break(rest)
        || is_md_list_marker(rest);

    if needs_escape {
        let mut escaped = String::with_capacity(line.len() + 1);
        escaped.push_str(&line[..leading_spaces]);
        if let Some(ordered_dot_pos) = ordered_list_delimiter_pos(rest) {
            escaped.push_str(&rest[..ordered_dot_pos]);
            escaped.push('\\');
            escaped.push_str(&rest[ordered_dot_pos..]);
        } else {
            escaped.push('\\');
            escaped.push_str(rest);
        }
        escaped
    } else {
        line.to_string()
    }
}

fn is_md_thematic_break(s: &str) -> bool {
    let trimmed = s.trim_end();
    let Some(first) = trimmed.chars().next() else {
        return false;
    };
    if !matches!(first, '-' | '*' | '_') {
        return false;
    }
    let mut count = 0usize;
    for ch in trimmed.chars() {
        if ch == first {
            count += 1;
        } else if ch != ' ' && ch != '\t' {
            return false;
        }
    }
    count >= 3
}

fn is_md_list_marker(s: &str) -> bool {
    let bytes = s.as_bytes();
    if bytes.len() >= 2
        && matches!(bytes[0], b'-' | b'*' | b'+')
        && matches!(bytes[1], b' ' | b'\t')
    {
        return true;
    }
    ordered_list_delimiter_pos(s).is_some()
}

fn ordered_list_delimiter_pos(s: &str) -> Option<usize> {
    let digits = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if digits == 0 || digits > 9 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes.len() > digits + 1
        && matches!(bytes[digits], b'.' | b')')
        && matches!(bytes[digits + 1], b' ' | b'\t')
    {
        Some(digits)
    } else {
        None
    }
}

fn resolve_base_timestamp(utterances: &[UtteranceRecord], session_started_at: i64) -> i64 {
    let Some(first) = utterances.first() else {
        return 0;
    };
    if first.timestamp_ms >= EPOCH_MS_THRESHOLD {
        if session_started_at >= EPOCH_MS_THRESHOLD {
            session_started_at.min(first.timestamp_ms)
        } else {
            first.timestamp_ms
        }
    } else {
        0
    }
}

pub fn format_srt_timestamp(ms: u64) -> String {
    let millis = ms % 1000;
    let total_secs = ms / 1000;
    let secs = total_secs % 60;
    let total_mins = total_secs / 60;
    let mins = total_mins % 60;
    let hours = total_mins / 60;
    format!("{hours:02}:{mins:02}:{secs:02},{millis:03}")
}

fn format_md_timestamp(ms: u64) -> String {
    let total_secs = ms / 1000;
    let secs = total_secs % 60;
    let total_mins = total_secs / 60;
    let mins = total_mins % 60;
    let hours = total_mins / 60;
    if hours > 0 {
        format!("{hours:02}:{mins:02}:{secs:02}")
    } else {
        format!("{mins:02}:{secs:02}")
    }
}

/// Converts a Unix timestamp in milliseconds to `YYYY-MM-DD HH:MM:SS UTC` without external date crates.
fn format_utc_datetime_ms(unix_ms: i64) -> String {
    let secs_total = unix_ms.div_euclid(1000);
    let days = secs_total.div_euclid(86_400);
    let secs_of_day = secs_total.rem_euclid(86_400);
    let hour = secs_of_day / 3600;
    let min = (secs_of_day % 3600) / 60;
    let sec = secs_of_day % 60;

    // Howard Hinnant's civil-from-days algorithm
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if month <= 2 { 1 } else { 0 };

    format!("{year:04}-{month:02}-{day:02} {hour:02}:{min:02}:{sec:02} UTC")
}
