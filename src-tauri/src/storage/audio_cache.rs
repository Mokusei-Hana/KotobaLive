use std::collections::HashSet;
use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use rusqlite::params;
use serde::{Deserialize, Serialize};
use tracing::{debug, warn};
use uuid::Uuid;

use crate::config::StorageSettings;
use crate::db::Database;
use crate::error::{AppError, AppResult};
use crate::paths::AppPaths;
use crate::storage::adpcm::{encode_ima_adpcm_wav, CLIP_FILE_EXT, CLIP_SAMPLE_RATE};

pub const AUDIO_CACHE_PREFIX: &str = "audio_cache";
pub const VOCAB_AUDIO_PREFIX: &str = "vocab_audio";
const LRU_BATCH_SIZE: i64 = 64;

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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PromotedVocabClip {
    pub relative_path: String,
    pub newly_created: bool,
}

/// Staged audio clip written to a unique temporary file inside `audio_cache/<session_id>/`.
/// Call `commit()` only after the SQLite row succeeds, or `abort()` on failure to avoid orphan files.
#[derive(Debug)]
pub struct PreparedAudioClip {
    temp_path: PathBuf,
    final_path: PathBuf,
    session_dir: PathBuf,
    audio_cache_root: PathBuf,
    pub relative_path: String,
    pub size_bytes: u64,
}

impl PreparedAudioClip {
    pub fn commit(self) -> AppResult<SavedAudioClip> {
        if let Err(err) = fs::rename(&self.temp_path, &self.final_path) {
            let _ = fs::remove_file(&self.temp_path);
            remove_dir_if_empty(&self.session_dir, &self.audio_cache_root);
            return Err(err.into());
        }
        Ok(SavedAudioClip {
            relative_path: self.relative_path,
            size_bytes: self.size_bytes,
        })
    }

    pub fn abort(self) {
        let _ = fs::remove_file(&self.temp_path);
        remove_dir_if_empty(&self.session_dir, &self.audio_cache_root);
    }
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

/// Encodes a 16kHz mono `f32` PCM slice into compact IMA ADPCM WAV and writes it to a unique
/// temporary file inside `<app_data_dir>/audio_cache/<session_id>/`.
/// Commit the returned `PreparedAudioClip` only after SQLite insertion succeeds.
pub fn prepare_session_audio_clip(
    paths: &AppPaths,
    settings: &StorageSettings,
    session_id: &str,
    utterance_id: &str,
    pcm_16k: &[f32],
) -> AppResult<Option<PreparedAudioClip>> {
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
    let final_path = session_dir.join(&file_name);
    let temp_name = format!(".{utterance_id}.{}.tmp", Uuid::new_v4().simple());
    let temp_path = session_dir.join(temp_name);
    if let Err(err) = fs::write(&temp_path, &encoded) {
        let _ = fs::remove_file(&temp_path);
        remove_dir_if_empty(&session_dir, &paths.audio_cache_dir);
        return Err(err.into());
    }

    let relative_path = format!("{AUDIO_CACHE_PREFIX}/{session_id}/{file_name}");
    Ok(Some(PreparedAudioClip {
        temp_path,
        final_path,
        session_dir,
        audio_cache_root: paths.audio_cache_dir.clone(),
        relative_path,
        size_bytes,
    }))
}

/// Encodes a 16kHz mono `f32` PCM slice into compact IMA ADPCM WAV and publishes it atomically to
/// `<app_data_dir>/audio_cache/<session_id>/<utterance_id>.wav`.
/// Returns `Ok(None)` when caching is disabled, quota is 0, or the PCM slice is empty.
pub fn write_session_audio_clip(
    paths: &AppPaths,
    settings: &StorageSettings,
    session_id: &str,
    utterance_id: &str,
    pcm_16k: &[f32],
) -> AppResult<Option<SavedAudioClip>> {
    match prepare_session_audio_clip(paths, settings, session_id, utterance_id, pcm_16k)? {
        Some(prepared) => Ok(Some(prepared.commit()?)),
        None => Ok(None),
    }
}

/// Clears the DB audio reference for a single utterance (used to roll back if clip publish fails).
pub fn clear_utterance_audio_clip_ref(db: &Database, utterance_id: &str) -> AppResult<()> {
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE utterances SET audio_clip_path = NULL, audio_clip_bytes = 0 WHERE id = ?1",
            params![utterance_id],
        )?;
        Ok(())
    })
}

/// Queries total cached audio bytes currently tracked in SQLite.
pub fn query_audio_cache_used_bytes(db: &Database) -> AppResult<u64> {
    db.with_conn(|conn| {
        let total: i64 = conn.query_row(
            "SELECT COALESCE(SUM(audio_clip_bytes), 0) FROM utterances WHERE audio_clip_path IS NOT NULL",
            [],
            |row| row.get(0),
        )?;
        Ok(total.max(0) as u64)
    })
}

/// Enforces `StorageSettings.audio_cache_max_mb` via paginated LRU eviction (oldest utterances first).
/// Evicted rows keep their text/tokens/translation intact with `audio_clip_path = NULL, audio_clip_bytes = 0`.
/// Never clears DB references for files that failed to delete, and never touches `vocab_audio/`.
pub fn enforce_audio_cache_quota(
    db: &Database,
    paths: &AppPaths,
    max_bytes: u64,
) -> AppResult<u64> {
    let (evicted, _remaining) = enforce_audio_cache_quota_tracked(db, paths, max_bytes, None)?;
    Ok(evicted)
}

/// Like `enforce_audio_cache_quota`, but optionally accepts a caller-tracked `known_total_bytes`
/// for O(1) steady-state fast-path checks and returns `(evicted_count, remaining_bytes)`.
pub fn enforce_audio_cache_quota_tracked(
    db: &Database,
    paths: &AppPaths,
    max_bytes: u64,
    known_total_bytes: Option<u64>,
) -> AppResult<(u64, u64)> {
    let mut total_bytes = match known_total_bytes {
        Some(total) if total <= max_bytes => return Ok((0, total)),
        Some(total) => total,
        None => query_audio_cache_used_bytes(db)?,
    };

    if total_bytes <= max_bytes {
        return Ok((0, total_bytes));
    }

    let audio_cache_prefix = format!("{AUDIO_CACHE_PREFIX}/");
    let mut evicted_count = 0u64;
    let mut touched_dirs: HashSet<PathBuf> = HashSet::new();
    let mut cursor: Option<(i64, i64, i64)> = None;

    while total_bytes > max_bytes {
        let batch: Vec<(String, String, u64, i64, i64, i64)> = db.with_conn(|conn| {
            let map_row = |row: &rusqlite::Row<'_>| {
                let id: String = row.get(0)?;
                let rel_path: String = row.get(1)?;
                let bytes: i64 = row.get(2)?;
                let created_at: i64 = row.get(3)?;
                let timestamp_ms: i64 = row.get(4)?;
                let rowid: i64 = row.get(5)?;
                Ok((id, rel_path, bytes.max(0) as u64, created_at, timestamp_ms, rowid))
            };
            if let Some((c_created, c_ts, c_rowid)) = cursor {
                let mut stmt = conn.prepare(
                    "SELECT id, audio_clip_path, audio_clip_bytes, created_at, timestamp_ms, rowid
                     FROM utterances
                     WHERE audio_clip_path IS NOT NULL
                       AND (created_at > ?1
                            OR (created_at = ?1 AND (timestamp_ms > ?2
                                                     OR (timestamp_ms = ?2 AND rowid > ?3))))
                     ORDER BY created_at ASC, timestamp_ms ASC, rowid ASC
                     LIMIT ?4",
                )?;
                let rows = stmt
                    .query_map(params![c_created, c_ts, c_rowid, LRU_BATCH_SIZE], map_row)?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            } else {
                let mut stmt = conn.prepare(
                    "SELECT id, audio_clip_path, audio_clip_bytes, created_at, timestamp_ms, rowid
                     FROM utterances
                     WHERE audio_clip_path IS NOT NULL
                     ORDER BY created_at ASC, timestamp_ms ASC, rowid ASC
                     LIMIT ?1",
                )?;
                let rows = stmt
                    .query_map(params![LRU_BATCH_SIZE], map_row)?
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(rows)
            }
        })?;

        if batch.is_empty() {
            break;
        }
        let batch_len = batch.len() as i64;
        if let Some(last) = batch.last() {
            cursor = Some((last.3, last.4, last.5));
        }

        let mut to_clear_ids = Vec::new();
        for (utterance_id, rel_path, clip_bytes, _, _, _) in batch {
            if total_bytes <= max_bytes {
                break;
            }
            // Only ever delete files inside audio_cache/, never vocab_audio/
            if !rel_path.starts_with(&audio_cache_prefix) {
                warn!(
                    utterance_id = %utterance_id,
                    rel_path = %rel_path,
                    "Skipping non-audio_cache path during LRU quota eviction"
                );
                continue;
            }
            let full_path = match resolve_managed_audio_path(paths, &rel_path) {
                Ok(path) => path,
                Err(err) => {
                    warn!(
                        utterance_id = %utterance_id,
                        rel_path = %rel_path,
                        error = %err,
                        "Failed to resolve managed audio clip path during LRU eviction; keeping DB record"
                    );
                    continue;
                }
            };

            let removed_or_missing = match fs::remove_file(&full_path) {
                Ok(()) => true,
                Err(err) if err.kind() == ErrorKind::NotFound => true,
                Err(err) => {
                    warn!(
                        path = %full_path.display(),
                        error = %err,
                        "Failed to delete evicted audio clip; keeping DB record for retry"
                    );
                    false
                }
            };

            if removed_or_missing {
                if let Some(parent) = full_path.parent() {
                    touched_dirs.insert(parent.to_path_buf());
                }
                total_bytes = total_bytes.saturating_sub(clip_bytes);
                to_clear_ids.push(utterance_id);
                evicted_count += 1;
            }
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

        if batch_len < LRU_BATCH_SIZE {
            break;
        }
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

    Ok((evicted_count, total_bytes))
}

/// Promotes an utterance's temporary audio clip into the permanent `<app_data_dir>/vocab_audio/` directory
/// using atomic temp-file copy + rename so interrupted copies never leave corrupted permanent files.
/// Isolated from LRU eviction, session deletion, and `clear_audio_cache`.
pub fn promote_clip_to_vocab(
    db: &Database,
    paths: &AppPaths,
    utterance_id: &str,
) -> AppResult<Option<String>> {
    Ok(
        promote_clip_to_vocab_detailed(db, paths, utterance_id)?
            .map(|clip| clip.relative_path),
    )
}

/// Like `promote_clip_to_vocab`, additionally reporting whether the file in `vocab_audio/`
/// was newly created by this call so callers can roll it back if a subsequent DB write fails.
pub fn promote_clip_to_vocab_detailed(
    db: &Database,
    paths: &AppPaths,
    utterance_id: &str,
) -> AppResult<Option<PromotedVocabClip>> {
    validate_id_segment(utterance_id, "utterance_id")?;

    let target_rel = format!("{VOCAB_AUDIO_PREFIX}/{utterance_id}.{CLIP_FILE_EXT}");
    let target_full = resolve_managed_audio_path(paths, &target_rel)?;
    if target_full.exists() {
        return Ok(Some(PromotedVocabClip {
            relative_path: target_rel,
            newly_created: false,
        }));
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
    let temp_name = format!(".{utterance_id}.{}.tmp", Uuid::new_v4().simple());
    let temp_full = paths.vocab_audio_dir.join(temp_name);
    if let Err(err) = fs::copy(&src_full, &temp_full) {
        let _ = fs::remove_file(&temp_full);
        if err.kind() == ErrorKind::NotFound {
            return Ok(None);
        }
        return Err(err.into());
    }
    if let Err(err) = fs::rename(&temp_full, &target_full) {
        let _ = fs::remove_file(&temp_full);
        if target_full.exists() {
            return Ok(Some(PromotedVocabClip {
                relative_path: target_rel,
                newly_created: false,
            }));
        }
        return Err(err.into());
    }

    Ok(Some(PromotedVocabClip {
        relative_path: target_rel,
        newly_created: true,
    }))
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
/// ONLY for entries whose backing files were successfully removed (or already absent), while preserving
/// all utterance texts and `vocab_audio/` files. Reports partial failures instead of silently dropping
/// DB references for locked/undeletable files.
pub fn clear_all_audio_cache(db: &Database, paths: &AppPaths) -> AppResult<u64> {
    let tracked: Vec<(String, String)> = db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, audio_clip_path FROM utterances WHERE audio_clip_path IS NOT NULL",
        )?;
        let rows = stmt
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })?;

    let audio_cache_prefix = format!("{AUDIO_CACHE_PREFIX}/");
    let mut cleared_ids = Vec::with_capacity(tracked.len());
    let mut failed_paths: HashSet<PathBuf> = HashSet::new();
    let mut failed_count = 0u64;
    let mut first_error: Option<String> = None;

    for (utterance_id, rel_path) in tracked {
        if !rel_path.starts_with(&audio_cache_prefix) {
            warn!(
                utterance_id = %utterance_id,
                rel_path = %rel_path,
                "Skipping non-audio_cache reference during cache clear"
            );
            continue;
        }
        match resolve_managed_audio_path(paths, &rel_path) {
            Ok(full_path) => match fs::remove_file(&full_path) {
                Ok(()) => cleared_ids.push(utterance_id),
                Err(err) if err.kind() == ErrorKind::NotFound => cleared_ids.push(utterance_id),
                Err(err) => {
                    warn!(
                        path = %full_path.display(),
                        error = %err,
                        "Failed to remove tracked audio cache clip; retaining DB reference"
                    );
                    failed_count += 1;
                    if first_error.is_none() {
                        first_error = Some(format!("{}: {err}", full_path.display()));
                    }
                    failed_paths.insert(full_path);
                }
            },
            Err(err) => {
                warn!(
                    utterance_id = %utterance_id,
                    rel_path = %rel_path,
                    error = %err,
                    "Failed to resolve tracked audio cache path; retaining DB reference"
                );
                failed_count += 1;
                if first_error.is_none() {
                    first_error = Some(err.to_string());
                }
            }
        }
    }

    if !cleared_ids.is_empty() {
        db.with_conn(|conn| {
            let tx = conn.transaction()?;
            {
                let mut stmt = tx.prepare(
                    "UPDATE utterances SET audio_clip_path = NULL, audio_clip_bytes = 0 WHERE id = ?1",
                )?;
                for id in &cleared_ids {
                    stmt.execute(params![id])?;
                }
            }
            tx.commit()?;
            Ok(())
        })?;
    }

    // Remove remaining untracked/orphan files and now-empty session directories inside `audio_cache/`.
    if paths.audio_cache_dir.exists() {
        clean_audio_cache_tree(
            &paths.audio_cache_dir,
            &paths.audio_cache_dir,
            &failed_paths,
            &mut failed_count,
            &mut first_error,
        );
    }

    if failed_count > 0 {
        return Err(AppError::Internal(format!(
            "cleared {} audio clip(s), but {} file(s) could not be removed ({})",
            cleared_ids.len(),
            failed_count,
            first_error.unwrap_or_else(|| "I/O error".to_string())
        )));
    }

    Ok(cleared_ids.len() as u64)
}

fn clean_audio_cache_tree(
    dir: &Path,
    root: &Path,
    skip_failed_files: &HashSet<PathBuf>,
    failed_count: &mut u64,
    first_error: &mut Option<String>,
) {
    let entries = match fs::read_dir(dir) {
        Ok(it) => it,
        Err(err) => {
            warn!(path = %dir.display(), error = %err, "Failed to read audio_cache directory");
            *failed_count += 1;
            if first_error.is_none() {
                *first_error = Some(format!("{}: {err}", dir.display()));
            }
            return;
        }
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            clean_audio_cache_tree(&path, root, skip_failed_files, failed_count, first_error);
            remove_dir_if_empty(&path, root);
        } else if !skip_failed_files.contains(&path) {
            if let Err(err) = fs::remove_file(&path) {
                if err.kind() != ErrorKind::NotFound {
                    warn!(path = %path.display(), error = %err, "Failed to remove orphan audio cache file");
                    *failed_count += 1;
                    if first_error.is_none() {
                        *first_error = Some(format!("{}: {err}", path.display()));
                    }
                }
            }
        }
    }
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
