use std::cmp::Reverse;
use std::collections::{HashMap, HashSet};
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use flate2::read::GzDecoder;
use rusqlite::{params, types::Value as SqlValue, Connection, OptionalExtension};
use serde::Deserialize;
use tracing::{debug, info};
use uuid::Uuid;

use crate::db::now_unix_ms;
use crate::dictionary::yomitan::{
    extract_glosses, open_yomitan_zip, stream_term_bank_json, BoundedReader, MAX_TERM_BANK_BYTES,
    MAX_TOTAL_UNCOMPRESSED_BYTES,
};
use crate::dictionary::{
    DictImportProgressEvent, DictLookupEntry, DictLookupResult, DictionaryEventSink, DictionaryInfo,
};
use crate::error::{AppError, AppResult};

const BUILTIN_DICT_GZ: &[u8] = include_bytes!("../../resources/builtin_dict.jsonl.gz");
const BUILTIN_META_KEY: &str = "builtin_seeded_revision";
const KANA_INDEX_META_KEY: &str = "kana_index_version";
const KANA_INDEX_VERSION: &str = "1";
const PROGRESS_BATCH_INTERVAL: u64 = 2_000;
const MAX_ENTRIES_PER_DICT: usize = 12;
const MAX_TOTAL_ENTRIES: usize = 40;

#[derive(Debug, Deserialize)]
struct BuiltinHeader {
    id: String,
    title: String,
    revision: String,
}

#[derive(Debug, Deserialize)]
struct BuiltinRow(String, String, String, i64, Vec<String>, i64);

/// Isolated SQLite dictionary store (`app_data_dir/dictionaries.db`) with WAL concurrent read/write
/// connections so large Yomitan imports never block lookups or the main `app.db`.
#[derive(Clone)]
pub struct DictDb {
    path: PathBuf,
    query_conn: Arc<Mutex<Connection>>,
    write_conn: Arc<Mutex<Connection>>,
}

impl DictDb {
    pub fn open(path: &Path) -> AppResult<Self> {
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }

        let mut write_conn = Connection::open(path)?;
        configure_write_connection(&write_conn)?;
        init_schema(&mut write_conn)?;

        let query_conn = Connection::open(path)?;
        configure_read_connection(&query_conn)?;

        let db = Self {
            path: path.to_path_buf(),
            query_conn: Arc::new(Mutex::new(query_conn)),
            write_conn: Arc::new(Mutex::new(write_conn)),
        };

        db.ensure_builtin_seeded()?;
        Ok(db)
    }

    pub fn db_path(&self) -> &Path {
        &self.path
    }

    /// Seeds the bundled open-source core dictionary once on first launch.
    fn ensure_builtin_seeded(&self) -> AppResult<()> {
        let mut conn = self
            .write_conn
            .lock()
            .map_err(|_| AppError::Internal("dictionary write lock poisoned".to_string()))?;

        let existing_rev: Option<String> = conn
            .query_row(
                "SELECT value FROM dict_meta WHERE key = ?1",
                params![BUILTIN_META_KEY],
                |row| row.get(0),
            )
            .optional()?;

        if existing_rev.is_some() {
            return Ok(());
        }

        let started = std::time::Instant::now();
        let decoder = GzDecoder::new(BUILTIN_DICT_GZ);
        let mut reader = BufReader::new(decoder);

        let mut header_line = String::new();
        reader.read_line(&mut header_line)?;
        let header: BuiltinHeader = serde_json::from_str(header_line.trim()).map_err(|err| {
            AppError::Dictionary(format!("内置词典头部解析失败：{err}"))
        })?;

        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let now = now_unix_ms();

        tx.execute(
            "INSERT OR REPLACE INTO dictionaries
                (id, title, revision, source_type, enabled, priority, entry_count, imported_at)
             VALUES (?1, ?2, ?3, 'builtin', 1, 0, 0, ?4)",
            params![header.id, header.title, header.revision, now],
        )?;

        let mut count: u64 = 0;
        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO dict_terms
                    (dictionary_id, expression, reading, expression_hira, reading_hira, definition_tags, rules, score, glossary_json, sequence)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, '', ?7, ?8, ?9)",
            )?;

            let mut line = String::new();
            loop {
                line.clear();
                let n = reader.read_line(&mut line)?;
                if n == 0 {
                    break;
                }
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let row: BuiltinRow = serde_json::from_str(trimmed).map_err(|err| {
                    AppError::Dictionary(format!("内置词典词条解析失败：{err}"))
                })?;
                let expr_hira = to_hiragana(&row.0);
                let read_hira = to_hiragana(&row.1);
                let glossary_json = serde_json::to_string(&row.4)?;
                stmt.execute(params![
                    header.id,
                    row.0,
                    row.1,
                    expr_hira,
                    read_hira,
                    row.2,
                    row.3,
                    glossary_json,
                    row.5
                ])?;
                count += 1;
            }
        }

        tx.execute(
            "UPDATE dictionaries SET entry_count = ?1 WHERE id = ?2",
            params![count as i64, header.id],
        )?;
        tx.execute(
            "INSERT OR REPLACE INTO dict_meta (key, value) VALUES (?1, ?2)",
            params![BUILTIN_META_KEY, header.revision],
        )?;
        tx.commit()?;

        info!(
            entries = count,
            revision = %header.revision,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "Seeded bundled core dictionary into dictionaries.db"
        );
        Ok(())
    }

    pub fn list_dictionaries(&self) -> AppResult<Vec<DictionaryInfo>> {
        let conn = self
            .query_conn
            .lock()
            .map_err(|_| AppError::Internal("dictionary query lock poisoned".to_string()))?;

        let mut stmt = conn.prepare_cached(
            "SELECT id, title, revision, source_type, enabled, priority, entry_count
             FROM dictionaries
             ORDER BY priority ASC, imported_at ASC",
        )?;

        let rows = stmt.query_map([], |row| {
            Ok(DictionaryInfo {
                id: row.get(0)?,
                title: row.get(1)?,
                revision: row.get(2)?,
                source_type: row.get(3)?,
                enabled: row.get::<_, i64>(4)? != 0,
                priority: row.get(5)?,
                entry_count: row.get::<_, i64>(6)?.max(0) as u64,
            })
        })?;

        let mut list = Vec::new();
        for item in rows {
            list.push(item?);
        }
        Ok(list)
    }

    pub fn set_enabled(&self, dict_id: &str, enabled: bool) -> AppResult<()> {
        let conn = self
            .write_conn
            .lock()
            .map_err(|_| AppError::Internal("dictionary write lock poisoned".to_string()))?;

        let affected = conn.execute(
            "UPDATE dictionaries SET enabled = ?1 WHERE id = ?2",
            params![if enabled { 1 } else { 0 }, dict_id],
        )?;
        if affected == 0 {
            return Err(AppError::NotFound(format!("dictionary '{dict_id}' not found")));
        }
        Ok(())
    }

    pub fn reorder(&self, ordered_ids: &[String]) -> AppResult<()> {
        let mut conn = self
            .write_conn
            .lock()
            .map_err(|_| AppError::Internal("dictionary write lock poisoned".to_string()))?;

        let existing_ids: Vec<String> = {
            let mut stmt = conn.prepare(
                "SELECT id FROM dictionaries ORDER BY priority ASC, imported_at ASC",
            )?;
            let rows = stmt.query_map([], |row| row.get::<_, String>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };

        let existing_set: HashSet<&str> = existing_ids.iter().map(String::as_str).collect();
        let mut final_order: Vec<String> = Vec::with_capacity(existing_ids.len());
        let mut seen: HashSet<String> = HashSet::new();

        for id in ordered_ids {
            if existing_set.contains(id.as_str()) && seen.insert(id.clone()) {
                final_order.push(id.clone());
            }
        }
        for id in existing_ids {
            if seen.insert(id.clone()) {
                final_order.push(id);
            }
        }

        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        {
            let mut stmt =
                tx.prepare_cached("UPDATE dictionaries SET priority = ?1 WHERE id = ?2")?;
            for (idx, id) in final_order.iter().enumerate() {
                stmt.execute(params![idx as i32, id])?;
            }
        }
        tx.commit()?;
        Ok(())
    }

    pub fn delete(&self, dict_id: &str) -> AppResult<()> {
        let mut conn = self
            .write_conn
            .lock()
            .map_err(|_| AppError::Internal("dictionary write lock poisoned".to_string()))?;

        let entry_count: Option<i64> = conn
            .query_row(
                "SELECT entry_count FROM dictionaries WHERE id = ?1",
                params![dict_id],
                |row| row.get(0),
            )
            .optional()?;

        let Some(count) = entry_count else {
            return Err(AppError::NotFound(format!("dictionary '{dict_id}' not found")));
        };

        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        tx.execute(
            "DELETE FROM dict_terms WHERE dictionary_id = ?1",
            params![dict_id],
        )?;
        tx.execute("DELETE FROM dictionaries WHERE id = ?1", params![dict_id])?;
        tx.commit()?;

        // Reclaim freed pages without blocking app.db.
        let _ = conn.execute_batch("PRAGMA incremental_vacuum; PRAGMA wal_checkpoint(TRUNCATE);");
        if count >= 20_000 {
            let _ = conn.execute_batch("VACUUM;");
        }

        info!(dict_id = %dict_id, deleted_entries = count, "Deleted dictionary and reclaimed space");
        Ok(())
    }

    /// Imports a standard Yomitan v3 `.zip` package inside a single SQLite `BEGIN IMMEDIATE`
    /// transaction, streaming progress events without locking out concurrent read lookups.
    pub fn import_yomitan(
        &self,
        zip_path: &Path,
        sink: &dyn DictionaryEventSink,
    ) -> AppResult<DictionaryInfo> {
        let filename = zip_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("dictionary.zip")
            .to_string();

        sink.on_import_progress(DictImportProgressEvent {
            filename: filename.clone(),
            processed_entries: 0,
            status: "starting".to_string(),
        });

        let mut processed_entries: u64 = 0;
        let result = self.import_yomitan_inner(zip_path, &filename, sink, &mut processed_entries);
        if result.is_err() {
            sink.on_import_progress(DictImportProgressEvent {
                filename,
                processed_entries,
                status: "failed".to_string(),
            });
        }
        result
    }

    fn import_yomitan_inner(
        &self,
        zip_path: &Path,
        filename: &str,
        sink: &dyn DictionaryEventSink,
        total_entries: &mut u64,
    ) -> AppResult<DictionaryInfo> {
        let started = std::time::Instant::now();
        let (mut archive, index, term_banks) = open_yomitan_zip(zip_path)?;

        let dict_id = format!("yomitan-{}", Uuid::new_v4());
        let title = index.title.trim().to_string();
        let revision = if index.revision.trim().is_empty() {
            "unknown".to_string()
        } else {
            index.revision.trim().to_string()
        };

        let mut conn = self
            .write_conn
            .lock()
            .map_err(|_| AppError::Internal("dictionary write lock poisoned".to_string()))?;

        let priority: i32 = conn.query_row(
            "SELECT COALESCE(MAX(priority), -1) + 1 FROM dictionaries",
            [],
            |row| row.get(0),
        )?;

        let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
        let now = now_unix_ms();

        tx.execute(
            "INSERT INTO dictionaries
                (id, title, revision, source_type, enabled, priority, entry_count, imported_at)
             VALUES (?1, ?2, ?3, 'yomitan', 1, ?4, 0, ?5)",
            params![dict_id, title, revision, priority, now],
        )?;

        let mut last_reported: u64 = 0;
        let mut total_uncompressed_bytes: u64 = 0;

        {
            let mut stmt = tx.prepare_cached(
                "INSERT INTO dict_terms
                    (dictionary_id, expression, reading, expression_hira, reading_hira, definition_tags, rules, score, glossary_json, sequence)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
            )?;

            for bank_name in &term_banks {
                let entry = archive.by_name(bank_name).map_err(|err| {
                    AppError::Dictionary(format!("读取 {bank_name} 失败：{err}"))
                })?;
                let bounded = BoundedReader::new(
                    entry,
                    MAX_TERM_BANK_BYTES,
                    &mut total_uncompressed_bytes,
                    MAX_TOTAL_UNCOMPRESSED_BYTES,
                );

                stream_term_bank_json(bounded, bank_name, |term| {
                    let expr_hira = to_hiragana(&term.expression);
                    let read_hira = to_hiragana(&term.reading);
                    let glossary_json = serde_json::to_string(&term.glosses)?;
                    stmt.execute(params![
                        dict_id,
                        term.expression,
                        term.reading,
                        expr_hira,
                        read_hira,
                        term.definition_tags,
                        term.rules,
                        term.score,
                        glossary_json,
                        term.sequence,
                    ])?;
                    *total_entries += 1;

                    if *total_entries - last_reported >= PROGRESS_BATCH_INTERVAL {
                        last_reported = *total_entries;
                        sink.on_import_progress(DictImportProgressEvent {
                            filename: filename.to_string(),
                            processed_entries: *total_entries,
                            status: "parsing".to_string(),
                        });
                    }
                    Ok(())
                })?;
            }
        }

        if *total_entries == 0 {
            return Err(AppError::Dictionary(
                "该 Yomitan 词典包中未解析到任何有效词条".to_string(),
            ));
        }

        tx.execute(
            "UPDATE dictionaries SET entry_count = ?1 WHERE id = ?2",
            params![*total_entries as i64, dict_id],
        )?;

        sink.on_import_progress(DictImportProgressEvent {
            filename: filename.to_string(),
            processed_entries: *total_entries,
            status: "indexing".to_string(),
        });

        tx.commit()?;

        sink.on_import_progress(DictImportProgressEvent {
            filename: filename.to_string(),
            processed_entries: *total_entries,
            status: "completed".to_string(),
        });

        info!(
            dict_id = %dict_id,
            title = %title,
            entries = *total_entries,
            banks = term_banks.len(),
            elapsed_ms = started.elapsed().as_millis() as u64,
            "Imported Yomitan dictionary"
        );

        Ok(DictionaryInfo {
            id: dict_id,
            title,
            revision,
            source_type: "yomitan".to_string(),
            enabled: true,
            priority,
            entry_count: *total_entries,
        })
    }

    /// Looks up a token across all enabled dictionaries, prioritizing exact `lemma` and `surface`
    /// matches while also supporting kana-only entries via `reading`.
    pub fn lookup(
        &self,
        surface: &str,
        lemma: &str,
        reading: Option<&str>,
    ) -> AppResult<DictLookupResult> {
        let surface_clean = surface.trim();
        let lemma_clean = lemma.trim();
        let effective_lemma = if lemma_clean.is_empty() {
            surface_clean
        } else {
            lemma_clean
        };
        let reading_clean = reading.map(str::trim).filter(|s| !s.is_empty());

        if surface_clean.is_empty() && effective_lemma.is_empty() && reading_clean.is_none() {
            return Ok(DictLookupResult {
                query_surface: surface_clean.to_string(),
                query_lemma: effective_lemma.to_string(),
                entries: Vec::new(),
            });
        }

        let lemma_hira = to_hiragana(effective_lemma);
        let surface_hira = to_hiragana(surface_clean);
        let reading_hira = reading_clean.map(to_hiragana);

        let mut expr_hira_keys: Vec<String> = Vec::new();
        push_unique_non_empty(&mut expr_hira_keys, &lemma_hira);
        push_unique_non_empty(&mut expr_hira_keys, &surface_hira);
        if let Some(ref rh) = reading_hira {
            // Also match kana-only entries stored with `reading == ""` (e.g. "ありがとう" or "ライブ").
            push_unique_non_empty(&mut expr_hira_keys, rh);
        }

        let mut reading_hira_keys: Vec<String> = Vec::new();
        if let Some(ref rh) = reading_hira {
            push_unique_non_empty(&mut reading_hira_keys, rh);
        }
        if is_kana_only(effective_lemma) {
            push_unique_non_empty(&mut reading_hira_keys, &lemma_hira);
        }
        if is_kana_only(surface_clean) {
            push_unique_non_empty(&mut reading_hira_keys, &surface_hira);
        }

        // Build an index-backed UNION query using normalized hiragana columns so both
        // katakana/hiragana cross-script lookups and kana-only entries match in O(log N).
        let mut sql_branches: Vec<String> = Vec::new();
        let mut params_vec: Vec<SqlValue> = Vec::new();

        if !expr_hira_keys.is_empty() {
            let start = params_vec.len() + 1;
            let placeholders = make_placeholders(start, expr_hira_keys.len());
            sql_branches.push(format!(
                "SELECT id FROM dict_terms WHERE expression_hira IN ({placeholders})"
            ));
            for k in &expr_hira_keys {
                params_vec.push(SqlValue::Text(k.clone()));
            }
        }
        if !reading_hira_keys.is_empty() {
            let start = params_vec.len() + 1;
            let placeholders = make_placeholders(start, reading_hira_keys.len());
            sql_branches.push(format!(
                "SELECT id FROM dict_terms WHERE reading_hira IN ({placeholders})"
            ));
            for k in &reading_hira_keys {
                params_vec.push(SqlValue::Text(k.clone()));
            }
        }

        let sql = format!(
            "WITH matched_ids AS ({})
             SELECT
                 d.id, d.title, d.priority,
                 t.id, t.expression, t.reading, t.definition_tags, t.score, t.glossary_json, t.sequence
             FROM matched_ids m
             INNER JOIN dict_terms t ON t.id = m.id
             INNER JOIN dictionaries d ON d.id = t.dictionary_id
             WHERE d.enabled = 1",
            sql_branches.join(" UNION ")
        );

        let started = std::time::Instant::now();
        let mut raw_hits: Vec<RawHit> = {
            let conn = self
                .query_conn
                .lock()
                .map_err(|_| AppError::Internal("dictionary query lock poisoned".to_string()))?;
            let mut stmt = conn.prepare(&sql)?;
            let rows = stmt.query_map(rusqlite::params_from_iter(params_vec.iter()), |row| {
                Ok(RawHit {
                    dict_id: row.get(0)?,
                    dict_title: row.get(1)?,
                    dict_priority: row.get(2)?,
                    row_id: row.get(3)?,
                    expression: row.get(4)?,
                    reading: row.get(5)?,
                    definition_tags: row.get(6)?,
                    score: row.get(7)?,
                    glossary_json: row.get(8)?,
                    sequence: row.get(9)?,
                })
            })?;
            rows.collect::<Result<Vec<_>, _>>()?
        };

        raw_hits.sort_by_cached_key(|h| {
            let rank = compute_match_rank(
                h,
                effective_lemma,
                surface_clean,
                &lemma_hira,
                &surface_hira,
                reading_hira.as_deref(),
            );
            (
                h.dict_priority,
                rank,
                Reverse(h.score),
                h.sequence,
                h.row_id,
            )
        });

        // Deduplicate & merge identical (dictionary_id, expression, reading) entries while keeping
        // dictionary grouping order intact.
        let mut entries: Vec<DictLookupEntry> = Vec::new();
        let mut key_to_idx: HashMap<(String, String, String), usize> = HashMap::new();
        let mut count_per_dict: HashMap<String, usize> = HashMap::new();

        for hit in raw_hits {
            let glosses = decode_glossary_json(&hit.glossary_json);
            if glosses.is_empty() {
                continue;
            }
            let tags: Vec<String> = hit
                .definition_tags
                .split_whitespace()
                .filter(|s| !s.is_empty())
                .map(ToString::to_string)
                .collect();

            let key = (
                hit.dict_id.clone(),
                hit.expression.clone(),
                hit.reading.clone(),
            );
            if let Some(&existing_idx) = key_to_idx.get(&key) {
                let existing = &mut entries[existing_idx];
                for tag in tags {
                    if !existing.tags.contains(&tag) {
                        existing.tags.push(tag);
                    }
                }
                for g in glosses {
                    if !existing.glosses.contains(&g) {
                        existing.glosses.push(g);
                    }
                }
                continue;
            }

            let dict_count = count_per_dict.entry(hit.dict_id.clone()).or_insert(0);
            if *dict_count >= MAX_ENTRIES_PER_DICT {
                continue;
            }
            if entries.len() >= MAX_TOTAL_ENTRIES {
                // Skip new keys, but continue iterating so remaining lower-score rows for
                // already-selected keys in `key_to_idx` still merge their tags and glosses.
                continue;
            }
            *dict_count += 1;

            key_to_idx.insert(key, entries.len());
            entries.push(DictLookupEntry {
                dictionary_id: hit.dict_id,
                dictionary_title: hit.dict_title,
                expression: hit.expression,
                reading: hit.reading,
                tags,
                glosses,
            });
        }

        debug!(
            surface = %surface_clean,
            lemma = %effective_lemma,
            hits = entries.len(),
            elapsed_us = started.elapsed().as_micros() as u64,
            "Completed offline dictionary lookup"
        );

        Ok(DictLookupResult {
            query_surface: surface_clean.to_string(),
            query_lemma: effective_lemma.to_string(),
            entries,
        })
    }
}

struct RawHit {
    dict_id: String,
    dict_title: String,
    dict_priority: i32,
    row_id: i64,
    expression: String,
    reading: String,
    definition_tags: String,
    score: i64,
    glossary_json: String,
    sequence: i64,
}

fn compute_match_rank(
    hit: &RawHit,
    lemma: &str,
    surface: &str,
    lemma_hira: &str,
    surface_hira: &str,
    reading_hira: Option<&str>,
) -> u8 {
    let hit_reading_hira = to_hiragana(&hit.reading);
    let reading_matches = match reading_hira {
        Some(rh) => hit_reading_hira.is_empty() || hit_reading_hira == rh,
        None => true,
    };

    if !lemma.is_empty() && hit.expression == lemma {
        return if reading_matches { 0 } else { 1 };
    }
    if !surface.is_empty() && hit.expression == surface {
        return if reading_matches { 1 } else { 2 };
    }
    let hit_expr_hira = to_hiragana(&hit.expression);
    if (!lemma_hira.is_empty() && hit_expr_hira == lemma_hira)
        || (!surface_hira.is_empty() && hit_expr_hira == surface_hira)
    {
        return 3;
    }
    if (!lemma_hira.is_empty() && hit_reading_hira == lemma_hira)
        || (!surface_hira.is_empty() && hit_reading_hira == surface_hira)
    {
        return 4;
    }
    5
}

fn decode_glossary_json(raw: &str) -> Vec<String> {
    if let Ok(strings) = serde_json::from_str::<Vec<String>>(raw) {
        return strings;
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(raw) {
        return extract_glosses(&val);
    }
    Vec::new()
}

fn configure_write_connection(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(
        "
        PRAGMA auto_vacuum = INCREMENTAL;
        PRAGMA journal_mode = WAL;
        PRAGMA synchronous = NORMAL;
        PRAGMA foreign_keys = ON;
        PRAGMA busy_timeout = 5000;
        ",
    )?;
    Ok(())
}

fn configure_read_connection(conn: &Connection) -> AppResult<()> {
    conn.execute_batch(
        "
        PRAGMA journal_mode = WAL;
        PRAGMA query_only = ON;
        PRAGMA busy_timeout = 5000;
        ",
    )?;
    Ok(())
}

fn init_schema(conn: &mut Connection) -> AppResult<()> {
    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS dict_meta (
            key TEXT PRIMARY KEY NOT NULL,
            value TEXT NOT NULL
        );

        CREATE TABLE IF NOT EXISTS dictionaries (
            id TEXT PRIMARY KEY NOT NULL,
            title TEXT NOT NULL,
            revision TEXT NOT NULL,
            source_type TEXT NOT NULL CHECK (source_type IN ('builtin', 'yomitan')),
            enabled INTEGER NOT NULL DEFAULT 1,
            priority INTEGER NOT NULL DEFAULT 0,
            entry_count INTEGER NOT NULL DEFAULT 0,
            imported_at INTEGER NOT NULL
        );

        CREATE TABLE IF NOT EXISTS dict_terms (
            id INTEGER PRIMARY KEY AUTOINCREMENT,
            dictionary_id TEXT NOT NULL,
            expression TEXT NOT NULL,
            reading TEXT NOT NULL,
            expression_hira TEXT NOT NULL DEFAULT '',
            reading_hira TEXT NOT NULL DEFAULT '',
            definition_tags TEXT NOT NULL DEFAULT '',
            rules TEXT NOT NULL DEFAULT '',
            score INTEGER NOT NULL DEFAULT 0,
            glossary_json TEXT NOT NULL,
            sequence INTEGER NOT NULL DEFAULT 0,
            FOREIGN KEY (dictionary_id) REFERENCES dictionaries(id) ON DELETE CASCADE
        );

        CREATE INDEX IF NOT EXISTS idx_dict_terms_expression ON dict_terms(expression);
        CREATE INDEX IF NOT EXISTS idx_dict_terms_reading ON dict_terms(reading);
        CREATE INDEX IF NOT EXISTS idx_dict_terms_dict_id ON dict_terms(dictionary_id);
        ",
    )?;

    ensure_kana_columns_and_backfill(conn)?;
    conn.execute_batch(
        "
        CREATE INDEX IF NOT EXISTS idx_dict_terms_expression_hira ON dict_terms(expression_hira);
        CREATE INDEX IF NOT EXISTS idx_dict_terms_reading_hira ON dict_terms(reading_hira);
        ",
    )?;
    Ok(())
}

fn ensure_kana_columns_and_backfill(conn: &mut Connection) -> AppResult<()> {
    let mut existing_cols = HashSet::new();
    {
        let mut stmt = conn.prepare("PRAGMA table_info(dict_terms)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        for col in rows {
            existing_cols.insert(col?);
        }
    }
    if !existing_cols.contains("expression_hira") {
        conn.execute(
            "ALTER TABLE dict_terms ADD COLUMN expression_hira TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }
    if !existing_cols.contains("reading_hira") {
        conn.execute(
            "ALTER TABLE dict_terms ADD COLUMN reading_hira TEXT NOT NULL DEFAULT ''",
            [],
        )?;
    }

    let current_ver: Option<String> = conn
        .query_row(
            "SELECT value FROM dict_meta WHERE key = ?1",
            params![KANA_INDEX_META_KEY],
            |row| row.get(0),
        )
        .optional()?;
    if current_ver.as_deref() == Some(KANA_INDEX_VERSION) {
        return Ok(());
    }

    let tx = conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
    let to_update: Vec<(i64, String, String)> = {
        let mut stmt = tx.prepare(
            "SELECT id, expression, reading FROM dict_terms WHERE expression_hira = ''",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((
                row.get::<_, i64>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    if !to_update.is_empty() {
        let mut update_stmt = tx.prepare_cached(
            "UPDATE dict_terms SET expression_hira = ?1, reading_hira = ?2 WHERE id = ?3",
        )?;
        for (id, expr, reading) in to_update {
            let expr_hira = to_hiragana(&expr);
            let read_hira = to_hiragana(&reading);
            update_stmt.execute(params![expr_hira, read_hira, id])?;
        }
    }

    tx.execute(
        "INSERT OR REPLACE INTO dict_meta (key, value) VALUES (?1, ?2)",
        params![KANA_INDEX_META_KEY, KANA_INDEX_VERSION],
    )?;
    tx.commit()?;
    Ok(())
}

fn push_unique_non_empty(list: &mut Vec<String>, value: &str) {
    let trimmed = value.trim();
    if !trimmed.is_empty() && !list.iter().any(|s| s == trimmed) {
        list.push(trimmed.to_string());
    }
}

fn make_placeholders(start_index: usize, count: usize) -> String {
    (start_index..start_index + count)
        .map(|i| format!("?{i}"))
        .collect::<Vec<_>>()
        .join(", ")
}

/// Converts katakana (`ァ`..=`ヶ`) to hiragana (`ぁ`..=`ゖ`) while preserving all other characters.
pub fn to_hiragana(input: &str) -> String {
    input
        .chars()
        .map(|ch| {
            let code = ch as u32;
            if (0x30A1..=0x30F6).contains(&code) {
                char::from_u32(code - 0x60).unwrap_or(ch)
            } else {
                ch
            }
        })
        .collect()
}

fn is_kana_only(input: &str) -> bool {
    !input.is_empty()
        && input.chars().all(|ch| {
            let code = ch as u32;
            (0x3040..=0x309F).contains(&code) || (0x30A0..=0x30FF).contains(&code)
        })
}

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::sync::Mutex;
    use std::time::Instant;

    use tempfile::tempdir;
    use zip::write::SimpleFileOptions;
    use zip::ZipWriter;

    use super::*;

    #[derive(Default)]
    struct RecordingDictSink {
        progress: Mutex<Vec<DictImportProgressEvent>>,
    }

    impl DictionaryEventSink for RecordingDictSink {
        fn on_import_progress(&self, event: DictImportProgressEvent) {
            self.progress.lock().unwrap().push(event);
        }

        fn on_ai_explain_delta(&self, _event: crate::dictionary::AiExplainDeltaEvent) {}
    }

    fn write_sample_yomitan_zip(path: &Path, title: &str, rows_json: &str) {
        let file = std::fs::File::create(path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();

        zip.start_file("index.json", opts).unwrap();
        let index_json = format!(
            r#"{{"title":"{title}","revision":"2026.12","format":3,"sequenced":true}}"#
        );
        zip.write_all(index_json.as_bytes()).unwrap();

        zip.start_file("term_bank_1.json", opts).unwrap();
        zip.write_all(rows_json.as_bytes()).unwrap();
        zip.finish().unwrap();
    }

    #[test]
    fn seeds_builtin_dictionary_and_looks_up_inflected_and_kana_words_fast() {
        let dir = tempdir().unwrap();
        let db = DictDb::open(&dir.path().join("dictionaries.db")).unwrap();

        let dicts = db.list_dictionaries().unwrap();
        assert_eq!(dicts.len(), 1);
        assert_eq!(dicts[0].source_type, "builtin");
        assert!(dicts[0].entry_count > 20_000);

        // Inflected verb: surface="食べなかった", lemma="食べる"
        let started = Instant::now();
        let res = db.lookup("食べなかった", "食べる", Some("たべなかった")).unwrap();
        let elapsed_ms = started.elapsed().as_secs_f64() * 1000.0;
        assert!(elapsed_ms < 50.0, "lookup took {elapsed_ms:.2}ms");
        assert!(!res.entries.is_empty());
        assert_eq!(res.entries[0].expression, "食べる");
        assert!(res.entries[0].glosses.iter().any(|g| g.contains('吃')));

        // Pure kana word: ありがとう
        let kana_res = db.lookup("ありがとう", "ありがとう", Some("ありがとう")).unwrap();
        assert!(!kana_res.entries.is_empty());
        assert!(
            kana_res.entries[0]
                .glosses
                .iter()
                .any(|g| g.contains("谢谢") || g.to_ascii_lowercase().contains("thank"))
        );

        // Re-opening does not duplicate builtin dictionary
        let db2 = DictDb::open(&dir.path().join("dictionaries.db")).unwrap();
        assert_eq!(db2.list_dictionaries().unwrap().len(), 1);
    }

    #[test]
    fn imports_yomitan_reorders_toggles_and_deletes_cleanly() {
        let dir = tempdir().unwrap();
        let db = DictDb::open(&dir.path().join("dictionaries.db")).unwrap();
        let builtin_id = db.list_dictionaries().unwrap()[0].id.clone();

        let zip_path = dir.path().join("custom_ja_zh.zip");
        let bank = r#"[
            ["食べる", "たべる", "v1", "v1", 200, [{"type":"structured-content","content":{"tag":"ol","content":[{"tag":"li","content":"【自定义】品尝、吃掉"}]}}], 1, ""],
            ["ライブ", "ライブ", "n", "", 150, ["演唱会，现场演出"], 2, ""]
        ]"#;
        write_sample_yomitan_zip(&zip_path, "测试日汉词典", bank);

        let sink = RecordingDictSink::default();
        let imported = db.import_yomitan(&zip_path, &sink).unwrap();
        assert_eq!(imported.title, "测试日汉词典");
        assert_eq!(imported.source_type, "yomitan");
        assert_eq!(imported.entry_count, 2);

        let progress_statuses: Vec<String> = sink
            .progress
            .lock()
            .unwrap()
            .iter()
            .map(|p| p.status.clone())
            .collect();
        assert!(progress_statuses.contains(&"starting".to_string()));
        assert!(progress_statuses.contains(&"completed".to_string()));

        // Default order: builtin (priority 0) before imported (priority 1)
        let res1 = db.lookup("食べなかった", "食べる", None).unwrap();
        assert_eq!(res1.entries[0].dictionary_id, builtin_id);
        assert!(res1.entries.iter().any(|e| {
            e.dictionary_id == imported.id
                && e.glosses.iter().any(|g| g.contains("【自定义】品尝、吃掉"))
        }));

        // Reorder: imported dictionary first
        db.reorder(&[imported.id.clone(), builtin_id.clone()])
            .unwrap();
        let res2 = db.lookup("食べる", "食べる", None).unwrap();
        assert_eq!(res2.entries[0].dictionary_id, imported.id);

        // Disable imported dictionary: no longer appears in lookup
        db.set_enabled(&imported.id, false).unwrap();
        let res3 = db.lookup("食べる", "食べる", None).unwrap();
        assert!(res3.entries.iter().all(|e| e.dictionary_id != imported.id));

        // Delete imported dictionary: metadata and terms cleanly removed
        db.delete(&imported.id).unwrap();
        assert_eq!(db.list_dictionaries().unwrap().len(), 1);
        let res4 = db.lookup("ライブ", "ライブ", None).unwrap();
        assert!(res4.entries.iter().all(|e| e.dictionary_id != imported.id));
    }

    #[test]
    fn matches_katakana_entries_by_hiragana_and_kana_only_entries_by_reading() {
        let dir = tempdir().unwrap();
        let db = DictDb::open(&dir.path().join("dictionaries.db")).unwrap();

        let zip_path = dir.path().join("kana_cross.zip");
        let bank = r#"[
            ["ライブ", "ライブ", "n", "", 150, ["演唱会"], 1, ""],
            ["おおきに", "", "int", "", 120, ["多谢（关西腔）"], 2, ""]
        ]"#;
        write_sample_yomitan_zip(&zip_path, "假名交叉测试", bank);
        let sink = RecordingDictSink::default();
        let imported = db.import_yomitan(&zip_path, &sink).unwrap();

        // Lookup katakana entry via hiragana query.
        let res_kata = db.lookup("らいぶ", "らいぶ", None).unwrap();
        assert!(res_kata
            .entries
            .iter()
            .any(|e| e.dictionary_id == imported.id && e.expression == "ライブ"));

        // Lookup pure-kana (empty reading) entry via kanji surface + katakana reading.
        let res_kana = db.lookup("大きに", "大きに", Some("オオキニ")).unwrap();
        assert!(res_kana
            .entries
            .iter()
            .any(|e| e.dictionary_id == imported.id && e.expression == "おおきに"));
    }

    #[test]
    fn rejects_zip_with_multiple_index_json_directories() {
        let dir = tempdir().unwrap();
        let db = DictDb::open(&dir.path().join("dictionaries.db")).unwrap();
        let zip_path = dir.path().join("multi.zip");

        let file = std::fs::File::create(&zip_path).unwrap();
        let mut zip = ZipWriter::new(file);
        let opts = SimpleFileOptions::default();
        zip.start_file("dict_a/index.json", opts).unwrap();
        zip.write_all(br#"{"title":"A","revision":"1","format":3}"#)
            .unwrap();
        zip.start_file("dict_a/term_bank_1.json", opts).unwrap();
        zip.write_all(r#"[["猫","ねこ","", "", 1, ["cat"], 1, ""]]"#.as_bytes())
            .unwrap();
        zip.start_file("dict_b/index.json", opts).unwrap();
        zip.write_all(br#"{"title":"B","revision":"1","format":3}"#)
            .unwrap();
        zip.finish().unwrap();

        let sink = RecordingDictSink::default();
        let err = db.import_yomitan(&zip_path, &sink).unwrap_err();
        assert!(err.to_string().contains("多个词典目录"));
    }
}
