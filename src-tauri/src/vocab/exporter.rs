use std::fs::{self, OpenOptions};
use std::io::Write as IoWrite;
use std::path::Path;

use uuid::Uuid;

use crate::error::{AppError, AppResult};
use crate::vocab::models::{ExportTsvResult, VocabItem};

const TSV_HEADERS: [&str; 11] = [
    "lemma",
    "surface",
    "reading",
    "pos",
    "meaning_summary",
    "ai_note",
    "example_sentence_ja",
    "example_translation",
    "tags",
    "state",
    "due_at",
];

/// Formats vocabulary items into RFC-compliant UTF-8 TSV text suitable for Anki or Excel import.
/// Tabs and line breaks inside any field are normalized into single spaces, and `csv::Writer`
/// automatically quotes/escapes fields containing double quotes so importers never shift columns.
pub fn format_vocab_tsv(items: &[VocabItem]) -> String {
    let mut writer = csv::WriterBuilder::new()
        .delimiter(b'\t')
        .terminator(csv::Terminator::Any(b'\n'))
        .quote_style(csv::QuoteStyle::Necessary)
        .from_writer(Vec::with_capacity(128 + items.len() * 128));

    let _ = writer.write_record(TSV_HEADERS);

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
        let _ = writer.write_record(&cells);
    }

    let bytes = writer.into_inner().unwrap_or_default();
    String::from_utf8(bytes).unwrap_or_default()
}

/// Atomically writes vocabulary items to a UTF-8 TSV file at `output_path` via temp file + rename.
pub fn export_vocab_to_tsv(items: &[VocabItem], output_path: &Path) -> AppResult<ExportTsvResult> {
    if output_path.as_os_str().is_empty() {
        return Err(AppError::InvalidInput(
            "output_path must not be empty".to_string(),
        ));
    }
    let parent_dir = match output_path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => {
            fs::create_dir_all(parent)?;
            parent
        }
        _ => Path::new("."),
    };

    let content = format_vocab_tsv(items);
    let bytes = content.as_bytes();
    write_file_atomic(parent_dir, output_path, bytes)?;

    Ok(ExportTsvResult {
        output_path: output_path.to_string_lossy().to_string(),
        exported_count: items.len(),
        bytes_written: bytes.len(),
    })
}

fn write_file_atomic(parent_dir: &Path, target_path: &Path, bytes: &[u8]) -> AppResult<()> {
    let tmp_name = format!(
        ".kotobalive-vocab-{}-{}.tmp",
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
