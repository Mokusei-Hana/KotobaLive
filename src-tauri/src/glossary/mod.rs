use std::collections::HashSet;

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::db::{now_unix_ms, Database};
use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GlossaryProfile {
    pub id: String,
    pub name: String,
    pub description: String,
    pub is_active: bool,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GlossaryEntry {
    pub id: String,
    pub profile_id: String,
    pub term: String,
    pub reading: Option<String>,
    pub translation: String,
    pub category: Option<String>,
    pub note: Option<String>,
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CreateGlossaryProfileInput {
    pub name: String,
    #[serde(default)]
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpdateGlossaryProfileInput {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct UpsertGlossaryEntryInput {
    pub id: Option<String>,
    pub profile_id: String,
    pub term: String,
    pub reading: Option<String>,
    pub translation: String,
    pub category: Option<String>,
    pub note: Option<String>,
    #[serde(default = "default_true")]
    pub enabled: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum GlossaryFormat {
    Json,
    Csv,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GlossaryImportResult {
    pub profile: GlossaryProfile,
    pub imported_entries: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GlossaryJsonProfileMeta {
    name: String,
    #[serde(default)]
    description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GlossaryJsonEntry {
    term: String,
    reading: Option<String>,
    translation: String,
    category: Option<String>,
    note: Option<String>,
    #[serde(default = "default_true")]
    enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GlossaryJsonDocument {
    profile: GlossaryJsonProfileMeta,
    entries: Vec<GlossaryJsonEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct GlossaryCsvRow {
    term: String,
    #[serde(default)]
    reading: String,
    translation: String,
    #[serde(default)]
    category: String,
    #[serde(default)]
    note: String,
    #[serde(default = "default_true")]
    enabled: bool,
}

fn default_true() -> bool {
    true
}

fn normalize_opt(value: Option<String>) -> Option<String> {
    value.and_then(|s| {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    })
}

fn normalize_str_opt(value: &str) -> Option<String> {
    let trimmed = value.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn format_entries_for_translation(entries: &[GlossaryEntry]) -> String {
    if entries.is_empty() {
        return String::new();
    }

    let lines: Vec<String> = entries
        .iter()
        .map(|e| match e.note.as_deref() {
            Some(note) if !note.is_empty() => {
                format!("- {} -> {} ({})", e.term, e.translation, note)
            }
            _ => format!("- {} -> {}", e.term, e.translation),
        })
        .collect();

    lines.join("\n")
}

#[derive(Clone)]
pub struct GlossaryStore {
    db: Database,
}

impl GlossaryStore {
    pub fn new(db: Database) -> Self {
        Self { db }
    }

    pub fn list_profiles(&self) -> AppResult<Vec<GlossaryProfile>> {
        self.db.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, name, description, is_active, created_at, updated_at
                 FROM glossary_profiles
                 ORDER BY is_active DESC, updated_at DESC, name ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(GlossaryProfile {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    description: row.get(2)?,
                    is_active: row.get::<_, i64>(3)? != 0,
                    created_at: row.get(4)?,
                    updated_at: row.get(5)?,
                })
            })?;
            let mut profiles = Vec::new();
            for row in rows {
                profiles.push(row?);
            }
            Ok(profiles)
        })
    }

    pub fn get_profile(&self, profile_id: &str) -> AppResult<GlossaryProfile> {
        self.db.with_conn(|conn| {
            conn.query_row(
                "SELECT id, name, description, is_active, created_at, updated_at
                 FROM glossary_profiles
                 WHERE id = ?1",
                params![profile_id],
                |row| {
                    Ok(GlossaryProfile {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        description: row.get(2)?,
                        is_active: row.get::<_, i64>(3)? != 0,
                        created_at: row.get(4)?,
                        updated_at: row.get(5)?,
                    })
                },
            )
            .optional()?
            .ok_or_else(|| AppError::NotFound(format!("glossary profile {profile_id}")))
        })
    }

    pub fn create_profile(&self, name: String, description: String) -> AppResult<GlossaryProfile> {
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(AppError::InvalidInput(
                "profile name cannot be empty".to_string(),
            ));
        }

        let now = now_unix_ms();
        let profile = GlossaryProfile {
            id: Uuid::new_v4().to_string(),
            name,
            description: description.trim().to_string(),
            is_active: false,
            created_at: now,
            updated_at: now,
        };

        self.db.with_conn(|conn| {
            conn.execute(
                "INSERT INTO glossary_profiles (id, name, description, is_active, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 0, ?4, ?5)",
                params![
                    &profile.id,
                    &profile.name,
                    &profile.description,
                    profile.created_at,
                    profile.updated_at
                ],
            )?;
            Ok(profile)
        })
    }

    pub fn update_profile(
        &self,
        id: String,
        name: String,
        description: Option<String>,
    ) -> AppResult<GlossaryProfile> {
        let name = name.trim().to_string();
        if name.is_empty() {
            return Err(AppError::InvalidInput(
                "profile name cannot be empty".to_string(),
            ));
        }
        let now = now_unix_ms();

        self.db.with_conn(|conn| {
            let changed = match description {
                Some(desc) => conn.execute(
                    "UPDATE glossary_profiles SET name = ?1, description = ?2, updated_at = ?3 WHERE id = ?4",
                    params![&name, desc.trim(), now, &id],
                )?,
                None => conn.execute(
                    "UPDATE glossary_profiles SET name = ?1, updated_at = ?2 WHERE id = ?3",
                    params![&name, now, &id],
                )?,
            };
            if changed == 0 {
                return Err(AppError::NotFound(format!("glossary profile {id}")));
            }
            conn.query_row(
                "SELECT id, name, description, is_active, created_at, updated_at
                 FROM glossary_profiles WHERE id = ?1",
                params![&id],
                |row| {
                    Ok(GlossaryProfile {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        description: row.get(2)?,
                        is_active: row.get::<_, i64>(3)? != 0,
                        created_at: row.get(4)?,
                        updated_at: row.get(5)?,
                    })
                },
            )
            .map_err(AppError::from)
        })
    }

    pub fn delete_profile(&self, id: &str) -> AppResult<()> {
        self.db.with_conn(|conn| {
            let changed = conn.execute("DELETE FROM glossary_profiles WHERE id = ?1", params![id])?;
            if changed == 0 {
                return Err(AppError::NotFound(format!("glossary profile {id}")));
            }
            Ok(())
        })
    }

    pub fn set_active_profile(&self, profile_id: Option<String>) -> AppResult<()> {
        self.db.with_conn(|conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "UPDATE glossary_profiles SET is_active = 0 WHERE is_active = 1",
                [],
            )?;
            if let Some(id) = profile_id {
                let changed = tx.execute(
                    "UPDATE glossary_profiles SET is_active = 1, updated_at = ?1 WHERE id = ?2",
                    params![now_unix_ms(), &id],
                )?;
                if changed == 0 {
                    return Err(AppError::NotFound(format!("glossary profile {id}")));
                }
            }
            tx.commit()?;
            Ok(())
        })
    }

    pub fn list_entries(&self, profile_id: &str) -> AppResult<Vec<GlossaryEntry>> {
        self.db.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, profile_id, term, reading, translation, category, note, enabled
                 FROM glossary_entries
                 WHERE profile_id = ?1
                 ORDER BY created_at ASC, rowid ASC",
            )?;
            let rows = stmt.query_map(params![profile_id], |row| {
                Ok(GlossaryEntry {
                    id: row.get(0)?,
                    profile_id: row.get(1)?,
                    term: row.get(2)?,
                    reading: row.get(3)?,
                    translation: row.get(4)?,
                    category: row.get(5)?,
                    note: row.get(6)?,
                    enabled: row.get::<_, i64>(7)? != 0,
                })
            })?;
            let mut entries = Vec::new();
            for row in rows {
                entries.push(row?);
            }
            Ok(entries)
        })
    }

    pub fn upsert_entry(&self, input: UpsertGlossaryEntryInput) -> AppResult<GlossaryEntry> {
        let term = input.term.trim().to_string();
        let translation = input.translation.trim().to_string();
        if term.is_empty() || translation.is_empty() {
            return Err(AppError::InvalidInput(
                "term and translation cannot be empty".to_string(),
            ));
        }

        let reading = normalize_opt(input.reading);
        let category = normalize_opt(input.category);
        let note = normalize_opt(input.note);
        let enabled_int = i64::from(input.enabled);
        let now = now_unix_ms();

        self.db.with_conn(|conn| {
            let entry_id = if let Some(existing_id) = input.id.filter(|s| !s.trim().is_empty()) {
                let updated = conn.execute(
                    "UPDATE glossary_entries
                     SET profile_id = ?1, term = ?2, reading = ?3, translation = ?4,
                         category = ?5, note = ?6, enabled = ?7, updated_at = ?8
                     WHERE id = ?9",
                    params![
                        &input.profile_id,
                        &term,
                        &reading,
                        &translation,
                        &category,
                        &note,
                        enabled_int,
                        now,
                        &existing_id
                    ],
                )?;
                if updated == 0 {
                    conn.execute(
                        "INSERT INTO glossary_entries
                         (id, profile_id, term, reading, translation, category, note, enabled, created_at, updated_at)
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                        params![
                            &existing_id,
                            &input.profile_id,
                            &term,
                            &reading,
                            &translation,
                            &category,
                            &note,
                            enabled_int,
                            now,
                            now
                        ],
                    )?;
                }
                existing_id
            } else {
                let new_id = Uuid::new_v4().to_string();
                conn.execute(
                    "INSERT INTO glossary_entries
                     (id, profile_id, term, reading, translation, category, note, enabled, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        &new_id,
                        &input.profile_id,
                        &term,
                        &reading,
                        &translation,
                        &category,
                        &note,
                        enabled_int,
                        now,
                        now
                    ],
                )?;
                new_id
            };

            Ok(GlossaryEntry {
                id: entry_id,
                profile_id: input.profile_id,
                term,
                reading,
                translation,
                category,
                note,
                enabled: input.enabled,
            })
        })
    }

    pub fn delete_entry(&self, id: &str) -> AppResult<()> {
        self.db.with_conn(|conn| {
            let changed = conn.execute("DELETE FROM glossary_entries WHERE id = ?1", params![id])?;
            if changed == 0 {
                return Err(AppError::NotFound(format!("glossary entry {id}")));
            }
            Ok(())
        })
    }

    pub fn get_active_entries(&self) -> AppResult<Vec<GlossaryEntry>> {
        self.db.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT e.id, e.profile_id, e.term, e.reading, e.translation, e.category, e.note, e.enabled
                 FROM glossary_entries e
                 INNER JOIN glossary_profiles p ON p.id = e.profile_id
                 WHERE p.is_active = 1 AND e.enabled = 1
                 ORDER BY e.created_at ASC, e.rowid ASC",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(GlossaryEntry {
                    id: row.get(0)?,
                    profile_id: row.get(1)?,
                    term: row.get(2)?,
                    reading: row.get(3)?,
                    translation: row.get(4)?,
                    category: row.get(5)?,
                    note: row.get(6)?,
                    enabled: row.get::<_, i64>(7)? != 0,
                })
            })?;
            let mut entries = Vec::new();
            for row in rows {
                entries.push(row?);
            }
            Ok(entries)
        })
    }

    pub fn format_for_whisper_prompt(&self, max_chars: usize) -> AppResult<String> {
        if max_chars == 0 {
            return Ok(String::new());
        }
        let entries = self.get_active_entries()?;
        if entries.is_empty() {
            return Ok(String::new());
        }

        let mut parts: Vec<String> = Vec::new();
        let mut current_len = 0usize;
        let sep_len = '、'.len_utf8().min(1); // 1 Unicode char

        for entry in entries {
            let candidate = match entry.reading.as_deref() {
                Some(reading) if !reading.is_empty() && reading != entry.term => {
                    format!("{}（{}）", entry.term, reading)
                }
                _ => entry.term.clone(),
            };
            let cand_chars = candidate.chars().count();
            let extra = if parts.is_empty() {
                cand_chars
            } else {
                sep_len + cand_chars
            };
            if current_len + extra > max_chars {
                // If term+reading doesn't fit, try plain term before stopping
                let term_chars = entry.term.chars().count();
                let term_extra = if parts.is_empty() {
                    term_chars
                } else {
                    sep_len + term_chars
                };
                if current_len + term_extra <= max_chars {
                    parts.push(entry.term);
                    current_len += term_extra;
                    continue;
                }
                break;
            }
            parts.push(candidate);
            current_len += extra;
        }

        Ok(parts.join("、"))
    }

    pub fn extract_asr_keyterms(&self, max_count: usize) -> AppResult<Vec<String>> {
        if max_count == 0 {
            return Ok(Vec::new());
        }
        let entries = self.get_active_entries()?;
        let mut seen = HashSet::new();
        let mut out = Vec::new();

        for entry in entries {
            let term = entry.term.trim();
            if term.is_empty() || !seen.insert(term.to_string()) {
                continue;
            }
            out.push(term.to_string());
            if out.len() >= max_count {
                break;
            }
        }
        Ok(out)
    }

    pub fn format_for_translation_prompt(&self) -> AppResult<String> {
        let entries = self.get_active_entries()?;
        Ok(format_entries_for_translation(&entries))
    }

    fn load_profile_snapshot(
        &self,
        profile_id: &str,
        enabled_only: bool,
    ) -> AppResult<Option<(GlossaryProfile, Vec<GlossaryEntry>)>> {
        self.db.with_conn(|conn| {
            let tx = conn.transaction()?;
            let profile = tx
                .query_row(
                    "SELECT id, name, description, is_active, created_at, updated_at
                     FROM glossary_profiles
                     WHERE id = ?1",
                    params![profile_id],
                    |row| {
                        Ok(GlossaryProfile {
                            id: row.get(0)?,
                            name: row.get(1)?,
                            description: row.get(2)?,
                            is_active: row.get::<_, i64>(3)? != 0,
                            created_at: row.get(4)?,
                            updated_at: row.get(5)?,
                        })
                    },
                )
                .optional()?;

            let Some(profile) = profile else {
                return Ok(None);
            };

            let sql = if enabled_only {
                "SELECT id, profile_id, term, reading, translation, category, note, enabled
                 FROM glossary_entries
                 WHERE profile_id = ?1 AND enabled = 1
                 ORDER BY created_at ASC, rowid ASC"
            } else {
                "SELECT id, profile_id, term, reading, translation, category, note, enabled
                 FROM glossary_entries
                 WHERE profile_id = ?1
                 ORDER BY created_at ASC, rowid ASC"
            };
            let mut stmt = tx.prepare(sql)?;
            let rows = stmt.query_map(params![profile_id], |row| {
                Ok(GlossaryEntry {
                    id: row.get(0)?,
                    profile_id: row.get(1)?,
                    term: row.get(2)?,
                    reading: row.get(3)?,
                    translation: row.get(4)?,
                    category: row.get(5)?,
                    note: row.get(6)?,
                    enabled: row.get::<_, i64>(7)? != 0,
                })
            })?;
            let mut entries = Vec::new();
            for row in rows {
                entries.push(row?);
            }
            drop(stmt);
            tx.commit()?;
            Ok(Some((profile, entries)))
        })
    }

    /// Formats enabled entries of a specific glossary profile for translation prompts.
    /// Returns `Ok(None)` if the referenced `profile_id` does not exist so callers can fall back.
    pub fn format_profile_for_translation_prompt(
        &self,
        profile_id: &str,
    ) -> AppResult<Option<String>> {
        let Some((_, entries)) = self.load_profile_snapshot(profile_id, true)? else {
            return Ok(None);
        };
        Ok(Some(format_entries_for_translation(&entries)))
    }

    pub fn export_profile_json(&self, profile_id: &str) -> AppResult<String> {
        let (profile, entries) = self
            .load_profile_snapshot(profile_id, false)?
            .ok_or_else(|| AppError::NotFound(format!("glossary profile {profile_id}")))?;
        let doc = GlossaryJsonDocument {
            profile: GlossaryJsonProfileMeta {
                name: profile.name,
                description: profile.description,
            },
            entries: entries
                .into_iter()
                .map(|e| GlossaryJsonEntry {
                    term: e.term,
                    reading: e.reading,
                    translation: e.translation,
                    category: e.category,
                    note: e.note,
                    enabled: e.enabled,
                })
                .collect(),
        };
        Ok(serde_json::to_string_pretty(&doc)?)
    }

    pub fn import_profile_json(&self, payload: &str) -> AppResult<GlossaryImportResult> {
        let doc: GlossaryJsonDocument = serde_json::from_str(payload)?;
        let name = doc.profile.name.trim().to_string();
        if name.is_empty() {
            return Err(AppError::InvalidInput(
                "imported profile name cannot be empty".to_string(),
            ));
        }

        let now = now_unix_ms();
        let profile = GlossaryProfile {
            id: Uuid::new_v4().to_string(),
            name,
            description: doc.profile.description.trim().to_string(),
            is_active: false,
            created_at: now,
            updated_at: now,
        };

        let mut imported_entries = 0usize;
        self.db.with_conn(|conn| {
            let tx = conn.transaction()?;
            tx.execute(
                "INSERT INTO glossary_profiles (id, name, description, is_active, created_at, updated_at)
                 VALUES (?1, ?2, ?3, 0, ?4, ?5)",
                params![
                    &profile.id,
                    &profile.name,
                    &profile.description,
                    profile.created_at,
                    profile.updated_at
                ],
            )?;

            for entry in doc.entries {
                let term = entry.term.trim();
                let translation = entry.translation.trim();
                if term.is_empty() || translation.is_empty() {
                    continue;
                }
                let reading = normalize_opt(entry.reading);
                let category = normalize_opt(entry.category);
                let note = normalize_opt(entry.note);
                tx.execute(
                    "INSERT INTO glossary_entries
                     (id, profile_id, term, reading, translation, category, note, enabled, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        Uuid::new_v4().to_string(),
                        &profile.id,
                        term,
                        reading,
                        translation,
                        category,
                        note,
                        i64::from(entry.enabled),
                        now,
                        now
                    ],
                )?;
                imported_entries += 1;
            }
            tx.commit()?;
            Ok(GlossaryImportResult {
                profile,
                imported_entries,
            })
        })
    }

    pub fn export_profile_csv(&self, profile_id: &str) -> AppResult<String> {
        let (_, entries) = self
            .load_profile_snapshot(profile_id, false)?
            .ok_or_else(|| AppError::NotFound(format!("glossary profile {profile_id}")))?;

        let mut writer = csv::Writer::from_writer(Vec::new());
        for e in entries {
            writer.serialize(GlossaryCsvRow {
                term: e.term,
                reading: e.reading.unwrap_or_default(),
                translation: e.translation,
                category: e.category.unwrap_or_default(),
                note: e.note.unwrap_or_default(),
                enabled: e.enabled,
            })?;
        }
        let bytes = writer
            .into_inner()
            .map_err(|err| AppError::Internal(err.to_string()))?;
        String::from_utf8(bytes).map_err(|err| AppError::Internal(err.to_string()))
    }

    pub fn import_profile_csv(
        &self,
        profile_id: &str,
        csv_text: &str,
    ) -> AppResult<GlossaryImportResult> {
        self.import_profile_csv_or_create(Some(profile_id), "", "", csv_text)
    }

    /// Parses CSV before opening a write transaction so invalid CSV input never leaves
    /// behind an orphan newly-created profile.
    pub fn import_profile_csv_or_create(
        &self,
        profile_id: Option<&str>,
        default_name: &str,
        default_description: &str,
        csv_text: &str,
    ) -> AppResult<GlossaryImportResult> {
        let cleaned = csv_text.trim_start_matches('\u{feff}');
        let mut reader = csv::ReaderBuilder::new()
            .flexible(true)
            .from_reader(cleaned.as_bytes());

        let mut rows = Vec::new();
        for record in reader.deserialize::<GlossaryCsvRow>() {
            rows.push(record?);
        }

        let target_profile_id = profile_id
            .map(str::trim)
            .filter(|id| !id.is_empty());

        let now = now_unix_ms();
        let mut imported_entries = 0usize;
        self.db.with_conn(|conn| {
            let tx = conn.transaction()?;
            let profile = match target_profile_id {
                Some(id) => tx
                    .query_row(
                        "SELECT id, name, description, is_active, created_at, updated_at
                         FROM glossary_profiles
                         WHERE id = ?1",
                        params![id],
                        |row| {
                            Ok(GlossaryProfile {
                                id: row.get(0)?,
                                name: row.get(1)?,
                                description: row.get(2)?,
                                is_active: row.get::<_, i64>(3)? != 0,
                                created_at: row.get(4)?,
                                updated_at: row.get(5)?,
                            })
                        },
                    )
                    .optional()?
                    .ok_or_else(|| AppError::NotFound(format!("glossary profile {id}")))?,
                None => {
                    let name = default_name.trim().to_string();
                    if name.is_empty() {
                        return Err(AppError::InvalidInput(
                            "profile name cannot be empty".to_string(),
                        ));
                    }
                    let created = GlossaryProfile {
                        id: Uuid::new_v4().to_string(),
                        name,
                        description: default_description.trim().to_string(),
                        is_active: false,
                        created_at: now,
                        updated_at: now,
                    };
                    tx.execute(
                        "INSERT INTO glossary_profiles (id, name, description, is_active, created_at, updated_at)
                         VALUES (?1, ?2, ?3, 0, ?4, ?5)",
                        params![
                            &created.id,
                            &created.name,
                            &created.description,
                            created.created_at,
                            created.updated_at
                        ],
                    )?;
                    created
                }
            };

            for row in rows {
                let term = row.term.trim();
                let translation = row.translation.trim();
                if term.is_empty() || translation.is_empty() {
                    continue;
                }
                tx.execute(
                    "INSERT INTO glossary_entries
                     (id, profile_id, term, reading, translation, category, note, enabled, created_at, updated_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    params![
                        Uuid::new_v4().to_string(),
                        &profile.id,
                        term,
                        normalize_str_opt(&row.reading),
                        translation,
                        normalize_str_opt(&row.category),
                        normalize_str_opt(&row.note),
                        i64::from(row.enabled),
                        now,
                        now
                    ],
                )?;
                imported_entries += 1;
            }
            tx.commit()?;
            Ok(GlossaryImportResult {
                profile,
                imported_entries,
            })
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_store() -> GlossaryStore {
        let db = Database::open_in_memory().expect("open in-memory db");
        GlossaryStore::new(db)
    }

    #[test]
    fn active_profile_and_formatters_filter_enabled_entries() {
        let store = test_store();
        let game = store
            .create_profile("游戏A".to_string(), "RPG 角色术语".to_string())
            .expect("create game profile");
        let vtuber = store
            .create_profile("主播B".to_string(), "直播常用词".to_string())
            .expect("create vtuber profile");

        store
            .upsert_entry(UpsertGlossaryEntryInput {
                id: None,
                profile_id: game.id.clone(),
                term: "星街すいせい".to_string(),
                reading: Some("ほしまちすいせい".to_string()),
                translation: "星街彗星".to_string(),
                category: Some("person".to_string()),
                note: Some("VTuber".to_string()),
                enabled: true,
            })
            .expect("add entry 1");

        let disabled = store
            .upsert_entry(UpsertGlossaryEntryInput {
                id: None,
                profile_id: game.id.clone(),
                term: "無効用語".to_string(),
                reading: None,
                translation: "禁用词".to_string(),
                category: None,
                note: None,
                enabled: false,
            })
            .expect("add disabled entry");

        store
            .upsert_entry(UpsertGlossaryEntryInput {
                id: None,
                profile_id: vtuber.id.clone(),
                term: "ぺこら".to_string(),
                reading: None,
                translation: "佩克拉".to_string(),
                category: Some("person".to_string()),
                note: None,
                enabled: true,
            })
            .expect("add vtuber entry");

        // No active profile yet
        assert!(store.get_active_entries().expect("active").is_empty());

        // Activate game profile
        store
            .set_active_profile(Some(game.id.clone()))
            .expect("activate game");
        let active = store.get_active_entries().expect("active entries");
        assert_eq!(active.len(), 1);
        assert_eq!(active[0].term, "星街すいせい");

        let whisper_prompt = store
            .format_for_whisper_prompt(180)
            .expect("whisper prompt");
        assert!(whisper_prompt.contains("星街すいせい（ほしまちすいせい）"));
        assert!(!whisper_prompt.contains("無効用語"));

        let keyterms = store.extract_asr_keyterms(10).expect("keyterms");
        assert_eq!(keyterms, vec!["星街すいせい".to_string()]);

        let trans_prompt = store
            .format_for_translation_prompt()
            .expect("translation prompt");
        assert_eq!(trans_prompt, "- 星街すいせい -> 星街彗星 (VTuber)");

        // Switch active profile to vtuber
        store
            .set_active_profile(Some(vtuber.id.clone()))
            .expect("activate vtuber");
        assert_eq!(
            store.extract_asr_keyterms(10).expect("vtuber keyterms"),
            vec!["ぺこら".to_string()]
        );

        // Delete disabled entry & clear active profile
        store.delete_entry(&disabled.id).expect("delete entry");
        store.set_active_profile(None).expect("clear active");
        assert!(store.get_active_entries().expect("empty active").is_empty());
    }

    #[test]
    fn json_and_csv_export_import_roundtrip() {
        let store = test_store();
        let src = store
            .create_profile("Hololive".to_string(), "常用名".to_string())
            .expect("create src");

        store
            .upsert_entry(UpsertGlossaryEntryInput {
                id: None,
                profile_id: src.id.clone(),
                term: "星街すいせい".to_string(),
                reading: Some("ほしまちすいせい".to_string()),
                translation: "星街彗星".to_string(),
                category: Some("person".to_string()),
                note: Some("歌姬".to_string()),
                enabled: true,
            })
            .expect("insert 1");
        store
            .upsert_entry(UpsertGlossaryEntryInput {
                id: None,
                profile_id: src.id.clone(),
                term: "てぇてぇ".to_string(),
                reading: None,
                translation: "尊死了".to_string(),
                category: Some("slang".to_string()),
                note: None,
                enabled: false,
            })
            .expect("insert 2");

        // JSON roundtrip
        let json_payload = store.export_profile_json(&src.id).expect("export json");
        let imported_json = store
            .import_profile_json(&json_payload)
            .expect("import json");
        assert_eq!(imported_json.profile.name, "Hololive");
        assert_eq!(imported_json.imported_entries, 2);
        let json_entries = store
            .list_entries(&imported_json.profile.id)
            .expect("list json entries");
        assert_eq!(json_entries.len(), 2);
        assert_eq!(json_entries[0].term, "星街すいせい");
        assert!(!json_entries[1].enabled);

        // CSV roundtrip into a new profile
        let csv_payload = store.export_profile_csv(&src.id).expect("export csv");
        let dst = store
            .create_profile("CSV导入目标".to_string(), String::new())
            .expect("create dst");
        let imported_csv = store
            .import_profile_csv(&dst.id, &csv_payload)
            .expect("import csv");
        assert_eq!(imported_csv.imported_entries, 2);
        let csv_entries = store.list_entries(&dst.id).expect("list csv entries");
        assert_eq!(csv_entries.len(), 2);
        assert_eq!(csv_entries[0].translation, "星街彗星");
        assert!(!csv_entries[1].enabled);

        // Renaming without description preserves existing description
        let renamed = store
            .update_profile(src.id.clone(), "Hololive JP".to_string(), None)
            .expect("rename without clearing description");
        assert_eq!(renamed.name, "Hololive JP");
        assert_eq!(renamed.description, "常用名");

        // Invalid CSV import without profile_id leaves no orphan profile
        let before_count = store.list_profiles().expect("list profiles").len();
        let bad_csv = "term,translation,enabled\nテスト,测试,not_a_bool\n";
        assert!(store
            .import_profile_csv_or_create(None, "ShouldNotExist", "", bad_csv)
            .is_err());
        assert_eq!(
            store.list_profiles().expect("list profiles after error").len(),
            before_count
        );
    }
}
