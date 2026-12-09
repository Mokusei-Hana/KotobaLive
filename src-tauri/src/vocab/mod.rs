pub mod anki;
pub mod exporter;
pub mod models;
pub mod repository;
pub mod scheduler;

use std::collections::HashSet;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use tracing::warn;

use crate::db::{now_unix_ms, Database};
use crate::error::{AppError, AppResult};
use crate::paths::AppPaths;
use crate::storage::{
    encode_base64, resolve_managed_audio_path, transcode_clip_to_pcm16_wav, AudioClipData,
    PromotedVocabClip, StorageService, VOCAB_AUDIO_PREFIX,
};

pub use models::{
    AnkiConnectInfo, AnkiFieldMapping, AnkiPushItemResult, AnkiPushOptions, AnkiPushResult,
    CreateVocabInput, DuplicateStrategy, ExportTsvResult, ReviewIntervalPreviews, ReviewLogRecord,
    ReviewQueueItem, ReviewQueueResponse, ReviewRating, ReviewRatingPreview, UpdateVocabInput,
    VocabItem, VocabListFilter, VocabState, VocabStats, DEFAULT_ANKI_CONNECT_ENDPOINT,
    MASTERED_STABILITY_DAYS,
};

use scheduler::{start_of_local_day_ms_for, FsrsScheduler};

/// Vocabulary book, open-source FSRS flashcard scheduler (`rs-fsrs`), AnkiConnect JSON-RPC v6
/// publisher, and UTF-8 TSV exporter (`T12`).
pub struct VocabService {
    db: Database,
    paths: AppPaths,
    storage: Arc<StorageService>,
    scheduler: FsrsScheduler,
    http: reqwest::Client,
    /// Serializes `vocab_audio/` creation, DB reference commits, rollback, and unreferenced deletion
    /// so concurrent add/delete operations can never delete a shared permanent audio clip in use.
    audio_lifecycle_lock: Mutex<()>,
    /// Serializes AnkiConnect batch pushes so concurrent invocations cannot double-create notes.
    anki_push_lock: tokio::sync::Mutex<()>,
}

impl VocabService {
    pub fn new(db: Database, paths: AppPaths, storage: Arc<StorageService>) -> Self {
        let http = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(4))
            .timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            db,
            paths,
            storage,
            scheduler: FsrsScheduler::new(),
            http,
            audio_lifecycle_lock: Mutex::new(()),
            anki_push_lock: tokio::sync::Mutex::new(()),
        }
    }

    /// Adds a vocabulary item. If `source_utterance_id` is supplied, promotes its audio clip
    /// into permanent `vocab_audio/` storage so cache eviction never deletes it.
    pub fn add(&self, input: CreateVocabInput) -> AppResult<VocabItem> {
        self.add_at(input, now_unix_ms())
    }

    pub(crate) fn add_at(&self, input: CreateVocabInput, now_ms: i64) -> AppResult<VocabItem> {
        let lemma = input.lemma.trim();
        if lemma.is_empty() {
            return Err(AppError::InvalidInput("lemma must not be empty".to_string()));
        }

        let _audio_guard = self
            .audio_lifecycle_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let promoted_clip = self.resolve_audio_for_add(&input)?;
        let audio_rel_path = promoted_clip.as_ref().map(|c| c.relative_path.clone());

        match repository::upsert_vocab_tx(&self.db, &input, audio_rel_path, now_ms) {
            Ok((saved, replaced_audio)) => {
                if let Some(old_path) = replaced_audio {
                    self.cleanup_unreferenced_vocab_audio_locked(&old_path);
                }
                Ok(saved)
            }
            Err(err) => {
                if let Some(clip) = promoted_clip {
                    if clip.newly_created {
                        self.cleanup_unreferenced_vocab_audio_locked(&clip.relative_path);
                    }
                }
                Err(err)
            }
        }
    }

    pub fn list(&self, filter: VocabListFilter) -> AppResult<Vec<VocabItem>> {
        repository::list_vocab(&self.db, &filter, now_unix_ms())
    }

    pub fn list_matching_ids(&self, filter: VocabListFilter) -> AppResult<Vec<String>> {
        repository::list_matching_vocab_ids(&self.db, &filter, now_unix_ms())
    }

    pub fn list_tags(&self) -> AppResult<Vec<String>> {
        repository::list_all_tags(&self.db)
    }

    pub fn get(&self, id: &str) -> AppResult<Option<VocabItem>> {
        repository::get_vocab(&self.db, id)
    }

    pub fn update(&self, id: &str, patch: UpdateVocabInput) -> AppResult<VocabItem> {
        repository::update_vocab(&self.db, id, &patch, now_unix_ms())
    }

    /// Deletes a vocabulary item and removes its permanent `vocab_audio/` file only when no
    /// other vocabulary item references that same path.
    pub fn delete(&self, id: &str) -> AppResult<()> {
        let _audio_guard = self
            .audio_lifecycle_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let removed_audio = repository::delete_vocab(&self.db, id)?;
        if let Some(rel_path) = removed_audio {
            self.cleanup_unreferenced_vocab_audio_locked(&rel_path);
        }
        Ok(())
    }

    pub fn exists(&self, lemma: &str) -> AppResult<Option<VocabItem>> {
        repository::find_by_lemma(&self.db, lemma)
    }

    /// Reuses `StorageService`'s native Windows audio playback channel for permanent vocab clips.
    pub fn play_vocab_audio(&self, vocab_id: &str) -> AppResult<()> {
        let rel_path = self.require_vocab_audio_path(vocab_id)?;
        self.storage.play_audio_file(&rel_path)
    }

    pub fn stop_vocab_audio(&self) -> AppResult<()> {
        self.storage.stop_audio_clip()
    }

    /// Reuses `StorageService`'s WAV transcoder to return WebAudio-compatible Base64 PCM16 WAV.
    pub fn read_vocab_audio(&self, vocab_id: &str) -> AppResult<AudioClipData> {
        let rel_path = self.require_vocab_audio_path(vocab_id)?;
        let mut data = self.storage.read_audio_file(&rel_path)?;
        data.clip_id = vocab_id.to_string();
        Ok(data)
    }

    /// Returns due flashcards (`due_at <= now`) with 4-rating FSRS interval previews and summary stats.
    pub fn get_review_queue(&self, limit: u32) -> AppResult<ReviewQueueResponse> {
        let now_ms = now_unix_ms();
        let today_start_ms = start_of_local_day_ms_for(now_ms);
        self.get_review_queue_at(limit, now_ms, today_start_ms)
    }

    pub(crate) fn get_review_queue_at(
        &self,
        limit: u32,
        now_ms: i64,
        today_start_ms: i64,
    ) -> AppResult<ReviewQueueResponse> {
        let due_items = repository::get_due_vocab(&self.db, now_ms, limit)?;
        let items = due_items
            .into_iter()
            .map(|item| {
                let previews = self.scheduler.preview_item(&item, now_ms);
                ReviewQueueItem { item, previews }
            })
            .collect();
        let stats = repository::get_stats(&self.db, now_ms, today_start_ms)?;
        Ok(ReviewQueueResponse { items, stats })
    }

    /// Applies an FSRS review rating, atomically reading the latest card, computing the transition,
    /// updating `vocab_items`, and inserting a `review_logs` entry within a single write transaction.
    pub fn submit_review(&self, vocab_id: &str, rating: ReviewRating) -> AppResult<VocabItem> {
        self.submit_review_at(vocab_id, rating, now_unix_ms())
    }

    pub(crate) fn submit_review_at(
        &self,
        vocab_id: &str,
        rating: ReviewRating,
        now_ms: i64,
    ) -> AppResult<VocabItem> {
        repository::submit_review_tx(&self.db, vocab_id, |existing| {
            self.scheduler.schedule_review(existing, rating, now_ms)
        })
    }

    pub fn get_stats(&self) -> AppResult<VocabStats> {
        let now_ms = now_unix_ms();
        let today_start_ms = start_of_local_day_ms_for(now_ms);
        self.get_stats_at(now_ms, today_start_ms)
    }

    pub(crate) fn get_stats_at(&self, now_ms: i64, today_start_ms: i64) -> AppResult<VocabStats> {
        repository::get_stats(&self.db, now_ms, today_start_ms)
    }

    pub fn list_review_logs(&self, vocab_id: &str) -> AppResult<Vec<ReviewLogRecord>> {
        repository::list_review_logs(&self.db, vocab_id)
    }

    pub async fn anki_test_connection(&self, endpoint: Option<&str>) -> AppResult<AnkiConnectInfo> {
        anki::test_connection(&self.http, endpoint).await
    }

    pub async fn anki_get_model_fields(
        &self,
        endpoint: Option<&str>,
        model_name: &str,
    ) -> AppResult<Vec<String>> {
        anki::get_model_fields(&self.http, endpoint, model_name).await
    }

    /// Pushes one or more vocabulary items to Anki via AnkiConnect JSON-RPC v6.
    /// Serializes concurrent push calls, deduplicates input IDs, offloads SQLite/FS/audio transcoding
    /// onto blocking threads, uploads via `storeMediaFile`, creates notes via `addNote`, and persists
    /// returned `anki_note_id` without aborting the batch on partial writeback errors.
    pub async fn anki_push_vocab(
        &self,
        vocab_ids: &[String],
        options: &AnkiPushOptions,
    ) -> AppResult<AnkiPushResult> {
        let endpoint = anki::normalize_endpoint(Some(&options.endpoint))?;
        let deck_name = options.deck_name.trim();
        let model_name = options.model_name.trim();
        if deck_name.is_empty() {
            return Err(AppError::InvalidInput(
                "请先选择目标 Anki 牌组（deck_name 不能为空）。".to_string(),
            ));
        }
        if model_name.is_empty() {
            return Err(AppError::InvalidInput(
                "请先选择 Anki 笔记模板（model_name 不能为空）。".to_string(),
            ));
        }

        let mut summary = AnkiPushResult::default();
        if vocab_ids.is_empty() {
            return Ok(summary);
        }

        // Preserve input order while deduplicating repeated IDs in the same request.
        let mut seen = HashSet::with_capacity(vocab_ids.len());
        let unique_ids: Vec<String> = vocab_ids
            .iter()
            .filter(|id| seen.insert((*id).clone()))
            .cloned()
            .collect();

        let _push_guard = self.anki_push_lock.lock().await;

        let wants_audio = options.include_audio
            && options
                .field_mapping
                .audio
                .as_deref()
                .is_some_and(|s| !s.trim().is_empty());

        for vocab_id in unique_ids {
            let db_for_get = self.db.clone();
            let id_for_get = vocab_id.clone();
            let item_opt = tokio::task::spawn_blocking(move || {
                repository::get_vocab(&db_for_get, &id_for_get)
            })
            .await
            .map_err(|err| AppError::Internal(format!("vocab lookup task failed: {err}")))??;

            let Some(item) = item_opt else {
                summary.failed_count += 1;
                summary.results.push(AnkiPushItemResult {
                    vocab_id,
                    lemma: String::new(),
                    anki_note_id: None,
                    skipped: false,
                    uploaded_audio: None,
                    error: Some("未找到生词记录".to_string()),
                });
                continue;
            };

            if item.anki_note_id.is_some() && !options.allow_duplicate {
                summary.skipped_count += 1;
                summary.results.push(AnkiPushItemResult {
                    vocab_id: item.id.clone(),
                    lemma: item.lemma.clone(),
                    anki_note_id: item.anki_note_id,
                    skipped: true,
                    uploaded_audio: None,
                    error: None,
                });
                continue;
            }

            let mut uploaded_audio: Option<String> = None;
            if wants_audio {
                if let Some(rel_path) = item.audio_path.as_deref() {
                    match self.upload_vocab_audio_to_anki(&endpoint, &item.id, rel_path).await {
                        Ok(filename) => uploaded_audio = Some(filename),
                        Err(err) => {
                            summary.failed_count += 1;
                            summary.results.push(AnkiPushItemResult {
                                vocab_id: item.id.clone(),
                                lemma: item.lemma.clone(),
                                anki_note_id: None,
                                skipped: false,
                                uploaded_audio: None,
                                error: Some(err.to_string()),
                            });
                            continue;
                        }
                    }
                }
            }

            let fields = anki::build_note_fields(
                &item,
                &options.field_mapping,
                uploaded_audio.as_deref(),
            );
            if fields.is_empty() {
                summary.failed_count += 1;
                summary.results.push(AnkiPushItemResult {
                    vocab_id: item.id.clone(),
                    lemma: item.lemma.clone(),
                    anki_note_id: None,
                    skipped: false,
                    uploaded_audio,
                    error: Some("字段映射为空，请至少映射一个 Anki 笔记字段。".to_string()),
                });
                continue;
            }

            let tags = anki::build_anki_tags(&item.tags, &options.extra_tags);
            match anki::add_note(
                &self.http,
                &endpoint,
                deck_name,
                model_name,
                fields,
                tags,
                options.allow_duplicate,
            )
            .await
            {
                Ok(note_id) => {
                    let db_for_save = self.db.clone();
                    let id_for_save = item.id.clone();
                    let save_ts = now_unix_ms();
                    let persist_res = tokio::task::spawn_blocking(move || {
                        repository::set_anki_note_id(&db_for_save, &id_for_save, note_id, save_ts)
                    })
                    .await
                    .map_err(|err| {
                        AppError::Internal(format!("anki note id writeback task failed: {err}"))
                    })
                    .and_then(|inner| inner);

                    match persist_res {
                        Ok(()) => {
                            summary.pushed_count += 1;
                            summary.results.push(AnkiPushItemResult {
                                vocab_id: item.id.clone(),
                                lemma: item.lemma.clone(),
                                anki_note_id: Some(note_id),
                                skipped: false,
                                uploaded_audio,
                                error: None,
                            });
                        }
                        Err(err) => {
                            summary.failed_count += 1;
                            summary.results.push(AnkiPushItemResult {
                                vocab_id: item.id.clone(),
                                lemma: item.lemma.clone(),
                                anki_note_id: Some(note_id),
                                skipped: false,
                                uploaded_audio,
                                error: Some(format!(
                                    "Anki 笔记已创建（ID: {note_id}），但本地回写同步状态失败：{err}"
                                )),
                            });
                        }
                    }
                }
                Err(err) => {
                    summary.failed_count += 1;
                    summary.results.push(AnkiPushItemResult {
                        vocab_id: item.id.clone(),
                        lemma: item.lemma.clone(),
                        anki_note_id: None,
                        skipped: false,
                        uploaded_audio,
                        error: Some(err.to_string()),
                    });
                }
            }
        }

        Ok(summary)
    }

    pub fn export_tsv(
        &self,
        output_path: &Path,
        filter: Option<VocabListFilter>,
    ) -> AppResult<ExportTsvResult> {
        let items = repository::list_all_matching_vocab(&self.db, filter.as_ref(), now_unix_ms())?;
        exporter::export_vocab_to_tsv(&items, output_path)
    }

    fn resolve_audio_for_add(&self, input: &CreateVocabInput) -> AppResult<Option<PromotedVocabClip>> {
        let mut promote_err: Option<AppError> = None;

        if let Some(uid) = input
            .source_utterance_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            match self.storage.promote_clip_to_vocab_detailed(uid) {
                Ok(Some(promoted)) => return Ok(Some(promoted)),
                Ok(None) => {}
                Err(err) => {
                    warn!(utterance_id = %uid, error = %err, "Failed to promote utterance clip to vocab_audio");
                    promote_err = Some(err);
                }
            }
        }

        if let Some(rel) = input
            .audio_path
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(canonical_rel) = self.canonicalize_existing_vocab_audio(rel)? {
                return Ok(Some(PromotedVocabClip {
                    relative_path: canonical_rel,
                    newly_created: false,
                }));
            }
        }

        if let Some(err) = promote_err {
            return Err(err);
        }

        Ok(None)
    }

    /// Normalizes a caller-supplied `vocab_audio/...` relative path against canonicalized
    /// `vocab_audio_dir` so repeated slashes or Windows case variants collapse to one DB key.
    fn canonicalize_existing_vocab_audio(&self, raw_rel: &str) -> AppResult<Option<String>> {
        let normalized = raw_rel.trim().replace('\\', "/");
        if !normalized.starts_with(&format!("{VOCAB_AUDIO_PREFIX}/")) {
            return Ok(None);
        }
        let full = resolve_managed_audio_path(&self.paths, &normalized)?;
        if !full.exists() {
            return Ok(None);
        }
        let canon_root = fs::canonicalize(&self.paths.vocab_audio_dir)?;
        let canon_target = fs::canonicalize(&full)?;
        let rel_sub = canon_target.strip_prefix(&canon_root).map_err(|_| {
            AppError::InvalidInput(format!("audio path escapes vocab_audio/: {raw_rel}"))
        })?;
        let mut parts = Vec::new();
        for comp in rel_sub.components() {
            if let std::path::Component::Normal(seg) = comp {
                parts.push(seg.to_string_lossy().to_string());
            }
        }
        if parts.is_empty() {
            return Ok(None);
        }
        Ok(Some(format!("{VOCAB_AUDIO_PREFIX}/{}", parts.join("/"))))
    }

    fn require_vocab_audio_path(&self, vocab_id: &str) -> AppResult<String> {
        let item = repository::get_vocab(&self.db, vocab_id)?
            .ok_or_else(|| AppError::NotFound(format!("vocab item not found: {vocab_id}")))?;
        item.audio_path
            .filter(|p| !p.trim().is_empty())
            .ok_or_else(|| {
                AppError::NotFound(format!("no audio clip attached to vocab item: {vocab_id}"))
            })
    }

    /// Must be invoked while holding `self.audio_lifecycle_lock`.
    fn cleanup_unreferenced_vocab_audio_locked(&self, rel_path: &str) {
        let normalized = rel_path.trim().replace('\\', "/");
        if !normalized.starts_with(&format!("{VOCAB_AUDIO_PREFIX}/")) {
            return;
        }
        match repository::count_vocab_audio_refs(&self.db, &normalized) {
            Ok(0) => {
                if let Err(err) = self.storage.delete_vocab_audio(&normalized) {
                    warn!(path = %normalized, error = %err, "Failed to delete unreferenced vocab audio file");
                }
            }
            Ok(_) => {}
            Err(err) => {
                warn!(path = %normalized, error = %err, "Failed to count vocab audio references");
            }
        }
    }

    async fn upload_vocab_audio_to_anki(
        &self,
        endpoint: &str,
        vocab_id: &str,
        rel_path: &str,
    ) -> AppResult<String> {
        let paths = self.paths.clone();
        let rel_owned = rel_path.to_string();
        let vocab_id_owned = vocab_id.to_string();
        let (filename, data_base64) = tokio::task::spawn_blocking(move || -> AppResult<(String, String)> {
            let full_path = resolve_managed_audio_path(&paths, &rel_owned)?;
            if !full_path.exists() {
                return Err(AppError::NotFound(format!(
                    "生词原声文件不存在，无法上传至 Anki：{rel_owned}"
                )));
            }
            let raw_bytes = fs::read(&full_path)?;
            let (_sample_rate, _duration_ms, pcm16_wav) = transcode_clip_to_pcm16_wav(&raw_bytes)?;
            let data_base64 = encode_base64(&pcm16_wav);
            let filename = anki::build_anki_audio_filename(&vocab_id_owned, &rel_owned);
            Ok((filename, data_base64))
        })
        .await
        .map_err(|err| AppError::Internal(format!("vocab audio transcode task failed: {err}")))??;

        let stored_name = anki::store_media_file(&self.http, endpoint, &filename, &data_base64).await?;
        if stored_name.trim().is_empty() {
            Ok(filename)
        } else {
            Ok(stored_name)
        }
    }
}

#[cfg(test)]
mod tests {
    use std::f32::consts::PI;
    use std::sync::{Arc, Mutex};

    use serde_json::{json, Value};
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::config::ConfigStore;
    use crate::storage::{NewSessionInput, NewUtteranceInput, CLIP_SAMPLE_RATE};

    const DAY_MS: i64 = 86_400_000;
    const MIN_MS: i64 = 60_000;

    fn open_test_env() -> (
        tempfile::TempDir,
        AppPaths,
        Database,
        Arc<StorageService>,
        VocabService,
    ) {
        let dir = tempdir().expect("create tempdir");
        let paths = AppPaths::from_data_dir(dir.path().to_path_buf()).expect("init paths");
        let config =
            Arc::new(ConfigStore::load_or_init(paths.config_file.clone()).expect("init config"));
        let db = Database::open(&paths.db_file).expect("open db");
        let storage = Arc::new(
            StorageService::new(db.clone(), paths.clone(), config).expect("init storage"),
        );
        let vocab = VocabService::new(db.clone(), paths.clone(), Arc::clone(&storage));
        (dir, paths, db, storage, vocab)
    }

    fn make_sine_pcm(duration_secs: f32, freq_hz: f32) -> Vec<f32> {
        let total = (CLIP_SAMPLE_RATE as f32 * duration_secs).round() as usize;
        (0..total)
            .map(|i| {
                let t = i as f32 / CLIP_SAMPLE_RATE as f32;
                0.4 * (2.0 * PI * freq_hz * t).sin()
            })
            .collect()
    }

    fn seed_utterance_with_audio(storage: &StorageService, session_id: &str, utt_id: &str) {
        let started_at = 1_765_000_000_000_i64;
        storage.enqueue_begin_session(NewSessionInput {
            id: session_id.to_string(),
            title: "ライブ配信テスト".to_string(),
            source_label: "chrome.exe".to_string(),
            source_mode: "process_loopback".to_string(),
            asr_provider: "local_whisper".to_string(),
            glossary_profile_id: None,
            started_at,
        });
        storage.enqueue_final_utterance(
            NewUtteranceInput {
                id: utt_id.to_string(),
                session_id: session_id.to_string(),
                timestamp_ms: started_at + 1000,
                duration_ms: 800,
                text_ja: "今日は推しに会えて本当に嬉しいです！".to_string(),
                tokens: Vec::new(),
                translation: Some("今天能见到我的推真的太开心了！".to_string()),
                created_at: started_at + 1000,
            },
            Some(make_sine_pcm(0.8, 440.0)),
        );
        storage.flush();
    }

    #[test]
    fn vocab_crud_duplicate_handling_and_filters() {
        let (_dir, _paths, _db, _storage, vocab) = open_test_env();
        let t0 = 1_765_000_000_000_i64;

        let created = vocab
            .add_at(
                CreateVocabInput {
                    lemma: "推す".to_string(),
                    surface: "推し".to_string(),
                    reading: "おす".to_string(),
                    pos: "動詞".to_string(),
                    meaning_summary: "推荐；应援喜爱（偶像）".to_string(),
                    ai_note: Some("地下偶像圈核心高频词".to_string()),
                    example_sentence_ja: "彼女は私の推しです。".to_string(),
                    example_translation: Some("她是我的推。".to_string()),
                    tags: vec!["idol".to_string(), "  live ".to_string(), "idol".to_string()],
                    ..Default::default()
                },
                t0,
            )
            .expect("add vocab");

        assert_eq!(created.lemma, "推す");
        assert_eq!(created.tags, vec!["idol", "live"]);
        assert_eq!(created.state, VocabState::New);
        assert_eq!(created.due_at, t0);
        assert!(!created.has_audio_clip);

        // exists() detects saved lemma
        let found = vocab.exists("推す").expect("exists").expect("should exist");
        assert_eq!(found.id, created.id);
        assert!(vocab.exists("存在しない").expect("exists miss").is_none());

        // Advance FSRS state once, then verify UpdateExisting preserves FSRS progress while merging tags
        let reviewed = vocab
            .submit_review_at(&created.id, ReviewRating::Good, t0 + 1000)
            .expect("review once");
        assert_eq!(reviewed.reps, 1);
        assert_eq!(reviewed.state, VocabState::Learning);

        let merged = vocab
            .add_at(
                CreateVocabInput {
                    lemma: "推す".to_string(),
                    meaning_summary: "全力应援、支持喜欢的成员".to_string(),
                    example_sentence_ja: "ずっと推し続けます！".to_string(),
                    tags: vec!["mc".to_string(), "idol".to_string()],
                    duplicate_strategy: DuplicateStrategy::UpdateExisting,
                    ..Default::default()
                },
                t0 + 2000,
            )
            .expect("merge duplicate");

        assert_eq!(merged.id, created.id);
        assert_eq!(merged.meaning_summary, "全力应援、支持喜欢的成员");
        assert_eq!(merged.example_sentence_ja, "ずっと推し続けます！");
        assert_eq!(merged.example_translation, None);
        assert_eq!(merged.tags, vec!["idol", "live", "mc"]);
        assert_eq!(merged.reps, 1);
        assert_eq!(merged.state, VocabState::Learning);

        // CreateNew creates an independent second entry for the same lemma
        let second = vocab
            .add_at(
                CreateVocabInput {
                    lemma: "推す".to_string(),
                    surface: "推してる".to_string(),
                    meaning_summary: "正在追捧".to_string(),
                    tags: vec!["extra".to_string()],
                    duplicate_strategy: DuplicateStrategy::CreateNew,
                    ..Default::default()
                },
                t0 + 3000,
            )
            .expect("add second entry");
        assert_ne!(second.id, created.id);

        // Filter by tag, state, and keyword
        let by_tag = vocab
            .list(VocabListFilter {
                tag: Some("mc".to_string()),
                ..Default::default()
            })
            .expect("filter by tag");
        assert_eq!(by_tag.len(), 1);
        assert_eq!(by_tag[0].id, created.id);

        let by_state = vocab
            .list(VocabListFilter {
                state: Some(VocabState::New),
                ..Default::default()
            })
            .expect("filter by state");
        assert_eq!(by_state.len(), 1);
        assert_eq!(by_state[0].id, second.id);

        let updated = vocab
            .update(
                &second.id,
                UpdateVocabInput {
                    meaning_summary: Some("正在持续应援".to_string()),
                    ai_note: Some("口语省略形".to_string()),
                    ..Default::default()
                },
            )
            .expect("update vocab");
        assert_eq!(updated.meaning_summary, "正在持续应援");
        assert_eq!(updated.ai_note.as_deref(), Some("口语省略形"));

        let by_query = vocab
            .list(VocabListFilter {
                query: Some("持续应援".to_string()),
                ..Default::default()
            })
            .expect("filter by query");
        assert_eq!(by_query.len(), 1);
        assert_eq!(by_query[0].id, second.id);

        vocab.delete(&second.id).expect("delete second");
        assert!(vocab.get(&second.id).expect("get deleted").is_none());
    }

    #[test]
    fn permanent_audio_survives_cache_clear_and_shared_ref_cleanup() {
        let (_dir, paths, _db, storage, vocab) = open_test_env();
        seed_utterance_with_audio(&storage, "sess-audio-1", "utt-audio-1");

        // Promote two distinct vocab items from the SAME utterance
        let v1 = vocab
            .add(CreateVocabInput {
                lemma: "推し".to_string(),
                source_utterance_id: Some("utt-audio-1".to_string()),
                example_sentence_ja: "今日は推しに会えて本当に嬉しいです！".to_string(),
                ..Default::default()
            })
            .expect("add v1");
        let v2 = vocab
            .add(CreateVocabInput {
                lemma: "嬉しい".to_string(),
                source_utterance_id: Some("utt-audio-1".to_string()),
                example_sentence_ja: "今日は推しに会えて本当に嬉しいです！".to_string(),
                ..Default::default()
            })
            .expect("add v2");

        let rel_path = v1.audio_path.clone().expect("v1 promoted audio path");
        assert!(rel_path.starts_with("vocab_audio/"));
        assert_eq!(v2.audio_path.as_deref(), Some(rel_path.as_str()));
        let permanent_full = resolve_managed_audio_path(&paths, &rel_path).expect("resolve path");
        assert!(permanent_full.exists());

        // Clear all temporary session audio cache -> permanent vocab audio MUST survive!
        let cleared = storage.clear_audio_cache().expect("clear audio cache");
        assert_eq!(cleared, 1);
        assert!(permanent_full.exists());

        let clip_data = vocab.read_vocab_audio(&v1.id).expect("read vocab audio");
        assert_eq!(clip_data.clip_id, v1.id);
        assert_eq!(clip_data.mime_type, "audio/wav");
        assert_eq!(clip_data.sample_rate, CLIP_SAMPLE_RATE);
        assert!(!clip_data.wav_base64.is_empty());

        // Deleting v1 must NOT remove the shared vocab_audio/ file while v2 still references it
        vocab.delete(&v1.id).expect("delete v1");
        assert!(permanent_full.exists());
        assert!(vocab.read_vocab_audio(&v2.id).is_ok());

        // Deleting v2 (last reference) MUST clean up the exclusive vocab_audio/ file
        vocab.delete(&v2.id).expect("delete v2");
        assert!(!permanent_full.exists());
    }

    #[test]
    fn fsrs_review_queue_previews_evolution_and_reload_persistence() {
        let (_dir, paths, _db, storage, vocab) = open_test_env();
        let t0 = 1_765_000_000_000_i64;
        let today_start = t0 - 3_600_000;

        let item = vocab
            .add_at(
                CreateVocabInput {
                    lemma: "アンコール".to_string(),
                    reading: "あんこーる".to_string(),
                    meaning_summary: "安可、返场演出".to_string(),
                    ..Default::default()
                },
                t0,
            )
            .expect("add item");

        // Brand-new item is immediately due with 4 distinct interval previews
        let queue = vocab
            .get_review_queue_at(20, t0, today_start)
            .expect("get initial queue");
        assert_eq!(queue.items.len(), 1);
        assert_eq!(queue.stats.total, 1);
        assert_eq!(queue.stats.due_count, 1);
        assert_eq!(queue.stats.new_count, 1);
        assert_eq!(queue.stats.reviewed_today, 0);

        let previews = &queue.items[0].previews;
        assert!(previews.again.interval_ms > 0);
        assert!(previews.hard.interval_ms > previews.again.interval_ms);
        assert!(previews.good.interval_ms > previews.hard.interval_ms);
        assert!(previews.easy.interval_ms > previews.good.interval_ms);
        assert!(previews.easy.scheduled_days >= 1.0);

        // Review 1: Good on New -> Learning (+10 min)
        let after_r1 = vocab
            .submit_review_at(&item.id, ReviewRating::Good, t0)
            .expect("review 1");
        assert_eq!(after_r1.state, VocabState::Learning);
        assert_eq!(after_r1.reps, 1);
        assert_eq!(after_r1.lapses, 0);
        assert!(after_r1.stability > 0.0);
        assert!(after_r1.difficulty > 0.0);
        assert!(after_r1.due_at >= t0 + 10 * MIN_MS);

        // Review 2 (10 min later): Good on Learning -> graduates to Review (>= 1 day)
        let t1 = after_r1.due_at;
        let after_r2 = vocab
            .submit_review_at(&item.id, ReviewRating::Good, t1)
            .expect("review 2");
        assert_eq!(after_r2.state, VocabState::Review);
        assert_eq!(after_r2.reps, 2);
        assert!(after_r2.due_at >= t1 + DAY_MS);

        // Review 3 (at due date): Again on Review -> Relearning + lapses increments
        let t2 = after_r2.due_at;
        let after_r3 = vocab
            .submit_review_at(&item.id, ReviewRating::Again, t2)
            .expect("review 3");
        assert_eq!(after_r3.state, VocabState::Relearning);
        assert_eq!(after_r3.reps, 3);
        assert_eq!(after_r3.lapses, 1);

        // Reopen database from disk to verify persistence across app restart
        let reopened_db = Database::open(&paths.db_file).expect("reopen db");
        let reopened_vocab = VocabService::new(reopened_db, paths.clone(), storage);
        let persisted = reopened_vocab
            .get(&item.id)
            .expect("load persisted")
            .expect("item must exist");
        assert_eq!(persisted.state, VocabState::Relearning);
        assert_eq!(persisted.reps, 3);
        assert_eq!(persisted.lapses, 1);
        assert!((persisted.stability - after_r3.stability).abs() < 1e-6);
        assert!((persisted.difficulty - after_r3.difficulty).abs() < 1e-6);
        assert_eq!(persisted.due_at, after_r3.due_at);

        let logs = reopened_vocab
            .list_review_logs(&item.id)
            .expect("list review logs");
        assert_eq!(logs.len(), 3);
        assert_eq!(logs[0].rating, ReviewRating::Again);
        assert_eq!(logs[0].state_before, VocabState::Review);
        assert_eq!(logs[0].state_after, VocabState::Relearning);

        // `get_stats_at` enforces upper bound `reviewed_at <= now_ms`
        let stats_at_t0 = reopened_vocab
            .get_stats_at(t0 + 1000, today_start)
            .expect("stats at t0");
        assert_eq!(stats_at_t0.reviewed_today, 1);

        let stats = reopened_vocab
            .get_stats_at(t2 + 1000, today_start)
            .expect("stats at t2");
        assert_eq!(stats.reviewed_today, 3);
        assert_eq!(stats.learning_count, 1);
    }

    async fn spawn_mock_anki_server() -> (String, Arc<Mutex<Vec<Value>>>) {
        let listener = TcpListener::bind("127.0.0.1:0")
            .await
            .expect("bind mock anki listener");
        let addr = listener.local_addr().expect("local addr");
        let recorded = Arc::new(Mutex::new(Vec::<Value>::new()));
        let recorded_bg = Arc::clone(&recorded);

        tokio::spawn(async move {
            let mut next_note_id = 1_700_000_000_000_i64;
            while let Ok((mut stream, _)) = listener.accept().await {
                let recorded_req = Arc::clone(&recorded_bg);
                next_note_id += 1;
                let assigned_id = next_note_id;

                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut chunk = [0u8; 4096];
                    let mut expected_total: Option<usize> = None;

                    loop {
                        let n = match stream.read(&mut chunk).await {
                            Ok(0) => break,
                            Ok(n) => n,
                            Err(_) => return,
                        };
                        buf.extend_from_slice(&chunk[..n]);

                        if expected_total.is_none() {
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                let header_str = String::from_utf8_lossy(&buf[..pos]);
                                let content_len = header_str
                                    .lines()
                                    .find_map(|line| {
                                        let (k, v) = line.split_once(':')?;
                                        if k.eq_ignore_ascii_case("content-length") {
                                            v.trim().parse::<usize>().ok()
                                        } else {
                                            None
                                        }
                                    })
                                    .unwrap_or(0);
                                expected_total = Some(pos + 4 + content_len);
                            }
                        }

                        if let Some(total) = expected_total {
                            if buf.len() >= total {
                                break;
                            }
                        }
                    }

                    let body_start = buf
                        .windows(4)
                        .position(|w| w == b"\r\n\r\n")
                        .map(|p| p + 4)
                        .unwrap_or(buf.len());
                    let req_json: Value =
                        serde_json::from_slice(&buf[body_start..]).unwrap_or(Value::Null);
                    let action = req_json
                        .get("action")
                        .and_then(|v| v.as_str())
                        .unwrap_or("");
                    recorded_req.lock().unwrap().push(req_json.clone());

                    let resp_body = match action {
                        "version" => json!({ "result": 6, "error": null }),
                        "deckNames" => {
                            json!({ "result": ["Default", "KotobaLive::Idol"], "error": null })
                        }
                        "modelNames" => {
                            json!({ "result": ["Basic", "JapaneseMining"], "error": null })
                        }
                        "modelFieldNames" => json!({
                            "result": ["Word", "Reading", "Meaning", "Sentence", "Audio"],
                            "error": null
                        }),
                        "storeMediaFile" => {
                            let fname = req_json["params"]["filename"]
                                .as_str()
                                .unwrap_or("clip.wav");
                            json!({ "result": fname, "error": null })
                        }
                        "addNote" => json!({ "result": assigned_id, "error": null }),
                        other => json!({ "result": null, "error": format!("unknown action {other}") }),
                    };

                    let body_bytes = serde_json::to_vec(&resp_body).unwrap();
                    let header = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        body_bytes.len()
                    );
                    let _ = stream.write_all(header.as_bytes()).await;
                    let _ = stream.write_all(&body_bytes).await;
                    let _ = stream.shutdown().await;
                });
            }
        });

        (format!("http://{addr}"), recorded)
    }

    #[tokio::test]
    async fn anki_connect_json_rpc_flow_and_offline_error() {
        let (_dir, _paths, _db, storage, vocab) = open_test_env();
        seed_utterance_with_audio(&storage, "sess-anki-1", "utt-anki-1");

        let item = vocab
            .add(CreateVocabInput {
                lemma: "MC".to_string(),
                surface: "MC".to_string(),
                reading: "えむしー".to_string(),
                meaning_summary: "演出串场谈话环节".to_string(),
                example_sentence_ja: "次のMCも楽しみにしてね！".to_string(),
                example_translation: Some("下一段 MC 也敬请期待哦！".to_string()),
                source_utterance_id: Some("utt-anki-1".to_string()),
                tags: vec!["idol live".to_string()],
                ..Default::default()
            })
            .expect("add vocab for anki");

        let (endpoint, recorded) = spawn_mock_anki_server().await;

        let info = vocab
            .anki_test_connection(Some(&endpoint))
            .await
            .expect("anki test connection");
        assert_eq!(info.version, 6);
        assert!(info.decks.contains(&"KotobaLive::Idol".to_string()));
        assert!(info.models.contains(&"JapaneseMining".to_string()));

        let fields = vocab
            .anki_get_model_fields(Some(&endpoint), "JapaneseMining")
            .await
            .expect("get model fields");
        assert_eq!(
            fields,
            vec!["Word", "Reading", "Meaning", "Sentence", "Audio"]
        );

        let options = AnkiPushOptions {
            endpoint: endpoint.clone(),
            deck_name: "KotobaLive::Idol".to_string(),
            model_name: "JapaneseMining".to_string(),
            field_mapping: AnkiFieldMapping {
                word: Some("Word".to_string()),
                reading: Some("Reading".to_string()),
                meaning: Some("Meaning".to_string()),
                example_sentence: Some("Sentence".to_string()),
                audio: Some("Audio".to_string()),
                ..Default::default()
            },
            extra_tags: vec!["KotobaLive".to_string()],
            include_audio: true,
            allow_duplicate: false,
        };

        let push1 = vocab
            .anki_push_vocab(&[item.id.clone()], &options)
            .await
            .expect("push to anki");
        assert_eq!(push1.pushed_count, 1);
        assert_eq!(push1.skipped_count, 0);
        assert_eq!(push1.failed_count, 0);
        let note_id = push1.results[0].anki_note_id.expect("note id");
        let audio_fname = push1.results[0]
            .uploaded_audio
            .clone()
            .expect("uploaded audio filename");
        assert_eq!(audio_fname, "kotobalive_utt-anki-1.wav");

        // Verify persisted anki_note_id prevents duplicate push on second call
        let reloaded = vocab.get(&item.id).expect("reload").expect("exists");
        assert_eq!(reloaded.anki_note_id, Some(note_id));

        let push2 = vocab
            .anki_push_vocab(&[item.id.clone()], &options)
            .await
            .expect("second push skipped");
        assert_eq!(push2.pushed_count, 0);
        assert_eq!(push2.skipped_count, 1);
        assert!(push2.results[0].skipped);

        // Verify JSON-RPC payloads sent to mock server
        {
            let reqs = recorded.lock().unwrap();
            let store_req = reqs
                .iter()
                .find(|r| r["action"] == "storeMediaFile")
                .expect("storeMediaFile called");
            assert_eq!(store_req["params"]["filename"], "kotobalive_utt-anki-1.wav");
            let b64 = store_req["params"]["data"].as_str().expect("base64 audio");
            assert!(b64.starts_with("UklGR")); // "RIFF" in base64 -> valid PCM16 WAV

            let add_req = reqs
                .iter()
                .find(|r| r["action"] == "addNote")
                .expect("addNote called");
            assert_eq!(add_req["params"]["note"]["deckName"], "KotobaLive::Idol");
            assert_eq!(
                add_req["params"]["note"]["fields"]["Audio"],
                "[sound:kotobalive_utt-anki-1.wav]"
            );
            assert_eq!(
                add_req["params"]["note"]["tags"],
                json!(["idol_live", "KotobaLive"])
            );
        }

        // Offline AnkiConnect must produce a friendly Chinese error message
        let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let closed_port = closed.local_addr().unwrap().port();
        drop(closed);
        let offline_err = vocab
            .anki_test_connection(Some(&format!("http://127.0.0.1:{closed_port}")))
            .await
            .expect_err("offline anki should fail");
        let msg = offline_err.to_string();
        assert!(
            msg.contains("AnkiConnect") && msg.contains("启动 Anki"),
            "expected friendly Chinese AnkiConnect error, got: {msg}"
        );
    }

    #[test]
    fn tsv_export_escapes_tabs_newlines_and_preserves_utf8() {
        let (dir, _paths, _db, _storage, vocab) = open_test_env();

        vocab
            .add(CreateVocabInput {
                lemma: "コール".to_string(),
                surface: "コール".to_string(),
                reading: "こーる".to_string(),
                pos: "名詞".to_string(),
                meaning_summary: "打 Call\t应援喊声\r\n现场互动".to_string(),
                ai_note: Some("第一行\n第二行\t补充".to_string()),
                example_sentence_ja: "サビで大きなコール\nお願いします！".to_string(),
                example_translation: Some("副歌请大家\t大声打 Call！".to_string()),
                tags: vec!["live".to_string(), "idol".to_string()],
                ..Default::default()
            })
            .expect("add live word");

        vocab
            .add(CreateVocabInput {
                lemma: "物販".to_string(),
                reading: "ぶっぱん".to_string(),
                meaning_summary: "周边贩售".to_string(),
                tags: vec!["goods".to_string()],
                ..Default::default()
            })
            .expect("add goods word");

        let out_path = dir.path().join("exports").join("vocab.tsv");
        let res = vocab
            .export_tsv(
                &out_path,
                Some(VocabListFilter {
                    tag: Some("live".to_string()),
                    ..Default::default()
                }),
            )
            .expect("export filtered tsv");
        assert_eq!(res.exported_count, 1);
        assert!(res.bytes_written > 0);

        let content = fs::read_to_string(&out_path).expect("read utf-8 tsv");
        let lines: Vec<&str> = content.lines().collect();
        assert_eq!(lines.len(), 2, "header + 1 escaped record");
        for line in &lines {
            assert_eq!(
                line.split('\t').count(),
                11,
                "every TSV row must have exactly 11 columns: {line}"
            );
        }
        assert!(lines[1].contains("コール"));
        assert!(lines[1].contains("打 Call 应援喊声 现场互动"));
        assert!(lines[1].contains("第一行 第二行 补充"));
        assert!(lines[1].contains("サビで大きなコール お願いします！"));
    }

    #[test]
    fn tsv_quotes_fields_with_double_quotes_and_anki_escapes_html_and_avoids_media_collisions() {
        let (_dir, _paths, _db, _storage, vocab) = open_test_env();
        let item = vocab
            .add(CreateVocabInput {
                lemma: "推し".to_string(),
                pos: "<名>".to_string(),
                meaning_summary: "\"推し\" & 应援\n第二行".to_string(),
                example_sentence_ja: "\"絶対\"に勝つ！".to_string(),
                ..Default::default()
            })
            .expect("add item with quotes and html chars");

        // TSV must parse cleanly into 11 columns via standard tab-delimited CSV reader
        let tsv = exporter::format_vocab_tsv(std::slice::from_ref(&item));
        let mut rdr = csv::ReaderBuilder::new()
            .delimiter(b'\t')
            .from_reader(tsv.as_bytes());
        let rows: Vec<csv::StringRecord> = rdr.records().map(|r| r.expect("valid tsv row")).collect();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].len(), 11);
        assert_eq!(&rows[0][3], "<名>");
        assert_eq!(&rows[0][4], "\"推し\" & 应援 第二行");
        assert_eq!(&rows[0][6], "\"絶対\"に勝つ！");

        // Anki HTML fields must escape `<名>` and `&` while preserving raw `[sound:...]`
        let fields = anki::build_note_fields(
            &item,
            &AnkiFieldMapping {
                pos: Some("Pos".to_string()),
                meaning: Some("Meaning".to_string()),
                audio: Some("Audio".to_string()),
                ..Default::default()
            },
            Some("kotobalive_clip.wav"),
        );
        assert_eq!(fields.get("Pos").map(String::as_str), Some("&lt;名&gt;"));
        assert_eq!(
            fields.get("Meaning").map(String::as_str),
            Some("&quot;推し&quot; &amp; 应援<br>第二行")
        );
        assert_eq!(
            fields.get("Audio").map(String::as_str),
            Some("[sound:kotobalive_clip.wav]")
        );

        // Sanitized punctuation paths must not collide
        let f1 = anki::build_anki_audio_filename("v1", "vocab_audio/a.b.wav");
        let f2 = anki::build_anki_audio_filename("v2", "vocab_audio/a_b.wav");
        assert_ne!(f1, f2);
    }

    #[test]
    fn update_existing_replacing_sentence_releases_orphaned_old_audio() {
        let (_dir, paths, _db, storage, vocab) = open_test_env();
        seed_utterance_with_audio(&storage, "sess-merge-1", "utt-merge-1");

        let v1 = vocab
            .add(CreateVocabInput {
                lemma: "チェキ".to_string(),
                example_sentence_ja: "今日は推しに会えて本当に嬉しいです！".to_string(),
                example_translation: Some("今天见到推太开心了".to_string()),
                source_utterance_id: Some("utt-merge-1".to_string()),
                ..Default::default()
            })
            .expect("add with audio");
        let old_rel = v1.audio_path.clone().expect("promoted audio");
        let old_full = resolve_managed_audio_path(&paths, &old_rel).expect("resolve");
        assert!(old_full.exists());

        // Replace with a completely different sentence without audio
        let merged = vocab
            .add(CreateVocabInput {
                lemma: "チェキ".to_string(),
                example_sentence_ja: "特典会でチェキを撮りました。".to_string(),
                duplicate_strategy: DuplicateStrategy::UpdateExisting,
                ..Default::default()
            })
            .expect("replace sentence");
        assert_eq!(merged.example_sentence_ja, "特典会でチェキを撮りました。");
        assert_eq!(merged.example_translation, None);
        assert_eq!(merged.audio_path, None);
        assert!(!old_full.exists(), "old exclusive vocab audio must be cleaned up");
    }
}
