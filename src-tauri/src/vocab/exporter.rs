use std::fs;
use std::path::Path;

use crate::error::{AppError, AppResult};
use crate::vocab::models::{ExportTsvResult, VocabItem};

const TSV_HEADER: &str = "lemma\tsurface\treading\tpos\tmeaning_summary\tai_note\texample_sentence_ja\texample_translation\ttags\tstate\tdue_at";

/// Formats vocabulary items into UTF-8 TSV text suitable for Anki or Excel import.
/// Tabs and line breaks inside any field are normalized into single spaces to prevent column drift.
pub fn format_vocab_tsv(items: &[VocabItem]) -> String {
    let mut out = String::with_capacity(TSV_HEADER.len() + items.len() * 128);
    out.push_str(TSV_HEADER);
    out.push('\n');

    for item in items {
        let tags_joined = item.tags.join(" ");
        let due_str = item.due_at.to_string();
        let cells = [
            sanitize_tsv_cell(&item.lemma),
            sanitize_tsv_cell(&item.surface),
            sanitize_tsv_cell(&item.reading),
            sanitize_tsv_cell(&item.pos),
            sanitize_tsv_cell(&item.meaning_summary),
            sanitize_tsv_cell(item.ai_note.as_deref().unwrap_or("")),
            sanitize_tsv_cell(&item.example_sentence_ja),
            sanitize_tsv_cell(item.example_translation.as_deref().unwrap_or("")),
            sanitize_tsv_cell(&tags_joined),
            item.state.as_str().to_string(),
            due_str,
        ];
        out.push_str(&cells.join("\t"));
        out.push('\n');
    }

    out
}

/// Writes vocabulary items to a UTF-8 TSV file at `output_path`.
pub fn export_vocab_to_tsv(items: &[VocabItem], output_path: &Path) -> AppResult<ExportTsvResult> {
    if output_path.as_os_str().is_empty() {
        return Err(AppError::InvalidInput(
            "output_path must not be empty".to_string(),
        ));
    }
    if let Some(parent) = output_path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }

    let content = format_vocab_tsv(items);
    let bytes = content.as_bytes();
    fs::write(output_path, bytes)?;

    Ok(ExportTsvResult {
        output_path: output_path.to_string_lossy().to_string(),
        exported_count: items.len(),
        bytes_written: bytes.len(),
    })
}

/// Replaces tabs and CR/LF sequences with single spaces so each TSV record occupies strictly one line.
pub fn sanitize_tsv_cell(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut prev_space = false;

    for ch in raw.chars() {
        match ch {
            '\t' | '\r' | '\n' => {
                if !prev_space && !out.is_empty() {
                    out.push(' ');
                    prev_space = true;
                }
            }
            _ => {
                out.push(ch);
                prev_space = false;
            }
        }
    }

    out.trim().to_string()
}
