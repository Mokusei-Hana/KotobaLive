use rusqlite::{params, types::Value, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};

use crate::db::{now_unix_ms, Database};
use crate::error::{AppError, AppResult};
use crate::nlp::SubtitleToken;

const MAX_LIST_LIMIT: u32 = 1000;
const MAX_SEARCH_LIMIT: u32 = 200;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SessionSummary {
    pub id: String,
    pub title: String,
    pub source_label: String,
    pub source_mode: String,
    pub asr_provider: String,
    pub glossary_profile_id: Option<String>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub utterance_count: u32,
}

#[derive(Debug, Clone)]
pub struct NewSessionInput {
    pub id: String,
    pub title: String,
    pub source_label: String,
    pub source_mode: String,
    pub asr_provider: String,
    pub glossary_profile_id: Option<String>,
    pub started_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UtteranceRecord {
    pub id: String,
    pub session_id: String,
    pub timestamp_ms: i64,
    pub duration_ms: u32,
    pub text_ja: String,
    pub tokens: Vec<SubtitleToken>,
    pub translation: Option<String>,
    pub audio_clip_path: Option<String>,
    pub audio_clip_bytes: u64,
    pub has_audio_clip: bool,
    pub created_at: i64,
}

#[derive(Debug, Clone)]
pub struct NewUtteranceInput {
    pub id: String,
    pub session_id: String,
    pub timestamp_ms: i64,
    pub duration_ms: u32,
    pub text_ja: String,
    pub tokens: Vec<SubtitleToken>,
    pub translation: Option<String>,
    pub created_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UtteranceSearchHit {
    pub utterance: UtteranceRecord,
    pub session_title: String,
    pub session_started_at: i64,
    pub matched_snippet: String,
}

pub fn create_session(db: &Database, input: &NewSessionInput) -> AppResult<()> {
    let title = if input.title.trim().is_empty() {
        "未命名会话".to_string()
    } else {
        input.title.trim().to_string()
    };

    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO sessions (
                id, title, source_label, source_mode, asr_provider,
                glossary_profile_id, started_at, ended_at, utterance_count
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, NULL, 0)
            ON CONFLICT(id) DO NOTHING",
            params![
                input.id,
                title,
                input.source_label,
                input.source_mode,
                input.asr_provider,
                input.glossary_profile_id,
                input.started_at,
            ],
        )?;
        Ok(())
    })
}

pub fn end_session(db: &Database, session_id: &str, ended_at: i64) -> AppResult<()> {
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE sessions SET ended_at = ?2 WHERE id = ?1",
            params![session_id, ended_at],
        )?;
        Ok(())
    })
}

/// Inserts or updates an utterance and returns the previous `audio_clip_bytes` value
/// (`0` for newly inserted rows) so the storage writer can track total cached audio bytes in O(1).
pub fn insert_utterance(
    db: &Database,
    input: &NewUtteranceInput,
    audio_clip_path: Option<&str>,
    audio_clip_bytes: u64,
) -> AppResult<u64> {
    let tokens_json = serde_json::to_string(&input.tokens)?;
    let created_at = if input.created_at > 0 {
        input.created_at
    } else {
        now_unix_ms()
    };

    db.with_conn(|conn| {
        let tx = conn.transaction()?;

        let existing_bytes: Option<i64> = tx
            .query_row(
                "SELECT audio_clip_bytes FROM utterances WHERE id = ?1",
                params![input.id],
                |row| row.get(0),
            )
            .optional()?;

        if let Some(prev_bytes) = existing_bytes {
            tx.execute(
                "UPDATE utterances
                 SET timestamp_ms = ?2,
                     duration_ms = ?3,
                     text_ja = ?4,
                     tokens_json = ?5,
                     translation = COALESCE(?6, translation),
                     audio_clip_path = COALESCE(?7, audio_clip_path),
                     audio_clip_bytes = CASE WHEN ?7 IS NOT NULL THEN ?8 ELSE audio_clip_bytes END
                 WHERE id = ?1",
                params![
                    input.id,
                    input.timestamp_ms,
                    input.duration_ms as i64,
                    input.text_ja,
                    tokens_json,
                    input.translation,
                    audio_clip_path,
                    audio_clip_bytes as i64,
                ],
            )?;
            tx.commit()?;
            Ok(if audio_clip_path.is_some() {
                prev_bytes.max(0) as u64
            } else {
                0
            })
        } else {
            tx.execute(
                "INSERT INTO utterances (
                    id, session_id, timestamp_ms, duration_ms, text_ja,
                    tokens_json, translation, audio_clip_path, audio_clip_bytes, created_at
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                params![
                    input.id,
                    input.session_id,
                    input.timestamp_ms,
                    input.duration_ms as i64,
                    input.text_ja,
                    tokens_json,
                    input.translation,
                    audio_clip_path,
                    audio_clip_bytes as i64,
                    created_at,
                ],
            )?;
            tx.execute(
                "UPDATE sessions SET utterance_count = utterance_count + 1 WHERE id = ?1",
                params![input.session_id],
            )?;
            tx.commit()?;
            Ok(0)
        }
    })
}

pub fn update_utterance_translation(
    db: &Database,
    utterance_id: &str,
    translation: &str,
) -> AppResult<bool> {
    let trimmed = translation.trim();
    if trimmed.is_empty() {
        return Ok(false);
    }
    db.with_conn(|conn| {
        let changed = conn.execute(
            "UPDATE utterances SET translation = ?2 WHERE id = ?1",
            params![utterance_id, trimmed],
        )?;
        Ok(changed > 0)
    })
}

pub fn list_sessions(db: &Database, limit: u32, offset: u32) -> AppResult<Vec<SessionSummary>> {
    let clamped_limit = limit.clamp(1, MAX_LIST_LIMIT) as i64;
    let offset_i64 = offset as i64;

    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, title, source_label, source_mode, asr_provider,
                    glossary_profile_id, started_at, ended_at, utterance_count
             FROM sessions
             ORDER BY started_at DESC, rowid DESC
             LIMIT ?1 OFFSET ?2",
        )?;
        let rows = stmt
            .query_map(params![clamped_limit, offset_i64], map_session_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
}

pub fn get_session(db: &Database, session_id: &str) -> AppResult<Option<SessionSummary>> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, title, source_label, source_mode, asr_provider,
                    glossary_profile_id, started_at, ended_at, utterance_count
             FROM sessions
             WHERE id = ?1",
        )?;
        let row = stmt
            .query_row(params![session_id], map_session_row)
            .optional()?;
        Ok(row)
    })
}

pub fn get_session_utterances(
    db: &Database,
    session_id: &str,
    limit: u32,
    offset: u32,
) -> AppResult<Vec<UtteranceRecord>> {
    let clamped_limit = limit.clamp(1, MAX_LIST_LIMIT) as i64;
    let offset_i64 = offset as i64;

    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, session_id, timestamp_ms, duration_ms, text_ja,
                    tokens_json, translation, audio_clip_path, audio_clip_bytes, created_at
             FROM utterances
             WHERE session_id = ?1
             ORDER BY timestamp_ms ASC, created_at ASC, rowid ASC
             LIMIT ?2 OFFSET ?3",
        )?;
        let rows = stmt
            .query_map(
                params![session_id, clamped_limit, offset_i64],
                map_utterance_row,
            )?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
}

pub fn get_all_session_utterances(
    db: &Database,
    session_id: &str,
) -> AppResult<Vec<UtteranceRecord>> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id, session_id, timestamp_ms, duration_ms, text_ja,
                    tokens_json, translation, audio_clip_path, audio_clip_bytes, created_at
             FROM utterances
             WHERE session_id = ?1
             ORDER BY timestamp_ms ASC, created_at ASC, rowid ASC",
        )?;
        let rows = stmt
            .query_map(params![session_id], map_utterance_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
}

pub fn rename_session(db: &Database, session_id: &str, title: &str) -> AppResult<SessionSummary> {
    let trimmed = title.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidInput(
            "session title cannot be empty".to_string(),
        ));
    }

    db.with_conn(|conn| {
        let changed = conn.execute(
            "UPDATE sessions SET title = ?2 WHERE id = ?1",
            params![session_id, trimmed],
        )?;
        if changed == 0 {
            return Err(AppError::NotFound(format!(
                "session not found: {session_id}"
            )));
        }
        let session = conn.query_row(
            "SELECT id, title, source_label, source_mode, asr_provider,
                    glossary_profile_id, started_at, ended_at, utterance_count
             FROM sessions
             WHERE id = ?1",
            params![session_id],
            map_session_row,
        )?;
        Ok(session)
    })
}

pub fn delete_session(db: &Database, session_id: &str) -> AppResult<bool> {
    db.with_conn(|conn| {
        let changed = conn.execute("DELETE FROM sessions WHERE id = ?1", params![session_id])?;
        Ok(changed > 0)
    })
}

pub fn get_utterance_audio_path(db: &Database, utterance_id: &str) -> AppResult<Option<String>> {
    db.with_conn(|conn| {
        let path: Option<Option<String>> = conn
            .query_row(
                "SELECT audio_clip_path FROM utterances WHERE id = ?1",
                params![utterance_id],
                |row| row.get(0),
            )
            .optional()?;
        Ok(path.flatten().filter(|s| !s.trim().is_empty()))
    })
}

/// Searches utterances across Japanese original text (`text_ja`) and Chinese translation (`translation`).
/// Uses SQLite FTS5 `trigram` index when all query terms have >= 3 characters, and automatically falls back
/// to escaped `LIKE` predicates for 1–2 character CJK keywords (e.g. "推し", "会場", "谢谢").
pub fn search_utterances(
    db: &Database,
    query: &str,
    session_id: Option<&str>,
    limit: u32,
) -> AppResult<Vec<UtteranceSearchHit>> {
    let trimmed = query.trim();
    if trimmed.is_empty() {
        return Ok(Vec::new());
    }

    let terms: Vec<&str> = trimmed.split_whitespace().collect();
    if terms.is_empty() {
        return Ok(Vec::new());
    }

    let clamped_limit = limit.clamp(1, MAX_SEARCH_LIMIT) as i64;
    let session_filter = session_id.map(str::trim).filter(|s| !s.is_empty());
    let can_use_trigram = terms.iter().all(|term| term.chars().count() >= 3);

    db.with_conn(|conn| {
        if can_use_trigram {
            search_with_fts5(conn, &terms, session_filter, clamped_limit, trimmed)
        } else {
            search_with_like(conn, &terms, session_filter, clamped_limit, trimmed)
        }
    })
}

fn search_with_fts5(
    conn: &Connection,
    terms: &[&str],
    session_id: Option<&str>,
    limit: i64,
    raw_query: &str,
) -> AppResult<Vec<UtteranceSearchHit>> {
    let fts_query = terms
        .iter()
        .map(|term| format!("\"{}\"", term.replace('"', "\"\"")))
        .collect::<Vec<_>>()
        .join(" ");

    let (sql, bind_values): (&str, Vec<Value>) = if let Some(sid) = session_id {
        (
            "SELECT u.id, u.session_id, u.timestamp_ms, u.duration_ms, u.text_ja,
                    u.tokens_json, u.translation, u.audio_clip_path, u.audio_clip_bytes, u.created_at,
                    s.title, s.started_at
             FROM utterances_fts
             JOIN utterances u ON u.rowid = utterances_fts.rowid
             JOIN sessions s ON s.id = u.session_id
             WHERE utterances_fts MATCH ?1 AND u.session_id = ?2
             ORDER BY u.created_at DESC, u.timestamp_ms DESC
             LIMIT ?3",
            vec![
                Value::Text(fts_query),
                Value::Text(sid.to_string()),
                Value::Integer(limit),
            ],
        )
    } else {
        (
            "SELECT u.id, u.session_id, u.timestamp_ms, u.duration_ms, u.text_ja,
                    u.tokens_json, u.translation, u.audio_clip_path, u.audio_clip_bytes, u.created_at,
                    s.title, s.started_at
             FROM utterances_fts
             JOIN utterances u ON u.rowid = utterances_fts.rowid
             JOIN sessions s ON s.id = u.session_id
             WHERE utterances_fts MATCH ?1
             ORDER BY u.created_at DESC, u.timestamp_ms DESC
             LIMIT ?2",
            vec![Value::Text(fts_query), Value::Integer(limit)],
        )
    };

    let mut stmt = conn.prepare(sql)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(bind_values), |row| {
            map_search_hit_row(row, raw_query)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn search_with_like(
    conn: &Connection,
    terms: &[&str],
    session_id: Option<&str>,
    limit: i64,
    raw_query: &str,
) -> AppResult<Vec<UtteranceSearchHit>> {
    let mut sql = String::from(
        "SELECT u.id, u.session_id, u.timestamp_ms, u.duration_ms, u.text_ja,
                u.tokens_json, u.translation, u.audio_clip_path, u.audio_clip_bytes, u.created_at,
                s.title, s.started_at
         FROM utterances u
         JOIN sessions s ON s.id = u.session_id
         WHERE 1 = 1",
    );

    let mut bind_values: Vec<Value> = Vec::new();
    let mut idx = 1usize;

    if let Some(sid) = session_id {
        sql.push_str(&format!(" AND u.session_id = ?{idx}"));
        bind_values.push(Value::Text(sid.to_string()));
        idx += 1;
    }

    for term in terms {
        let pattern = format!("%{}%", escape_like_pattern(term));
        let p_ja = idx;
        let p_tr = idx + 1;
        sql.push_str(&format!(
            " AND (u.text_ja LIKE ?{p_ja} ESCAPE '\\' OR COALESCE(u.translation, '') LIKE ?{p_tr} ESCAPE '\\')"
        ));
        bind_values.push(Value::Text(pattern.clone()));
        bind_values.push(Value::Text(pattern));
        idx += 2;
    }

    sql.push_str(&format!(
        " ORDER BY u.created_at DESC, u.timestamp_ms DESC LIMIT ?{idx}"
    ));
    bind_values.push(Value::Integer(limit));

    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt
        .query_map(rusqlite::params_from_iter(bind_values), |row| {
            map_search_hit_row(row, raw_query)
        })?
        .collect::<Result<Vec<_>, _>>()?;
    Ok(rows)
}

fn escape_like_pattern(term: &str) -> String {
    let mut out = String::with_capacity(term.len());
    for ch in term.chars() {
        match ch {
            '\\' | '%' | '_' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

fn build_matched_snippet(text_ja: &str, translation: Option<&str>, query: &str) -> String {
    let needle = query.split_whitespace().next().unwrap_or(query);
    if !needle.is_empty() {
        let needle_lower = needle.to_lowercase();
        if text_ja.to_lowercase().contains(&needle_lower) {
            return text_ja.to_string();
        }
        if let Some(tr) = translation {
            if tr.to_lowercase().contains(&needle_lower) {
                return tr.to_string();
            }
        }
    }
    text_ja.to_string()
}

fn map_session_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<SessionSummary> {
    let count: i64 = row.get(8)?;
    Ok(SessionSummary {
        id: row.get(0)?,
        title: row.get(1)?,
        source_label: row.get(2)?,
        source_mode: row.get(3)?,
        asr_provider: row.get(4)?,
        glossary_profile_id: row.get(5)?,
        started_at: row.get(6)?,
        ended_at: row.get(7)?,
        utterance_count: count.max(0) as u32,
    })
}

fn map_utterance_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<UtteranceRecord> {
    let duration_i64: i64 = row.get(3)?;
    let tokens_json: String = row.get(5)?;
    let tokens: Vec<SubtitleToken> = serde_json::from_str(&tokens_json).unwrap_or_default();
    let audio_clip_path: Option<String> = row.get(7)?;
    let audio_clip_bytes_i64: i64 = row.get(8)?;
    let has_audio_clip = audio_clip_path
        .as_deref()
        .is_some_and(|p| !p.trim().is_empty());

    Ok(UtteranceRecord {
        id: row.get(0)?,
        session_id: row.get(1)?,
        timestamp_ms: row.get(2)?,
        duration_ms: duration_i64.max(0) as u32,
        text_ja: row.get(4)?,
        tokens,
        translation: row.get(6)?,
        audio_clip_path,
        audio_clip_bytes: audio_clip_bytes_i64.max(0) as u64,
        has_audio_clip,
        created_at: row.get(9)?,
    })
}

fn map_search_hit_row(
    row: &rusqlite::Row<'_>,
    raw_query: &str,
) -> rusqlite::Result<UtteranceSearchHit> {
    let utterance = map_utterance_row(row)?;
    let session_title: String = row.get(10)?;
    let session_started_at: i64 = row.get(11)?;
    let matched_snippet =
        build_matched_snippet(&utterance.text_ja, utterance.translation.as_deref(), raw_query);

    Ok(UtteranceSearchHit {
        utterance,
        session_title,
        session_started_at,
        matched_snippet,
    })
}
