use rusqlite::types::Value;
use rusqlite::{params, params_from_iter, Connection, OptionalExtension, Row};
use uuid::Uuid;

use crate::db::Database;
use crate::error::{AppError, AppResult};
use crate::vocab::models::{
    normalize_optional_text, normalize_tags, CreateVocabInput, ReviewLogRecord, ReviewRating,
    UpdateVocabInput, VocabItem, VocabListFilter, VocabState, VocabStats,
    MASTERED_STABILITY_DAYS,
};
use crate::vocab::scheduler::ScheduledReview;

const SELECT_VOCAB_COLS: &str = "
    id, lemma, surface, reading, pos, meaning_summary, ai_note,
    example_sentence_ja, example_translation, utterance_id, audio_clip_path,
    tags_json, anki_note_id, state, due_at, stability, difficulty,
    reps, lapses, last_review_at, created_at, updated_at
";

fn map_vocab_row(row: &Row<'_>) -> rusqlite::Result<VocabItem> {
    let tags_json: String = row.get(11)?;
    let tags: Vec<String> = serde_json::from_str(&tags_json).unwrap_or_default();
    let audio_path: Option<String> = row.get(10)?;
    let has_audio_clip = audio_path
        .as_deref()
        .is_some_and(|p| !p.trim().is_empty());

    Ok(VocabItem {
        id: row.get(0)?,
        lemma: row.get(1)?,
        surface: row.get(2)?,
        reading: row.get(3)?,
        pos: row.get(4)?,
        meaning_summary: row.get(5)?,
        ai_note: row.get(6)?,
        example_sentence_ja: row.get(7)?,
        example_translation: row.get(8)?,
        source_utterance_id: row.get(9)?,
        audio_path,
        has_audio_clip,
        tags,
        anki_note_id: row.get(12)?,
        state: VocabState::from_db_i64(row.get(13)?),
        due_at: row.get(14)?,
        stability: row.get(15)?,
        difficulty: row.get(16)?,
        reps: row.get(17)?,
        lapses: row.get(18)?,
        last_review_at: row.get(19)?,
        created_at: row.get(20)?,
        updated_at: row.get(21)?,
    })
}

fn get_vocab_on_conn(conn: &Connection, id: &str) -> AppResult<Option<VocabItem>> {
    let sql = format!("SELECT {SELECT_VOCAB_COLS} FROM vocab_items WHERE id = ?1");
    let item = conn
        .query_row(&sql, params![id], map_vocab_row)
        .optional()?;
    Ok(item)
}

fn resolve_existing_utterance_id(
    conn: &Connection,
    utterance_id: Option<&str>,
) -> AppResult<Option<String>> {
    let Some(uid) = utterance_id.map(str::trim).filter(|s| !s.is_empty()) else {
        return Ok(None);
    };
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM utterances WHERE id = ?1 LIMIT 1",
            params![uid],
            |row| row.get(0),
        )
        .optional()?;
    Ok(exists.map(|_| uid.to_string()))
}

pub fn insert_vocab(
    db: &Database,
    input: &CreateVocabInput,
    audio_path: Option<String>,
    now_ms: i64,
) -> AppResult<VocabItem> {
    let lemma = input.lemma.trim();
    if lemma.is_empty() {
        return Err(AppError::InvalidInput("lemma must not be empty".to_string()));
    }
    let surface = if input.surface.trim().is_empty() {
        lemma
    } else {
        input.surface.trim()
    };
    let reading = input.reading.trim();
    let pos = input.pos.trim();
    let meaning_summary = input.meaning_summary.trim();
    let ai_note = normalize_optional_text(input.ai_note.clone());
    let example_sentence_ja = input.example_sentence_ja.trim();
    let example_translation = normalize_optional_text(input.example_translation.clone());
    let tags = normalize_tags(input.tags.clone());
    let tags_json = serde_json::to_string(&tags)?;
    let id = Uuid::new_v4().to_string();

    db.with_conn(|conn| {
        let valid_utterance_id =
            resolve_existing_utterance_id(conn, input.source_utterance_id.as_deref())?;

        conn.execute(
            "INSERT INTO vocab_items (
                id, lemma, surface, reading, pos, meaning_summary, ai_note,
                example_sentence_ja, example_translation, utterance_id, audio_clip_path,
                tags_json, anki_note_id, state, due_at, stability, difficulty,
                reps, lapses, last_review_at, created_at, updated_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5, ?6, ?7,
                ?8, ?9, ?10, ?11,
                ?12, NULL, 0, ?13, 0.0, 0.0,
                0, 0, NULL, ?14, ?15
             )",
            params![
                id,
                lemma,
                surface,
                reading,
                pos,
                meaning_summary,
                ai_note,
                example_sentence_ja,
                example_translation,
                valid_utterance_id,
                audio_path,
                tags_json,
                now_ms,
                now_ms,
                now_ms,
            ],
        )?;

        get_vocab_on_conn(conn, &id)?
            .ok_or_else(|| AppError::Internal("failed to load newly inserted vocab item".to_string()))
    })
}

/// Updates an existing vocab item when saving a duplicate lemma with `UpdateExisting`.
/// Preserves existing FSRS scheduling progress and merges tags.
/// Returns `(updated_item, replaced_old_audio_path)`.
pub fn merge_existing_vocab(
    db: &Database,
    existing_id: &str,
    input: &CreateVocabInput,
    promoted_audio_path: Option<String>,
    now_ms: i64,
) -> AppResult<(VocabItem, Option<String>)> {
    db.with_conn(|conn| {
        let existing = get_vocab_on_conn(conn, existing_id)?
            .ok_or_else(|| AppError::NotFound(format!("vocab item not found: {existing_id}")))?;

        let surface = if input.surface.trim().is_empty() {
            existing.surface.clone()
        } else {
            input.surface.trim().to_string()
        };
        let reading = if input.reading.trim().is_empty() {
            existing.reading.clone()
        } else {
            input.reading.trim().to_string()
        };
        let pos = if input.pos.trim().is_empty() {
            existing.pos.clone()
        } else {
            input.pos.trim().to_string()
        };
        let meaning_summary = if input.meaning_summary.trim().is_empty() {
            existing.meaning_summary.clone()
        } else {
            input.meaning_summary.trim().to_string()
        };
        let ai_note = normalize_optional_text(input.ai_note.clone()).or(existing.ai_note.clone());
        let example_sentence_ja = if input.example_sentence_ja.trim().is_empty() {
            existing.example_sentence_ja.clone()
        } else {
            input.example_sentence_ja.trim().to_string()
        };
        let example_translation = normalize_optional_text(input.example_translation.clone())
            .or(existing.example_translation.clone());

        let valid_new_utterance =
            resolve_existing_utterance_id(conn, input.source_utterance_id.as_deref())?;
        let utterance_id = valid_new_utterance.or(existing.source_utterance_id.clone());

        let (next_audio_path, replaced_audio) = match promoted_audio_path {
            Some(new_path) => {
                let replaced = existing
                    .audio_path
                    .clone()
                    .filter(|old| old != &new_path);
                (Some(new_path), replaced)
            }
            None => (existing.audio_path.clone(), None),
        };

        let merged_tags = normalize_tags(existing.tags.into_iter().chain(input.tags.clone()));
        let tags_json = serde_json::to_string(&merged_tags)?;

        conn.execute(
            "UPDATE vocab_items
             SET surface = ?1,
                 reading = ?2,
                 pos = ?3,
                 meaning_summary = ?4,
                 ai_note = ?5,
                 example_sentence_ja = ?6,
                 example_translation = ?7,
                 utterance_id = ?8,
                 audio_clip_path = ?9,
                 tags_json = ?10,
                 updated_at = ?11
             WHERE id = ?12",
            params![
                surface,
                reading,
                pos,
                meaning_summary,
                ai_note,
                example_sentence_ja,
                example_translation,
                utterance_id,
                next_audio_path,
                tags_json,
                now_ms,
                existing_id,
            ],
        )?;

        let updated = get_vocab_on_conn(conn, existing_id)?
            .ok_or_else(|| AppError::NotFound(format!("vocab item not found: {existing_id}")))?;
        Ok((updated, replaced_audio))
    })
}

pub fn get_vocab(db: &Database, id: &str) -> AppResult<Option<VocabItem>> {
    db.with_conn(|conn| get_vocab_on_conn(conn, id))
}

pub fn get_vocab_by_ids(db: &Database, ids: &[String]) -> AppResult<Vec<VocabItem>> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    db.with_conn(|conn| {
        let mut items = Vec::with_capacity(ids.len());
        for id in ids {
            if let Some(item) = get_vocab_on_conn(conn, id)? {
                items.push(item);
            }
        }
        Ok(items)
    })
}

pub fn find_by_lemma(db: &Database, lemma: &str) -> AppResult<Option<VocabItem>> {
    let trimmed = lemma.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    let sql = format!(
        "SELECT {SELECT_VOCAB_COLS}
         FROM vocab_items
         WHERE lemma = ?1
         ORDER BY updated_at DESC, created_at DESC, rowid DESC
         LIMIT 1"
    );
    db.with_conn(|conn| {
        let item = conn
            .query_row(&sql, params![trimmed], map_vocab_row)
            .optional()?;
        Ok(item)
    })
}

pub fn list_vocab(
    db: &Database,
    filter: &VocabListFilter,
    now_ms: i64,
) -> AppResult<Vec<VocabItem>> {
    let mut conditions = Vec::<String>::new();
    let mut values = Vec::<Value>::new();

    if let Some(query) = filter.query.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        let escaped = escape_like_pattern(query);
        let pattern = format!("%{escaped}%");
        conditions.push(
            "(lemma LIKE ? ESCAPE '\\' OR surface LIKE ? ESCAPE '\\' OR reading LIKE ? ESCAPE '\\' \
              OR meaning_summary LIKE ? ESCAPE '\\' OR example_sentence_ja LIKE ? ESCAPE '\\' \
              OR COALESCE(example_translation, '') LIKE ? ESCAPE '\\')"
                .to_string(),
        );
        for _ in 0..6 {
            values.push(Value::Text(pattern.clone()));
        }
    }

    if let Some(tag) = filter.tag.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
        conditions.push(
            "EXISTS (SELECT 1 FROM json_each(vocab_items.tags_json) WHERE value = ?)".to_string(),
        );
        values.push(Value::Text(tag.to_string()));
    }

    if let Some(state) = filter.state {
        conditions.push("state = ?".to_string());
        values.push(Value::Integer(state.to_db_i64()));
    }

    if filter.due_only {
        conditions.push("due_at <= ?".to_string());
        values.push(Value::Integer(now_ms));
    }

    if filter.unsynced_anki_only {
        conditions.push("anki_note_id IS NULL".to_string());
    }

    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };

    let limit = filter.limit.unwrap_or(200).clamp(1, 5000) as i64;
    let offset = filter.offset.unwrap_or(0) as i64;
    values.push(Value::Integer(limit));
    values.push(Value::Integer(offset));

    let sql = format!(
        "SELECT {SELECT_VOCAB_COLS}
         FROM vocab_items
         {where_clause}
         ORDER BY created_at DESC, rowid DESC
         LIMIT ? OFFSET ?"
    );

    db.with_conn(|conn| {
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params_from_iter(values.iter()), map_vocab_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
}

pub fn list_all_matching_vocab(
    db: &Database,
    filter: Option<&VocabListFilter>,
    now_ms: i64,
) -> AppResult<Vec<VocabItem>> {
    let mut effective = filter.cloned().unwrap_or_default();
    if effective.limit.is_none() {
        effective.limit = Some(5000);
    }
    list_vocab(db, &effective, now_ms)
}

pub fn update_vocab(
    db: &Database,
    id: &str,
    patch: &UpdateVocabInput,
    now_ms: i64,
) -> AppResult<VocabItem> {
    db.with_conn(|conn| {
        let existing = get_vocab_on_conn(conn, id)?
            .ok_or_else(|| AppError::NotFound(format!("vocab item not found: {id}")))?;

        let lemma = match patch.lemma.as_deref() {
            Some(raw) => {
                let trimmed = raw.trim();
                if trimmed.is_empty() {
                    return Err(AppError::InvalidInput("lemma must not be empty".to_string()));
                }
                trimmed.to_string()
            }
            None => existing.lemma,
        };
        let surface = match patch.surface.as_deref() {
            Some(raw) if !raw.trim().is_empty() => raw.trim().to_string(),
            Some(_) => lemma.clone(),
            None => existing.surface,
        };
        let reading = patch
            .reading
            .as_deref()
            .map(|s| s.trim().to_string())
            .unwrap_or(existing.reading);
        let pos = patch
            .pos
            .as_deref()
            .map(|s| s.trim().to_string())
            .unwrap_or(existing.pos);
        let meaning_summary = patch
            .meaning_summary
            .as_deref()
            .map(|s| s.trim().to_string())
            .unwrap_or(existing.meaning_summary);
        let ai_note = match &patch.ai_note {
            Some(raw) => normalize_optional_text(Some(raw.clone())),
            None => existing.ai_note,
        };
        let example_sentence_ja = patch
            .example_sentence_ja
            .as_deref()
            .map(|s| s.trim().to_string())
            .unwrap_or(existing.example_sentence_ja);
        let example_translation = match &patch.example_translation {
            Some(raw) => normalize_optional_text(Some(raw.clone())),
            None => existing.example_translation,
        };
        let tags = match &patch.tags {
            Some(next) => normalize_tags(next.clone()),
            None => existing.tags,
        };
        let tags_json = serde_json::to_string(&tags)?;

        conn.execute(
            "UPDATE vocab_items
             SET lemma = ?1,
                 surface = ?2,
                 reading = ?3,
                 pos = ?4,
                 meaning_summary = ?5,
                 ai_note = ?6,
                 example_sentence_ja = ?7,
                 example_translation = ?8,
                 tags_json = ?9,
                 updated_at = ?10
             WHERE id = ?11",
            params![
                lemma,
                surface,
                reading,
                pos,
                meaning_summary,
                ai_note,
                example_sentence_ja,
                example_translation,
                tags_json,
                now_ms,
                id,
            ],
        )?;

        get_vocab_on_conn(conn, id)?
            .ok_or_else(|| AppError::NotFound(format!("vocab item not found: {id}")))
    })
}

/// Deletes a vocab item and returns its `audio_clip_path` (if any) so the service can
/// clean up unreferenced files under `vocab_audio/`.
pub fn delete_vocab(db: &Database, id: &str) -> AppResult<Option<String>> {
    db.with_conn(|conn| {
        let existing = get_vocab_on_conn(conn, id)?
            .ok_or_else(|| AppError::NotFound(format!("vocab item not found: {id}")))?;
        conn.execute("DELETE FROM vocab_items WHERE id = ?1", params![id])?;
        Ok(existing.audio_path)
    })
}

pub fn count_vocab_audio_refs(db: &Database, audio_path: &str) -> AppResult<u64> {
    db.with_conn(|conn| {
        let count: i64 = conn.query_row(
            "SELECT COUNT(*) FROM vocab_items WHERE audio_clip_path = ?1",
            params![audio_path],
            |row| row.get(0),
        )?;
        Ok(count.max(0) as u64)
    })
}

pub fn set_anki_note_id(
    db: &Database,
    vocab_id: &str,
    anki_note_id: i64,
    now_ms: i64,
) -> AppResult<()> {
    db.with_conn(|conn| {
        conn.execute(
            "UPDATE vocab_items SET anki_note_id = ?1, updated_at = ?2 WHERE id = ?3",
            params![anki_note_id, now_ms, vocab_id],
        )?;
        Ok(())
    })
}

pub fn get_due_vocab(db: &Database, now_ms: i64, limit: u32) -> AppResult<Vec<VocabItem>> {
    let clamped = limit.clamp(1, 500) as i64;
    let sql = format!(
        "SELECT {SELECT_VOCAB_COLS}
         FROM vocab_items
         WHERE due_at <= ?1
         ORDER BY due_at ASC, created_at ASC, rowid ASC
         LIMIT ?2"
    );
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt
            .query_map(params![now_ms, clamped], map_vocab_row)?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
}

pub fn get_stats(db: &Database, now_ms: i64, today_start_ms: i64) -> AppResult<VocabStats> {
    db.with_conn(|conn| {
        let (total, due_count, new_count, learning_count, review_count, mastered_count): (
            i64,
            i64,
            i64,
            i64,
            i64,
            i64,
        ) = conn.query_row(
            "SELECT
                COUNT(*),
                COALESCE(SUM(CASE WHEN due_at <= ?1 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 0 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state IN (1, 3) THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 2 THEN 1 ELSE 0 END), 0),
                COALESCE(SUM(CASE WHEN state = 2 AND stability >= ?2 THEN 1 ELSE 0 END), 0)
             FROM vocab_items",
            params![now_ms, MASTERED_STABILITY_DAYS],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )?;

        let reviewed_today: i64 = conn.query_row(
            "SELECT COUNT(*) FROM review_logs WHERE reviewed_at >= ?1",
            params![today_start_ms],
            |row| row.get(0),
        )?;

        Ok(VocabStats {
            total: total.max(0) as u64,
            due_count: due_count.max(0) as u64,
            new_count: new_count.max(0) as u64,
            learning_count: learning_count.max(0) as u64,
            review_count: review_count.max(0) as u64,
            mastered_count: mastered_count.max(0) as u64,
            reviewed_today: reviewed_today.max(0) as u64,
        })
    })
}

/// Atomically updates `vocab_items` FSRS fields and inserts a `review_logs` row inside a SQLite transaction.
pub fn apply_review_tx(
    db: &Database,
    vocab_id: &str,
    scheduled: &ScheduledReview,
) -> AppResult<VocabItem> {
    let log_id = Uuid::new_v4().to_string();

    db.with_conn(|conn| {
        let tx = conn.transaction()?;

        let affected = tx.execute(
            "UPDATE vocab_items
             SET state = ?1,
                 due_at = ?2,
                 stability = ?3,
                 difficulty = ?4,
                 reps = ?5,
                 lapses = ?6,
                 last_review_at = ?7,
                 updated_at = ?8
             WHERE id = ?9",
            params![
                scheduled.state_after.to_db_i64(),
                scheduled.due_at,
                scheduled.stability_after,
                scheduled.difficulty_after,
                scheduled.reps,
                scheduled.lapses,
                scheduled.reviewed_at,
                scheduled.reviewed_at,
                vocab_id,
            ],
        )?;

        if affected == 0 {
            return Err(AppError::NotFound(format!(
                "vocab item not found: {vocab_id}"
            )));
        }

        tx.execute(
            "INSERT INTO review_logs (
                id, vocab_id, rating, state_before, state_after,
                stability_before, stability_after, difficulty_before, difficulty_after,
                scheduled_days, elapsed_days, reviewed_at
             ) VALUES (
                ?1, ?2, ?3, ?4, ?5,
                ?6, ?7, ?8, ?9,
                ?10, ?11, ?12
             )",
            params![
                log_id,
                vocab_id,
                scheduled.rating.to_db_i64(),
                scheduled.state_before.to_db_i64(),
                scheduled.state_after.to_db_i64(),
                scheduled.stability_before,
                scheduled.stability_after,
                scheduled.difficulty_before,
                scheduled.difficulty_after,
                scheduled.scheduled_days,
                scheduled.elapsed_days,
                scheduled.reviewed_at,
            ],
        )?;

        let updated = get_vocab_on_conn(&tx, vocab_id)?
            .ok_or_else(|| AppError::NotFound(format!("vocab item not found: {vocab_id}")))?;
        tx.commit()?;
        Ok(updated)
    })
}

pub fn list_review_logs(db: &Database, vocab_id: &str) -> AppResult<Vec<ReviewLogRecord>> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT
                id, vocab_id, rating, state_before, state_after,
                stability_before, stability_after, difficulty_before, difficulty_after,
                scheduled_days, elapsed_days, reviewed_at
             FROM review_logs
             WHERE vocab_id = ?1
             ORDER BY reviewed_at DESC, rowid DESC",
        )?;
        let rows = stmt
            .query_map(params![vocab_id], |row| {
                Ok(ReviewLogRecord {
                    id: row.get(0)?,
                    vocab_id: row.get(1)?,
                    rating: ReviewRating::from_db_i64(row.get(2)?),
                    state_before: VocabState::from_db_i64(row.get(3)?),
                    state_after: VocabState::from_db_i64(row.get(4)?),
                    stability_before: row.get(5)?,
                    stability_after: row.get(6)?,
                    difficulty_before: row.get(7)?,
                    difficulty_after: row.get(8)?,
                    scheduled_days: row.get(9)?,
                    elapsed_days: row.get(10)?,
                    reviewed_at: row.get(11)?,
                })
            })?
            .collect::<Result<Vec<_>, _>>()?;
        Ok(rows)
    })
}

fn escape_like_pattern(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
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
