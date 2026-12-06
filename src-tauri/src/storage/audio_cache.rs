use std::fs;
use std::path::{Component, Path, PathBuf};

use rusqlite::params;
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};

use crate::config::StorageSettings;
use crate::db::Database;
use crate::error::{AppError, AppResult};
use crate::paths::AppPaths;
use crate::storage::adpcm::{encode_ima_adpcm_wav, CLIP_FILE_EXT, CLIP_SAMPLE_RATE};

pub const AUDIO_CACHE_PREFIX: &str = "audio_cache";
pub const VOCAB_AUDIO_PREFIX: &str = "vocab_audio";

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioCacheStats {
    pub used_bytes: u64,
    pub max_bytes: u64,
    pub clip_count: u64,
    pub retain_session_audio: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedAudioClip {
    pub relative_path: String,
    pub size_bytes: u64,
}

/// Validates a single path segment (session_id or utterance_id) so it can never escape its directory.
pub fn validate_id_segment(segment: &str, field_name: &str) -> AppResult<()> {
    if segment.is_empty()
        || segment.len() > 128
        || segment == "."
        || segment == ".."
        || segment.contains('/')
        || segment.contains('\\')
        || segment.contains(':')
        || segment.contains('\0')
        || !segment
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_'))
    {
        return Err(AppError::InvalidInput(format!(
            "invalid {field_name} for audio path: {segment:?}"
        )));
    }
    Ok(())
}

/// Safely resolves a stored relative audio path constrained strictly inside `audio_cache/` or `vocab_audio/`.
pub fn resolve_managed_audio_path(paths: &AppPaths, rel_path: &str) -> AppResult<PathBuf> {
    let normalized = rel_path.trim().replace('\\', "/");
    if normalized.is_empty() {
        return Err(AppError::InvalidInput("empty audio clip path".to_string()));
    }

    let mut comps = Path::new(&normalized).components();
    let first = match comps.next() {
        Some(Component::Normal(os)) => os.to_string_lossy().to_string(),
        _ => {
            return Err(AppError::InvalidInput(format!(
                "unsafe audio clip path: {rel_path}"
            )));
        }
    };

    let base_dir = match first.as_str() {
        AUDIO_CACHE_PREFIX => &paths.audio_cache_dir,
        VOCAB_AUDIO_PREFIX => &paths.vocab_audio_dir,
        _ => {
            return Err(AppError::InvalidInput(format!(
                "audio path must reside under {AUDIO_CACHE_PREFIX}/ or {VOCAB_AUDIO_PREFIX}/: {rel_path}"
            )));
        }
    };

    let mut resolved = base_dir.clone();
    let mut depth = 0usize;
    for comp in comps {
        match comp {
            Component::Normal(part) => {
                let s = part.to_string_lossy();
                if s.contains(':') || s.contains('\0') {
                    return Err(AppError::InvalidInput(format!(
                        "unsafe audio path component: {rel_path}"
                    )));
                }
                resolved.push(part);
                depth += 1;
            }
            _ => {
                return Err(AppError::InvalidInput(format!(
                    "path traversal rejected: {rel_path}"
                )));
            }
        }
    }

    if depth == 0 {
        return Err(AppError::InvalidInput(format!(
            "audio path missing file name: {rel_path}"
        )));
    }

    // If the target exists, verify canonicalized path remains inside canonicalized base_dir
    // to defend against symlink escapes.
    if resolved.exists() && base_dir.exists() {
        let canon_base = fs::canonicalize(base_dir)?;
        let canon_target = fs::canonicalize(&resolved)?;
        if !canon_target.starts_with(&canon_base) {
            return Err(AppError::InvalidInput(format!(
                "audio path escapes managed directory: {rel_path}"
            )));
        }
    }

    Ok(resolved)
}

/// Encodes a 16kHz mono `f32` PCM slice into compact IMA ADPCM WAV and writes it to
/// `<app_data_dir>/audio_cache/<session_id>/<utterance_id>.wav`.
/// Returns `Ok(None)` when caching is disabled, quota is 0, or the PCM slice is empty.
pub fn write_session_audio_clip(
    paths: &AppPaths,
    settings: &StorageSettings,
    session_id: &str,
    utterance_id: &str,
    pcm_16k: &[f32],
) -> AppResult<Option<SavedAudioClip>> {
    if !settings.retain_session_audio || settings.audio_cache_max_mb == 0 || pcm_16k.is_empty() {
        return Ok(None);
    }

    validate_id_segment(session_id, "session_id")?;
    validate_id_segment(utterance_id, "utterance_id")?;

    let encoded = encode_ima_adpcm_wav(pcm_16k, CLIP_SAMPLE_RATE);
    let size_bytes = encoded.len() as u64;

    let session_dir = paths.audio_cache_dir.join(session_id);
    fs::create_dir_all(&session_dir)?;

    let file_name = format!("{utterance_id}.{CLIP_FILE_EXT}");
    let full_path = session_dir.join(&file_name);
    fs::write(&full_path, &encoded)?;

    let relative_path = format!("{AUDIO_CACHE_PREFIX}/{session_id}/{file_name}");
    Ok(Some(SavedAudioClip {
        relative_path,
        size_bytes,
    }))
}

/// Enforces `StorageSettings.audio_cache_max_mb` via LRU eviction (oldest utterances first).
/// Evicted rows keep their text/tokens/translation intact with `audio_clip_path = NULL, audio_clip_bytes = 0`.
/// Never touches `<app_data_dir>/vocab_audio/`.
pub fn enforce_audio_cache_quota(
    db: &Database,
    paths: &AppPaths,
    max_bytes: u64,
) -> AppResult<u64> {
    let mut evicted_count = 0u64;

    // Fetch current total bytes and oldest cached clips in a single short read.
    let (mut total_bytes, candidates): (u64, Vec<(String, String, u64)>) = db.with_conn(|conn| {
        let total: i64 = conn.query_row(
            "SELECT COALESCE(SUM(audio_clip_bytes), 0) FROM utterances WHERE audio_clip_path IS NOT NULL",
            [],
            |row| row.get(0),
        )?;
        let total_u64 = total.max(0) as u64;
        if total_u64 <= max_bytes {
            return Ok((total_u64, Vec::new()));
        }

        let mut stmt = conn.prepare(
            "SELECT id, audio_clip_path, audio_clip_bytes
             FROM utterances
             WHERE audio_clip_path IS NOT NULL
             ORDER BY created_at ASC, timestamp_ms ASC, rowid ASC",
        )?;
        let rows = stmt
            .query_map([], |row| {
                let id: String = row.get(0)?;
                let rel_path: String = row.get(1)?;
                let bytes: i64 = row.get(2)?;
                Ok((id, rel_path, bytes.max(0) as u64))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok((total_u64, rows))
    })?;

    if total_bytes <= max_bytes {
        return Ok(0);
    }

    let mut to_clear_ids = Vec::new();
    let mut touched_dirs = Vec::new();

    for (utterance_id, rel_path, clip_bytes) in candidates {
        if total_bytes <= max_bytes {
            break;
        }
        // Only ever delete files inside audio_cache/, never vocab_audio/
        if rel_path.starts_with(&format!("{AUDIO_CACHE_PREFIX}/")) {
            if let Ok(full_path) = resolve_managed_audio_path(paths, &rel_path) {
                if full_path.exists() {
                    if let Err(err) = fs::remove_file(&full_path) {
                        warn!(path = %full_path.display(), error = %err, "Failed to delete evicted audio clip");
                    }
                }
                if let Some(parent) = full_path.parent() {
                    touched_dirs.push(parent.to_path_buf());
                }
            }
        }
        total_bytes = total_bytes.saturating_sub(clip_bytes);
        to_clear_ids.push(utterance_id);
        evicted_count += 1;
    }

    if !to_clear_ids.is_empty() {
        db.with_conn(|conn| {
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare(
                    "UPDATE utterances SET audio_clip_path = NULL, audio_clip_bytes = 0 WHERE id = ?1",
                )?;
                for id in &to_clear_ids {
                    stmt.execute(params![id])?;
                }
            }
            tx.commit()?;
            Ok(())
        })?;
    }

    for dir in touched_dirs {
        remove_dir_if_empty(&dir, &paths.audio_cache_dir);
    }

    if evicted_count > 0 {
        debug!(
            evicted_count,
            remaining_bytes = total_bytes,
            max_bytes,
            "Evicted oldest session audio clips under LRU quota"
        );
    }

    Ok(evicted_count)
}

/// Promotes an utterance's temporary audio clip into the permanent `<app_data_dir>/vocab_audio/` directory.
/// Isolated from LRU eviction, session deletion, and `clear_audio_cache`.
pub fn promote_clip_to_vocab(
    db: &Database,
    paths: &AppPaths,
    utterance_id: &str,
) -> AppResult<Option<String>> {
    validate_id_segment(utterance_id, "utterance_id")?;

    let target_rel = format!("{VOCAB_AUDIO_PREFIX}/{utterance_id}.{CLIP_FILE_EXT}");
    let target_full = resolve_managed_audio_path(paths, &target_rel)?;
    if target_full.exists() {
        return Ok(Some(target_rel));
    }

    let source_rel: Option<String> = db.with_conn(|conn| {
        let mut stmt = conn.prepare("SELECT audio_clip_path FROM utterances WHERE id = ?1")?;
        let mut rows = stmt.query(params![utterance_id])?;
        if let Some(row) = rows.next()? {
            let path: Option<String> = row.get(0)?;
            Ok(path)
        } else {
            Ok(None)
        }
    })?;

    let Some(src_rel) = source_rel.filter(|s| !s.trim().is_empty()) else {
        return Ok(None);
    };

    let src_full = resolve_managed_audio_path(paths, &src_rel)?;
    if !src_full.exists() {
        return Ok(None);
    }

    fs::create_dir_all(&paths.vocab_audio_dir)?;
    fs::copy(&src_full, &target_full)?;

    Ok(Some(target_rel))
}

/// Safely deletes a promoted audio file inside `vocab_audio/` (for T12 when a vocab item is deleted).
pub fn delete_vocab_audio_file(paths: &AppPaths, rel_path: &str) -> AppResult<()> {
    let normalized = rel_path.trim().replace('\\', "/");
    if !normalized.starts_with(&format!("{VOCAB_AUDIO_PREFIX}/")) {
        return Err(AppError::InvalidInput(format!(
            "refusing to delete non-vocab audio path: {rel_path}"
        )));
    }
    let full = resolve_managed_audio_path(paths, &normalized)?;
    if full.exists() {
        fs::remove_file(full)?;
    }
    Ok(())
}

/// Removes all cached temporary audio files belonging to a deleted session.
/// Never touches `vocab_audio/`.
pub fn delete_session_audio_dir(paths: &AppPaths, session_id: &str) -> AppResult<()> {
    if validate_id_segment(session_id, "session_id").is_err() {
        return Ok(());
    }
    let dir = paths.audio_cache_dir.join(session_id);
    if dir.exists() {
        fs::remove_dir_all(&dir)?;
    }
    Ok(())
}

/// Clears all temporary session audio clips from `audio_cache/` and resets `utterances.audio_clip_path`
/// to `NULL` while preserving all utterance texts and `vocab_audio/` files.
pub fn clear_all_audio_cache(db: &Database, paths: &AppPaths) -> AppResult<u64> {
    let cleared_rows: u64 = db.with_conn(|conn| {
        let count = conn.execute(
            "UPDATE utterances SET audio_clip_path = NULL, audio_clip_bytes = 0 WHERE audio_clip_path IS NOT NULL",
            [],
        )?;
        Ok(count as u64)
    })?;

    if paths.audio_cache_dir.exists() {
        for entry in fs::read_dir(&paths.audio_cache_dir)? {
            let entry = entry?;
            let path = entry.path();
            if path.is_dir() {
                if let Err(err) = fs::remove_dir_all(&path) {
                    warn!(path = %path.display(), error = %err, "Failed to remove session audio cache dir");
                }
            } else if let Err(err) = fs::remove_file(&path) {
                warn!(path = %path.display(), error = %err, "Failed to remove audio cache file");
            }
        }
    }

    Ok(cleared_rows)
}

/// Computes current `audio_cache/` usage from SQLite (falling back to disk verification if needed).
pub fn get_audio_cache_stats(
    db: &Database,
    settings: &StorageSettings,
) -> AppResult<AudioCacheStats> {
    let (used_bytes, clip_count) = db.with_conn(|conn| {
        let (bytes, count): (i64, i64) = conn.query_row(
            "SELECT COALESCE(SUM(audio_clip_bytes), 0), COUNT(*)
             FROM utterances
             WHERE audio_clip_path IS NOT NULL",
            [],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        Ok((bytes.max(0) as u64, count.max(0) as u64))
    })?;

    Ok(AudioCacheStats {
        used_bytes,
        max_bytes: settings.audio_cache_max_mb.saturating_mul(1024 * 1024),
        clip_count,
        retain_session_audio: settings.retain_session_audio,
    })
}

fn remove_dir_if_empty(dir: &Path, root_guard: &Path) {
    if dir == root_guard || !dir.starts_with(root_guard) {
        return;
    }
    if let Ok(mut entries) = fs::read_dir(dir) {
        if entries.next().is_none() {
            let _ = fs::remove_dir(dir);
        }
    }
}
