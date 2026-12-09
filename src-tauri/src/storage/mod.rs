pub mod adpcm;
pub mod audio_cache;
pub mod exporter;
pub mod playback;
pub mod repository;

use std::collections::VecDeque;
use std::fs;
use std::path::Path;
use std::sync::{mpsc, Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};

use tracing::warn;

use crate::config::{ConfigStore, StorageSettings};
use crate::db::{now_unix_ms, Database};
use crate::error::{AppError, AppResult};
use crate::paths::AppPaths;

pub use adpcm::{
    decode_wav_to_pcm16, encode_base64, encode_ima_adpcm_wav, encode_pcm16_wav,
    transcode_clip_to_pcm16_wav, CLIP_FILE_EXT, CLIP_SAMPLE_RATE,
};
pub use audio_cache::{
    resolve_managed_audio_path, AudioCacheStats, PromotedVocabClip, SavedAudioClip,
    AUDIO_CACHE_PREFIX, VOCAB_AUDIO_PREFIX,
};
pub use exporter::{
    export_session_to_file, format_markdown, format_srt, format_srt_timestamp, ExportFormat,
    ExportSessionResult,
};
pub use playback::{AudioClipData, PlaybackController};
pub use repository::{
    NewSessionInput, NewUtteranceInput, SessionSummary, UtteranceRecord, UtteranceSearchHit,
};

const WRITE_QUEUE_SOFT_CAP: usize = 512;

enum WriteCommand {
    BeginSession {
        input: NewSessionInput,
        resolve_active_glossary: bool,
    },
    EndSession {
        session_id: String,
        ended_at: i64,
    },
    SaveFinalUtterance {
        input: NewUtteranceInput,
        audio_pcm_16k: Option<Vec<f32>>,
    },
    UpdateTranslation {
        utterance_id: String,
        translation: String,
    },
    DeleteSession {
        session_id: String,
        reply: mpsc::Sender<AppResult<()>>,
    },
    PromoteClipToVocab {
        utterance_id: String,
        reply: mpsc::Sender<AppResult<Option<PromotedVocabClip>>>,
    },
    ClearAudioCache {
        reply: mpsc::Sender<AppResult<u64>>,
    },
    EnforceQuota {
        max_bytes_override: Option<u64>,
        reply: Option<mpsc::Sender<AppResult<u64>>>,
    },
    Flush(mpsc::Sender<()>),
    Shutdown,
}

struct WriteQueueInner {
    items: VecDeque<WriteCommand>,
    closed: bool,
    pending_auto_quota: bool,
}

struct WriteQueue {
    state: Mutex<WriteQueueInner>,
    ready: Condvar,
}

impl WriteQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new(WriteQueueInner {
                items: VecDeque::with_capacity(64),
                closed: false,
                pending_auto_quota: false,
            }),
            ready: Condvar::new(),
        }
    }

    fn push(&self, cmd: WriteCommand) -> bool {
        let mut dropped_audio_pending = None;
        let pushed = {
            let Ok(mut guard) = self.state.lock() else {
                return false;
            };
            if guard.closed {
                return false;
            }
            if matches!(
                cmd,
                WriteCommand::EnforceQuota {
                    max_bytes_override: None,
                    reply: None
                }
            ) {
                if guard.pending_auto_quota {
                    return true;
                }
                guard.pending_auto_quota = true;
            }
            if matches!(cmd, WriteCommand::SaveFinalUtterance { .. })
                && guard.items.len() >= WRITE_QUEUE_SOFT_CAP
            {
                dropped_audio_pending = Some(guard.items.len());
                if let WriteCommand::SaveFinalUtterance { input, .. } = cmd {
                    guard.items.push_back(WriteCommand::SaveFinalUtterance {
                        input,
                        audio_pcm_16k: None,
                    });
                    self.ready.notify_one();
                    true
                } else {
                    false
                }
            } else {
                guard.items.push_back(cmd);
                self.ready.notify_one();
                true
            }
        };
        if let Some(pending) = dropped_audio_pending {
            warn!(
                pending,
                "Storage write queue reached soft cap; dropping incoming utterance audio payload to protect real-time latency"
            );
        }
        pushed
    }

    fn pop(&self) -> Option<WriteCommand> {
        let mut guard = self.state.lock().ok()?;
        loop {
            if let Some(cmd) = guard.items.pop_front() {
                if matches!(
                    cmd,
                    WriteCommand::EnforceQuota {
                        max_bytes_override: None,
                        reply: None
                    }
                ) {
                    guard.pending_auto_quota = false;
                }
                return Some(cmd);
            }
            if guard.closed {
                return None;
            }
            guard = self.ready.wait(guard).ok()?;
        }
    }

    fn close_gracefully(&self) {
        if let Ok(mut guard) = self.state.lock() {
            if !guard.closed {
                guard.items.push_back(WriteCommand::Shutdown);
                guard.closed = true;
                self.ready.notify_all();
            }
        }
    }
}

/// Non-blocking persistence, lightweight audio clip cache, full-text search, native/WebAudio playback,
/// and SRT/Markdown export coordinator for KotobaLive (`T11`).
pub struct StorageService {
    db: Database,
    paths: AppPaths,
    config: Arc<ConfigStore>,
    playback: PlaybackController,
    live_session_id: Arc<Mutex<Option<String>>>,
    queue: Arc<WriteQueue>,
    worker: Mutex<Option<JoinHandle<()>>>,
}

impl StorageService {
    pub fn new(db: Database, paths: AppPaths, config: Arc<ConfigStore>) -> AppResult<Self> {
        paths.ensure_dirs()?;
        let queue = Arc::new(WriteQueue::new());
        let live_session_id = Arc::new(Mutex::new(None));

        let worker_queue = Arc::clone(&queue);
        let worker_db = db.clone();
        let worker_paths = paths.clone();
        let worker_config = Arc::clone(&config);
        let worker_live_session = Arc::clone(&live_session_id);

        let handle = thread::Builder::new()
            .name("kotoba-storage-writer".to_string())
            .spawn(move || {
                run_storage_writer_loop(
                    worker_queue,
                    worker_db,
                    worker_paths,
                    worker_config,
                    worker_live_session,
                );
            })
            .map_err(|err| AppError::Internal(format!("failed to spawn storage writer: {err}")))?;

        Ok(Self {
            db,
            paths,
            config,
            playback: PlaybackController::new(),
            live_session_id,
            queue,
            worker: Mutex::new(Some(handle)),
        })
    }

    /// Marks the currently recording real-time session ID so `delete_session` cannot delete it
    /// while utterances are still streaming in.
    pub fn set_live_session(&self, session_id: Option<String>) {
        if let Ok(mut guard) = self.live_session_id.lock() {
            *guard = session_id;
        }
    }

    /// Clears the active live session marker if it still matches `session_id`.
    pub fn clear_live_session(&self, session_id: &str) {
        if let Ok(mut guard) = self.live_session_id.lock() {
            if guard.as_deref() == Some(session_id) {
                *guard = None;
            }
        }
    }

    /// Ends any still-registered live session during forced/timed-out shutdown so `ended_at` is persisted.
    pub fn end_live_session_if_any(&self) {
        let active = self
            .live_session_id
            .lock()
            .ok()
            .and_then(|mut guard| guard.take());
        if let Some(session_id) = active {
            self.enqueue_end_session(session_id, now_unix_ms());
        }
    }

    /// Enqueues session creation without blocking the caller.
    pub fn enqueue_begin_session(&self, input: NewSessionInput) {
        self.queue.push(WriteCommand::BeginSession {
            input,
            resolve_active_glossary: false,
        });
    }

    /// Enqueues session creation and resolves the currently active glossary profile on the
    /// background writer thread when `input.glossary_profile_id` is `None`.
    pub fn enqueue_begin_session_auto_glossary(&self, input: NewSessionInput) {
        self.queue.push(WriteCommand::BeginSession {
            input,
            resolve_active_glossary: true,
        });
    }

    /// Enqueues marking a session as ended and triggers quota enforcement in the background.
    pub fn enqueue_end_session(&self, session_id: String, ended_at: i64) {
        self.queue.push(WriteCommand::EndSession {
            session_id,
            ended_at,
        });
    }

    /// Enqueues a finalized utterance (and optional 16kHz mono `f32` PCM clip) for non-blocking
    /// IMA ADPCM encoding, disk persistence, SQLite insert, and LRU quota enforcement.
    pub fn enqueue_final_utterance(
        &self,
        input: NewUtteranceInput,
        audio_pcm_16k: Option<Vec<f32>>,
    ) {
        self.queue.push(WriteCommand::SaveFinalUtterance {
            input,
            audio_pcm_16k,
        });
    }

    /// Enqueues backfilling a completed translation onto an utterance without blocking translation streams.
    pub fn enqueue_translation_update(&self, utterance_id: String, translation: String) {
        if utterance_id.trim().is_empty() || translation.trim().is_empty() {
            return;
        }
        self.queue.push(WriteCommand::UpdateTranslation {
            utterance_id,
            translation,
        });
    }

    /// Schedules asynchronous audio cache LRU quota enforcement (e.g. after `config_update`).
    pub fn enqueue_enforce_quota(&self) {
        self.queue.push(WriteCommand::EnforceQuota {
            max_bytes_override: None,
            reply: None,
        });
    }

    /// Blocks until all previously enqueued write commands have been committed to SQLite and disk.
    pub fn flush(&self) {
        let (tx, rx) = mpsc::channel();
        if self.queue.push(WriteCommand::Flush(tx)) {
            let _ = rx.recv();
        }
    }

    /// Gracefully stops playback, flushes all pending writes, and joins the background writer thread.
    pub fn shutdown(&self) {
        let _ = self.playback.stop();
        self.queue.close_gracefully();
        if let Ok(mut guard) = self.worker.lock() {
            if let Some(handle) = guard.take() {
                let _ = handle.join();
            }
        }
    }

    pub fn list_sessions(&self, limit: u32, offset: u32) -> AppResult<Vec<SessionSummary>> {
        repository::list_sessions(&self.db, limit, offset)
    }

    pub fn get_session(&self, session_id: &str) -> AppResult<Option<SessionSummary>> {
        repository::get_session(&self.db, session_id)
    }

    pub fn get_session_utterances(
        &self,
        session_id: &str,
        limit: u32,
        offset: u32,
    ) -> AppResult<Vec<UtteranceRecord>> {
        repository::get_session_utterances(&self.db, session_id, limit, offset)
    }

    pub fn search(
        &self,
        query: &str,
        session_id: Option<&str>,
        limit: u32,
    ) -> AppResult<Vec<UtteranceSearchHit>> {
        repository::search_utterances(&self.db, query, session_id, limit)
    }

    pub fn rename_session(&self, session_id: &str, title: &str) -> AppResult<SessionSummary> {
        self.flush();
        repository::rename_session(&self.db, session_id, title)
    }

    /// Deletes a session on the serialized writer queue, cascading its utterances/FTS rows and
    /// removing its temporary `audio_cache/` directory. Refuses to delete a currently recording
    /// live session, and never removes promoted permanent audio files under `vocab_audio/`.
    pub fn delete_session(&self, session_id: &str) -> AppResult<()> {
        let _ = self.playback.stop();
        let (tx, rx) = mpsc::channel();
        if !self.queue.push(WriteCommand::DeleteSession {
            session_id: session_id.to_string(),
            reply: tx,
        }) {
            return Err(AppError::Internal(
                "storage service is shutting down".to_string(),
            ));
        }
        rx.recv().map_err(|_| {
            AppError::Internal("storage writer terminated before completing delete".to_string())
        })?
    }

    /// Decodes an utterance's audio clip to PCM16 WAV and plays it natively on Windows via `PlaySoundW`.
    pub fn play_audio_clip(&self, utterance_id: &str) -> AppResult<()> {
        let req_seq = self.playback.begin_play_request();
        let rel_path = match self.resolve_utterance_audio_rel_path(utterance_id) {
            Ok(path) => path,
            Err(AppError::NotFound(_)) => {
                self.flush();
                if !self.playback.is_request_current(req_seq) {
                    return Ok(());
                }
                self.resolve_utterance_audio_rel_path(utterance_id)?
            }
            Err(err) => return Err(err),
        };
        self.play_audio_file_with_seq(req_seq, &rel_path)
    }

    /// Plays any managed audio clip under `audio_cache/` or `vocab_audio/` (reused by `T12` vocabulary playback).
    pub fn play_audio_file(&self, rel_path: &str) -> AppResult<()> {
        let req_seq = self.playback.begin_play_request();
        self.play_audio_file_with_seq(req_seq, rel_path)
    }

    fn play_audio_file_with_seq(&self, req_seq: u64, rel_path: &str) -> AppResult<()> {
        if !self.playback.is_request_current(req_seq) {
            return Ok(());
        }
        let full_path = audio_cache::resolve_managed_audio_path(&self.paths, rel_path)?;
        if !full_path.exists() {
            return Err(AppError::NotFound(format!(
                "audio clip file not found: {rel_path}"
            )));
        }
        let raw_bytes = fs::read(&full_path)?;
        if !self.playback.is_request_current(req_seq) {
            return Ok(());
        }
        let (_sample_rate, _duration_ms, pcm16_wav) = adpcm::transcode_clip_to_pcm16_wav(&raw_bytes)?;
        self.playback
            .play_pcm16_wav_if_current(req_seq, rel_path.to_string(), &pcm16_wav)
    }

    /// Stops any active native audio clip playback and invalidates pending decode/play calls.
    pub fn stop_audio_clip(&self) -> AppResult<()> {
        self.playback.stop()
    }

    /// Decodes an utterance's audio clip and returns a WebAudio-compatible PCM16 WAV Base64 payload.
    pub fn read_audio_clip(&self, utterance_id: &str) -> AppResult<AudioClipData> {
        let rel_path = match self.resolve_utterance_audio_rel_path(utterance_id) {
            Ok(path) => path,
            Err(AppError::NotFound(_)) => {
                self.flush();
                self.resolve_utterance_audio_rel_path(utterance_id)?
            }
            Err(err) => return Err(err),
        };
        let mut data = self.read_audio_file(&rel_path)?;
        data.clip_id = utterance_id.to_string();
        Ok(data)
    }

    /// Decodes a managed audio clip path (`audio_cache/...` or `vocab_audio/...`) into WebAudio-compatible
    /// PCM16 WAV Base64 payload (reused by `T12` vocabulary playback).
    pub fn read_audio_file(&self, rel_path: &str) -> AppResult<AudioClipData> {
        let full_path = audio_cache::resolve_managed_audio_path(&self.paths, rel_path)?;
        if !full_path.exists() {
            return Err(AppError::NotFound(format!(
                "audio clip file not found: {rel_path}"
            )));
        }
        let raw_bytes = fs::read(&full_path)?;
        let (sample_rate, duration_ms, pcm16_wav) = adpcm::transcode_clip_to_pcm16_wav(&raw_bytes)?;
        Ok(AudioClipData {
            clip_id: rel_path.to_string(),
            mime_type: "audio/wav".to_string(),
            wav_base64: adpcm::encode_base64(&pcm16_wav),
            sample_rate,
            duration_ms,
        })
    }

    /// Copies an utterance's audio clip into permanent `<app_data_dir>/vocab_audio/` storage
    /// on the serialized writer queue so concurrent LRU eviction or cache clearing cannot race with it.
    pub fn promote_clip_to_vocab(&self, utterance_id: &str) -> AppResult<Option<String>> {
        Ok(self
            .promote_clip_to_vocab_detailed(utterance_id)?
            .map(|clip| clip.relative_path))
    }

    /// Like `promote_clip_to_vocab`, returning whether the target permanent clip was newly created.
    pub fn promote_clip_to_vocab_detailed(
        &self,
        utterance_id: &str,
    ) -> AppResult<Option<PromotedVocabClip>> {
        let (tx, rx) = mpsc::channel();
        if !self.queue.push(WriteCommand::PromoteClipToVocab {
            utterance_id: utterance_id.to_string(),
            reply: tx,
        }) {
            return Err(AppError::Internal(
                "storage service is shutting down".to_string(),
            ));
        }
        rx.recv().map_err(|_| {
            AppError::Internal("storage writer terminated before promoting clip".to_string())
        })?
    }

    /// Deletes a permanent audio file inside `<app_data_dir>/vocab_audio/` (for `T12` vocab deletion).
    pub fn delete_vocab_audio(&self, rel_path: &str) -> AppResult<()> {
        audio_cache::delete_vocab_audio_file(&self.paths, rel_path)
    }

    pub fn export_session(
        &self,
        session_id: &str,
        format: ExportFormat,
        include_translation: bool,
        output_path: &Path,
    ) -> AppResult<ExportSessionResult> {
        let mode = if include_translation {
            crate::config::SubtitleDisplayMode::Bilingual
        } else {
            crate::config::SubtitleDisplayMode::OriginalOnly
        };
        self.export_session_with_mode(session_id, format, mode, output_path)
    }

    pub fn export_session_with_mode(
        &self,
        session_id: &str,
        format: ExportFormat,
        mode: crate::config::SubtitleDisplayMode,
        output_path: &Path,
    ) -> AppResult<ExportSessionResult> {
        self.flush();
        let session = repository::get_session(&self.db, session_id)?
            .ok_or_else(|| AppError::NotFound(format!("session not found: {session_id}")))?;
        let utterances = repository::get_all_session_utterances(&self.db, session_id)?;
        exporter::export_session_to_file_with_mode(&session, &utterances, format, mode, output_path)
    }

    pub fn get_audio_cache_stats(&self) -> AppResult<AudioCacheStats> {
        let settings = self.current_storage_settings();
        audio_cache::get_audio_cache_stats(&self.db, &settings)
    }

    pub fn clear_audio_cache(&self) -> AppResult<u64> {
        let _ = self.playback.stop();
        let (tx, rx) = mpsc::channel();
        if !self.queue.push(WriteCommand::ClearAudioCache { reply: tx }) {
            return Err(AppError::Internal(
                "storage service is shutting down".to_string(),
            ));
        }
        rx.recv().map_err(|_| {
            AppError::Internal("storage writer terminated before clearing audio cache".to_string())
        })?
    }

    pub fn enforce_audio_cache_quota_now(&self) -> AppResult<u64> {
        let (tx, rx) = mpsc::channel();
        if !self.queue.push(WriteCommand::EnforceQuota {
            max_bytes_override: None,
            reply: Some(tx),
        }) {
            return Err(AppError::Internal(
                "storage service is shutting down".to_string(),
            ));
        }
        rx.recv().map_err(|_| {
            AppError::Internal("storage writer terminated before enforcing quota".to_string())
        })?
    }

    pub fn enforce_audio_cache_quota_bytes(&self, max_bytes: u64) -> AppResult<u64> {
        let (tx, rx) = mpsc::channel();
        if !self.queue.push(WriteCommand::EnforceQuota {
            max_bytes_override: Some(max_bytes),
            reply: Some(tx),
        }) {
            return Err(AppError::Internal(
                "storage service is shutting down".to_string(),
            ));
        }
        rx.recv().map_err(|_| {
            AppError::Internal("storage writer terminated before enforcing quota".to_string())
        })?
    }

    fn current_storage_settings(&self) -> StorageSettings {
        self.config
            .get()
            .map(|c| c.storage)
            .unwrap_or_default()
    }

    fn resolve_utterance_audio_rel_path(&self, utterance_id: &str) -> AppResult<String> {
        if let Some(rel) = repository::get_utterance_audio_path(&self.db, utterance_id)? {
            return Ok(rel);
        }
        // Fallback: if the temporary session cache was evicted but this utterance was promoted to vocab_audio/,
        // allow playback from the permanent copy seamlessly.
        if audio_cache::validate_id_segment(utterance_id, "utterance_id").is_ok() {
            let promoted_rel = format!("{VOCAB_AUDIO_PREFIX}/{utterance_id}.{CLIP_FILE_EXT}");
            if let Ok(full) = audio_cache::resolve_managed_audio_path(&self.paths, &promoted_rel) {
                if full.exists() {
                    return Ok(promoted_rel);
                }
            }
        }
        Err(AppError::NotFound(format!(
            "no audio clip available for utterance: {utterance_id}"
        )))
    }
}

impl Drop for StorageService {
    fn drop(&mut self) {
        self.shutdown();
    }
}

fn run_storage_writer_loop(
    queue: Arc<WriteQueue>,
    db: Database,
    paths: AppPaths,
    config: Arc<ConfigStore>,
    live_session_id: Arc<Mutex<Option<String>>>,
) {
    let mut tracked_audio_bytes: Option<u64> = None;

    while let Some(cmd) = queue.pop() {
        match cmd {
            WriteCommand::BeginSession {
                mut input,
                resolve_active_glossary,
            } => {
                if resolve_active_glossary && input.glossary_profile_id.is_none() {
                    input.glossary_profile_id = resolve_active_glossary_profile_id(&db);
                }
                if let Err(err) = repository::create_session(&db, &input) {
                    warn!(session_id = %input.id, error = %err, "Failed to persist new session");
                }
            }
            WriteCommand::EndSession {
                session_id,
                ended_at,
            } => {
                let ts = if ended_at > 0 { ended_at } else { now_unix_ms() };
                if let Err(err) = repository::end_session(&db, &session_id, ts) {
                    warn!(session_id = %session_id, error = %err, "Failed to mark session ended");
                }
                let settings = config.get().map(|c| c.storage).unwrap_or_default();
                let max_bytes = settings.audio_cache_max_mb.saturating_mul(1024 * 1024);
                match audio_cache::enforce_audio_cache_quota_tracked(
                    &db,
                    &paths,
                    max_bytes,
                    tracked_audio_bytes,
                ) {
                    Ok((_, remaining)) => tracked_audio_bytes = Some(remaining),
                    Err(err) => {
                        tracked_audio_bytes = None;
                        warn!(error = %err, "Failed to enforce audio cache quota on session end");
                    }
                }
            }
            WriteCommand::SaveFinalUtterance {
                input,
                audio_pcm_16k,
            } => {
                let settings = config.get().map(|c| c.storage).unwrap_or_default();
                let prepared_clip = match audio_pcm_16k.as_deref() {
                    Some(samples) if !samples.is_empty() => {
                        match audio_cache::prepare_session_audio_clip(
                            &paths,
                            &settings,
                            &input.session_id,
                            &input.id,
                            samples,
                        ) {
                            Ok(prepared) => prepared,
                            Err(err) => {
                                warn!(
                                    utterance_id = %input.id,
                                    error = %err,
                                    "Failed to prepare utterance audio clip; persisting text only"
                                );
                                None
                            }
                        }
                    }
                    _ => None,
                };

                let (clip_path, clip_bytes) = match &prepared_clip {
                    Some(c) => (Some(c.relative_path.as_str()), c.size_bytes),
                    None => (None, 0),
                };

                match repository::insert_utterance(&db, &input, clip_path, clip_bytes) {
                    Err(err) => {
                        if let Some(prepared) = prepared_clip {
                            prepared.abort();
                        }
                        warn!(
                            utterance_id = %input.id,
                            session_id = %input.session_id,
                            error = %err,
                            "Failed to insert finalized utterance"
                        );
                    }
                    Ok(prev_clip_bytes) => {
                        if let Some(prepared) = prepared_clip {
                            match prepared.commit() {
                                Ok(saved) => {
                                    if let Some(current) = tracked_audio_bytes {
                                        tracked_audio_bytes = Some(
                                            current
                                                .saturating_sub(prev_clip_bytes)
                                                .saturating_add(saved.size_bytes),
                                        );
                                    }
                                    let max_bytes =
                                        settings.audio_cache_max_mb.saturating_mul(1024 * 1024);
                                    match audio_cache::enforce_audio_cache_quota_tracked(
                                        &db,
                                        &paths,
                                        max_bytes,
                                        tracked_audio_bytes,
                                    ) {
                                        Ok((_, remaining)) => tracked_audio_bytes = Some(remaining),
                                        Err(err) => {
                                            tracked_audio_bytes = None;
                                            warn!(
                                                error = %err,
                                                "Failed to enforce audio cache quota after clip write"
                                            );
                                        }
                                    }
                                }
                                Err(err) => {
                                    warn!(
                                        utterance_id = %input.id,
                                        error = %err,
                                        "Failed to publish utterance audio clip; clearing DB audio reference"
                                    );
                                    let _ =
                                        audio_cache::clear_utterance_audio_clip_ref(&db, &input.id);
                                    tracked_audio_bytes = None;
                                }
                            }
                        }
                    }
                }
            }
            WriteCommand::UpdateTranslation {
                utterance_id,
                translation,
            } => {
                if let Err(err) =
                    repository::update_utterance_translation(&db, &utterance_id, &translation)
                {
                    warn!(
                        utterance_id = %utterance_id,
                        error = %err,
                        "Failed to backfill utterance translation"
                    );
                }
            }
            WriteCommand::DeleteSession { session_id, reply } => {
                let is_live = live_session_id
                    .lock()
                    .ok()
                    .and_then(|g| g.clone())
                    .as_deref()
                    == Some(session_id.as_str());
                let res = if is_live {
                    Err(AppError::InvalidInput(
                        "当前会话正在实时捕获中，请先停止捕获后再删除".to_string(),
                    ))
                } else {
                    match repository::delete_session(&db, &session_id) {
                        Ok(deleted) => {
                            tracked_audio_bytes = None;
                            if let Err(err) =
                                audio_cache::delete_session_audio_dir(&paths, &session_id)
                            {
                                Err(err)
                            } else if !deleted {
                                Err(AppError::NotFound(format!(
                                    "session not found: {session_id}"
                                )))
                            } else {
                                Ok(())
                            }
                        }
                        Err(err) => Err(err),
                    }
                };
                let _ = reply.send(res);
            }
            WriteCommand::PromoteClipToVocab {
                utterance_id,
                reply,
            } => {
                let res = audio_cache::promote_clip_to_vocab_detailed(&db, &paths, &utterance_id);
                let _ = reply.send(res);
            }
            WriteCommand::ClearAudioCache { reply } => {
                tracked_audio_bytes = None;
                let res = audio_cache::clear_all_audio_cache(&db, &paths);
                if res.is_ok() {
                    tracked_audio_bytes = Some(0);
                }
                let _ = reply.send(res);
            }
            WriteCommand::EnforceQuota {
                max_bytes_override,
                reply,
            } => {
                let max_bytes = max_bytes_override.unwrap_or_else(|| {
                    let settings = config.get().map(|c| c.storage).unwrap_or_default();
                    settings.audio_cache_max_mb.saturating_mul(1024 * 1024)
                });
                let res = audio_cache::enforce_audio_cache_quota_tracked(
                    &db,
                    &paths,
                    max_bytes,
                    tracked_audio_bytes,
                )
                .map(|(evicted, remaining)| {
                    tracked_audio_bytes = Some(remaining);
                    evicted
                });
                if let Err(ref err) = res {
                    tracked_audio_bytes = None;
                    if reply.is_none() {
                        warn!(error = %err, "Failed to enforce audio cache quota");
                    }
                }
                if let Some(tx) = reply {
                    let _ = tx.send(res);
                }
            }
            WriteCommand::Flush(tx) => {
                let _ = tx.send(());
            }
            WriteCommand::Shutdown => break,
        }
    }
}

fn resolve_active_glossary_profile_id(db: &Database) -> Option<String> {
    db.with_conn(|conn| {
        let mut stmt = conn.prepare(
            "SELECT id FROM glossary_profiles WHERE is_active = 1 ORDER BY updated_at DESC, created_at DESC LIMIT 1",
        )?;
        match stmt.query_row([], |row| row.get::<_, String>(0)) {
            Ok(id) => Ok(Some(id)),
            Err(rusqlite::Error::QueryReturnedNoRows) => Ok(None),
            Err(err) => Err(err.into()),
        }
    })
    .ok()
    .flatten()
}

#[cfg(test)]
mod tests {
    use std::f32::consts::PI;

    use tempfile::tempdir;

    use super::*;
    use crate::nlp::{RubySegment, SubtitleToken};

    const MIGRATION_002_SQL: &str = include_str!("../../migrations/002_history_and_vocab.sql");

    fn open_test_storage() -> (tempfile::TempDir, AppPaths, Arc<ConfigStore>, Database, StorageService) {
        let dir = tempdir().expect("create temp dir");
        let paths = AppPaths::from_data_dir(dir.path().to_path_buf()).expect("init app paths");
        let config = Arc::new(ConfigStore::load_or_init(paths.config_file.clone()).expect("init config"));
        let db = Database::open(&paths.db_file).expect("open db");

        // Idempotently apply migration 002 in case db/mod.rs has not yet registered it.
        db.with_conn(|conn| {
            let ver: i64 = conn.query_row(
                "SELECT COALESCE(MAX(version), 0) FROM schema_migrations",
                [],
                |row| row.get(0),
            )?;
            if ver < 2 {
                let tx = conn.transaction()?;
                tx.execute_batch(MIGRATION_002_SQL)?;
                tx.execute(
                    "INSERT INTO schema_migrations (version, name, applied_at) VALUES (2, '002_history_and_vocab', ?1)",
                    rusqlite::params![now_unix_ms()],
                )?;
                tx.commit()?;
            }
            Ok(())
        })
        .expect("apply 002 migration");

        let service = StorageService::new(db.clone(), paths.clone(), Arc::clone(&config))
            .expect("create storage service");
        (dir, paths, config, db, service)
    }

    fn make_sine_pcm(duration_secs: f32, freq_hz: f32) -> Vec<f32> {
        let total = (CLIP_SAMPLE_RATE as f32 * duration_secs).round() as usize;
        (0..total)
            .map(|i| {
                let t = i as f32 / CLIP_SAMPLE_RATE as f32;
                0.5 * (2.0 * PI * freq_hz * t).sin()
            })
            .collect()
    }

    fn sample_tokens() -> Vec<SubtitleToken> {
        vec![
            SubtitleToken {
                surface: "今日".to_string(),
                lemma: "今日".to_string(),
                reading: "きょう".to_string(),
                pos: "名詞".to_string(),
                ruby: vec![RubySegment {
                    text: "今日".to_string(),
                    reading: Some("きょう".to_string()),
                }],
                lookup_able: true,
            },
            SubtitleToken {
                surface: "は".to_string(),
                lemma: "は".to_string(),
                reading: "は".to_string(),
                pos: "助詞".to_string(),
                ruby: vec![RubySegment {
                    text: "は".to_string(),
                    reading: None,
                }],
                lookup_able: true,
            },
        ]
    }

    #[test]
    fn migration_002_creates_history_fts_and_vocab_tables() {
        let (_dir, _paths, _cfg, db, _svc) = open_test_storage();

        let tables: Vec<String> = db
            .with_conn(|conn| {
                let mut stmt = conn.prepare(
                    "SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name",
                )?;
                let rows = stmt
                    .query_map([], |row| row.get(0))?
                    .collect::<Result<Vec<String>, _>>()?;
                Ok(rows)
            })
            .expect("list tables");

        for expected in [
            "sessions",
            "utterances",
            "utterances_fts",
            "vocab_items",
            "review_logs",
        ] {
            assert!(
                tables.iter().any(|t| t == expected),
                "missing table {expected}, found: {tables:?}"
            );
        }
    }

    #[test]
    fn async_pipeline_persists_session_utterances_tokens_and_translation() {
        let (_dir, _paths, _cfg, _db, svc) = open_test_storage();

        let started_at = 1_765_000_000_000_i64;
        svc.enqueue_begin_session(NewSessionInput {
            id: "sess-live-1".to_string(),
            title: "渋谷ライブ配信".to_string(),
            source_label: "chrome.exe".to_string(),
            source_mode: "process_loopback".to_string(),
            asr_provider: "local_whisper".to_string(),
            glossary_profile_id: Some("glossary-idol".to_string()),
            started_at,
        });

        let pcm = make_sine_pcm(1.0, 440.0);
        svc.enqueue_final_utterance(
            NewUtteranceInput {
                id: "utt-1".to_string(),
                session_id: "sess-live-1".to_string(),
                timestamp_ms: started_at + 1200,
                duration_ms: 1000,
                text_ja: "今日は渋谷のライブハウスに集まってくれてありがとう！".to_string(),
                tokens: sample_tokens(),
                translation: None,
                created_at: started_at + 1200,
            },
            Some(pcm),
        );
        svc.enqueue_translation_update(
            "utt-1".to_string(),
            "非常感谢大家今天来到涩谷的 Livehouse！".to_string(),
        );
        svc.enqueue_end_session("sess-live-1".to_string(), started_at + 5000);
        svc.flush();

        let sessions = svc.list_sessions(20, 0).expect("list sessions");
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].id, "sess-live-1");
        assert_eq!(sessions[0].title, "渋谷ライブ配信");
        assert_eq!(sessions[0].utterance_count, 1);
        assert_eq!(sessions[0].ended_at, Some(started_at + 5000));

        let utterances = svc
            .get_session_utterances("sess-live-1", 50, 0)
            .expect("get utterances");
        assert_eq!(utterances.len(), 1);
        let u = &utterances[0];
        assert_eq!(u.id, "utt-1");
        assert_eq!(
            u.translation.as_deref(),
            Some("非常感谢大家今天来到涩谷的 Livehouse！")
        );
        assert_eq!(u.tokens, sample_tokens());
        assert!(u.has_audio_clip);
        assert!(u.audio_clip_bytes > 0);

        let renamed = svc
            .rename_session("sess-live-1", "涩谷场次复盘")
            .expect("rename session");
        assert_eq!(renamed.title, "涩谷场次复盘");
    }

    #[test]
    fn fts5_and_short_cjk_search_hits_japanese_and_chinese() {
        let (_dir, _paths, _cfg, _db, svc) = open_test_storage();

        svc.enqueue_begin_session(NewSessionInput {
            id: "sess-a".to_string(),
            title: "场次 A".to_string(),
            source_label: "obs64.exe".to_string(),
            source_mode: "process_loopback".to_string(),
            asr_provider: "deepgram".to_string(),
            glossary_profile_id: None,
            started_at: 10_000,
        });
        svc.enqueue_begin_session(NewSessionInput {
            id: "sess-b".to_string(),
            title: "场次 B".to_string(),
            source_label: "mic".to_string(),
            source_mode: "microphone".to_string(),
            asr_provider: "local_whisper".to_string(),
            glossary_profile_id: None,
            started_at: 20_000,
        });

        svc.enqueue_final_utterance(
            NewUtteranceInput {
                id: "utt-a1".to_string(),
                session_id: "sess-a".to_string(),
                timestamp_ms: 11_000,
                duration_ms: 2000,
                text_ja: "今日は渋谷のライブハウスに推しメンを見に来ました".to_string(),
                tokens: Vec::new(),
                translation: None,
                created_at: 11_000,
            },
            None,
        );
        svc.enqueue_translation_update(
            "utt-a1".to_string(),
            "今天来涩谷现场看我的偶像成员演出".to_string(),
        );

        svc.enqueue_final_utterance(
            NewUtteranceInput {
                id: "utt-b1".to_string(),
                session_id: "sess-b".to_string(),
                timestamp_ms: 21_000,
                duration_ms: 1800,
                text_ja: "次の曲はみんなでコールしてね！".to_string(),
                tokens: Vec::new(),
                translation: Some("下一首歌请大家一起打 Call 哦！".to_string()),
                created_at: 21_000,
            },
            None,
        );
        svc.flush();

        // >= 3-char Japanese FTS5 trigram match
        let ja_long = svc.search("ライブハウス", None, 20).expect("search ja trigram");
        assert_eq!(ja_long.len(), 1);
        assert_eq!(ja_long[0].utterance.id, "utt-a1");
        assert_eq!(ja_long[0].session_title, "场次 A");

        // >= 3-char Chinese FTS5 trigram match (backfilled translation triggered AFTER UPDATE)
        let zh_long = svc.search("偶像成员", None, 20).expect("search zh trigram");
        assert_eq!(zh_long.len(), 1);
        assert_eq!(zh_long[0].utterance.id, "utt-a1");

        // 2-char Japanese keyword (automatic LIKE fallback)
        let ja_short = svc.search("推し", None, 20).expect("search 2-char ja");
        assert_eq!(ja_short.len(), 1);
        assert_eq!(ja_short[0].utterance.id, "utt-a1");

        // 2-char Chinese keyword (automatic LIKE fallback)
        let zh_short = svc.search("现场", None, 20).expect("search 2-char zh");
        assert_eq!(zh_short.len(), 1);
        assert_eq!(zh_short[0].utterance.id, "utt-a1");

        // Session filter
        let scoped = svc
            .search("ライブハウス", Some("sess-b"), 20)
            .expect("scoped search");
        assert!(scoped.is_empty());

        let scoped_b = svc
            .search("コール", Some("sess-b"), 20)
            .expect("scoped search b");
        assert_eq!(scoped_b.len(), 1);
        assert_eq!(scoped_b[0].utterance.id, "utt-b1");

        // Deleting a session cascades utterances and cleans up FTS5 index via AFTER DELETE trigger
        svc.delete_session("sess-a").expect("delete sess-a");
        assert!(svc.search("ライブハウス", None, 20).unwrap().is_empty());
        assert!(svc.search("推し", None, 20).unwrap().is_empty());
    }

    #[test]
    fn ima_adpcm_encode_decode_and_five_second_clip_size() {
        let pcm = make_sine_pcm(5.0, 440.0);
        assert_eq!(pcm.len(), 80_000);

        let encoded = encode_ima_adpcm_wav(&pcm, CLIP_SAMPLE_RATE);
        // 5 seconds of 16kHz mono IMA ADPCM should be ~40.7 KB (far smaller than 160 KB PCM16 WAV)
        assert!(
            encoded.len() < 45_000 && encoded.len() > 35_000,
            "unexpected 5s IMA ADPCM clip size: {} bytes",
            encoded.len()
        );

        let (rate, decoded) = decode_wav_to_pcm16(&encoded).expect("decode IMA ADPCM");
        assert_eq!(rate, CLIP_SAMPLE_RATE);
        assert_eq!(decoded.len(), pcm.len());

        // Verify waveform fidelity via normalized correlation on steady-state region
        let mut dot = 0.0_f64;
        let mut norm_orig = 0.0_f64;
        let mut norm_dec = 0.0_f64;
        for (&orig, &dec) in pcm.iter().zip(decoded.iter()).skip(1000).take(16_000) {
            let a = orig as f64;
            let b = dec as f64 / 32767.0;
            dot += a * b;
            norm_orig += a * a;
            norm_dec += b * b;
        }
        let corr = dot / (norm_orig.sqrt() * norm_dec.sqrt());
        assert!(corr > 0.99, "decoded audio correlation too low: {corr}");
    }

    #[test]
    fn lru_quota_evicts_oldest_clips_preserves_text_and_isolates_vocab_audio() {
        let (_dir, paths, _cfg, _db, svc) = open_test_storage();

        svc.enqueue_begin_session(NewSessionInput {
            id: "sess-lru".to_string(),
            title: "LRU 测试".to_string(),
            source_label: "test".to_string(),
            source_mode: "system_device".to_string(),
            asr_provider: "local_whisper".to_string(),
            glossary_profile_id: None,
            started_at: 1000,
        });

        let clip_pcm = make_sine_pcm(2.0, 520.0); // ~16.5 KB per clip
        for i in 1..=4_u32 {
            svc.enqueue_final_utterance(
                NewUtteranceInput {
                    id: format!("utt-{i}"),
                    session_id: "sess-lru".to_string(),
                    timestamp_ms: 1000 + (i as i64) * 3000,
                    duration_ms: 2000,
                    text_ja: format!("テスト発話 {i}"),
                    tokens: Vec::new(),
                    translation: Some(format!("测试字幕 {i}")),
                    created_at: 1000 + (i as i64) * 3000,
                },
                Some(clip_pcm.clone()),
            );
        }
        svc.flush();

        let stats_before = svc.get_audio_cache_stats().expect("stats before");
        assert_eq!(stats_before.clip_count, 4);
        assert!(stats_before.used_bytes > 60_000);

        // Promote oldest clip (utt-1) to permanent vocab_audio/
        let vocab_rel = svc
            .promote_clip_to_vocab("utt-1")
            .expect("promote clip")
            .expect("should return vocab audio relative path");
        assert!(vocab_rel.starts_with("vocab_audio/"));
        let vocab_full = resolve_managed_audio_path(&paths, &vocab_rel).expect("resolve vocab path");
        assert!(vocab_full.exists());

        // Enforce tight quota (~35 KB) so oldest 2 clips (utt-1, utt-2) are evicted and newest 2 stay.
        let evicted = svc
            .enforce_audio_cache_quota_bytes(35_000)
            .expect("enforce quota");
        assert_eq!(evicted, 2);

        let stats_after = svc.get_audio_cache_stats().expect("stats after");
        assert_eq!(stats_after.clip_count, 2);
        assert!(stats_after.used_bytes <= 35_000);

        // All 4 utterance text records must remain intact!
        let utterances = svc
            .get_session_utterances("sess-lru", 10, 0)
            .expect("get utterances");
        assert_eq!(utterances.len(), 4);
        assert!(!utterances[0].has_audio_clip);
        assert_eq!(utterances[0].audio_clip_path, None);
        assert_eq!(utterances[0].audio_clip_bytes, 0);
        assert_eq!(utterances[0].text_ja, "テスト発話 1");
        assert_eq!(utterances[0].translation.as_deref(), Some("测试字幕 1"));

        assert!(!utterances[1].has_audio_clip);
        assert!(utterances[2].has_audio_clip);
        assert!(utterances[3].has_audio_clip);

        // Promoted vocab_audio/ copy is completely unaffected by LRU eviction, clear_audio_cache, and delete_session.
        assert!(vocab_full.exists());
        let clip_via_utt = svc.read_audio_clip("utt-1").expect("read evicted utt via vocab fallback");
        assert_eq!(clip_via_utt.clip_id, "utt-1");
        assert_eq!(clip_via_utt.mime_type, "audio/wav");
        assert_eq!(clip_via_utt.sample_rate, CLIP_SAMPLE_RATE);
        assert!(!clip_via_utt.wav_base64.is_empty());

        let clip_data = svc.read_audio_file(&vocab_rel).expect("read vocab audio");
        assert_eq!(clip_data.mime_type, "audio/wav");
        assert_eq!(clip_data.sample_rate, CLIP_SAMPLE_RATE);
        assert!(!clip_data.wav_base64.is_empty());

        svc.clear_audio_cache().expect("clear cache");
        assert!(vocab_full.exists());

        svc.delete_session("sess-lru").expect("delete session");
        assert!(vocab_full.exists());
        assert!(!paths.audio_cache_dir.join("sess-lru").exists());
    }

    #[test]
    fn audio_cache_disabled_or_zero_quota_skips_disk_write() {
        let (_dir, _paths, config, _db, svc) = open_test_storage();

        let mut cfg = config.get().expect("get config");
        cfg.storage.retain_session_audio = false;
        config.update(cfg).expect("disable audio cache");

        svc.enqueue_begin_session(NewSessionInput {
            id: "sess-no-audio".to_string(),
            title: "无音频缓存".to_string(),
            source_label: "mic".to_string(),
            source_mode: "microphone".to_string(),
            asr_provider: "local_whisper".to_string(),
            glossary_profile_id: None,
            started_at: 5000,
        });
        svc.enqueue_final_utterance(
            NewUtteranceInput {
                id: "utt-no-audio".to_string(),
                session_id: "sess-no-audio".to_string(),
                timestamp_ms: 5500,
                duration_ms: 1000,
                text_ja: "音声は保存しない設定です".to_string(),
                tokens: Vec::new(),
                translation: None,
                created_at: 5500,
            },
            Some(make_sine_pcm(1.0, 300.0)),
        );
        svc.flush();

        let utts = svc
            .get_session_utterances("sess-no-audio", 10, 0)
            .expect("get utterances");
        assert_eq!(utts.len(), 1);
        assert!(!utts[0].has_audio_clip);
        assert_eq!(svc.get_audio_cache_stats().unwrap().clip_count, 0);
    }

    #[test]
    fn path_traversal_is_rejected_for_managed_audio_paths() {
        let (_dir, paths, _cfg, _db, _svc) = open_test_storage();

        for bad in [
            "../config.json",
            "audio_cache/../../secret.txt",
            "vocab_audio/../audio_cache/a.wav",
            "models/foo.bin",
            "/etc/passwd",
            "C:\\Windows\\win.ini",
        ] {
            assert!(
                resolve_managed_audio_path(&paths, bad).is_err(),
                "expected path traversal rejection for {bad:?}"
            );
        }
    }

    #[test]
    fn export_srt_and_markdown_formats() {
        let (dir, _paths, _cfg, _db, svc) = open_test_storage();

        let base_ts = 1_765_000_000_000_i64;
        svc.enqueue_begin_session(NewSessionInput {
            id: "sess-exp".to_string(),
            title: "偶像 MC 片段".to_string(),
            source_label: "chrome.exe".to_string(),
            source_mode: "process_loopback".to_string(),
            asr_provider: "local_whisper".to_string(),
            glossary_profile_id: None,
            started_at: base_ts,
        });
        svc.enqueue_final_utterance(
            NewUtteranceInput {
                id: "utt-e1".to_string(),
                session_id: "sess-exp".to_string(),
                timestamp_ms: base_ts + 1_500,
                duration_ms: 2_300,
                text_ja: "こんばんは！みんな元気？".to_string(),
                tokens: Vec::new(),
                translation: Some("晚上好！大家还好吗？".to_string()),
                created_at: base_ts + 1_500,
            },
            None,
        );
        svc.enqueue_final_utterance(
            NewUtteranceInput {
                id: "utt-e2".to_string(),
                session_id: "sess-exp".to_string(),
                timestamp_ms: base_ts + 5_000,
                duration_ms: 1_800,
                text_ja: "次の曲に行きましょう！".to_string(),
                tokens: Vec::new(),
                translation: Some("让我们进入下一首歌吧！".to_string()),
                created_at: base_ts + 5_000,
            },
            None,
        );
        svc.flush();

        // Bilingual SRT
        let srt_path = dir.path().join("export_bilingual.srt");
        let srt_res = svc
            .export_session("sess-exp", ExportFormat::Srt, true, &srt_path)
            .expect("export bilingual srt");
        assert_eq!(srt_res.utterance_count, 2);
        let srt_content = fs::read_to_string(&srt_path).expect("read srt");
        assert!(srt_content.contains("1\n00:00:01,500 --> 00:00:03,800\nこんばんは！みんな元気？\n晚上好！大家还好吗？\n"));
        assert!(srt_content.contains("2\n00:00:05,000 --> 00:00:06,800\n次の曲に行きましょう！\n让我们进入下一首歌吧！\n"));

        // Original-only SRT
        let srt_ja_path = dir.path().join("export_ja.srt");
        svc.export_session("sess-exp", ExportFormat::Srt, false, &srt_ja_path)
            .expect("export ja-only srt");
        let srt_ja = fs::read_to_string(&srt_ja_path).expect("read ja srt");
        assert!(srt_ja.contains("こんばんは！みんな元気？"));
        assert!(!srt_ja.contains("晚上好！大家还好吗？"));

        // Markdown
        let md_path = dir.path().join("export.md");
        let md_res = svc
            .export_session("sess-exp", ExportFormat::Markdown, true, &md_path)
            .expect("export md");
        assert_eq!(md_res.utterance_count, 2);
        let md_content = fs::read_to_string(&md_path).expect("read md");
        assert!(md_content.contains("# 偶像 MC 片段"));
        assert!(md_content.contains("### [00:01]"));
        assert!(md_content.contains("こんばんは！みんな元気？"));
        assert!(md_content.contains("> 晚上好！大家还好吗？"));
    }

    #[test]
    fn delete_session_refuses_active_live_session_until_cleared() {
        let (_dir, _paths, _cfg, _db, svc) = open_test_storage();

        svc.set_live_session(Some("sess-active".to_string()));
        svc.enqueue_begin_session(NewSessionInput {
            id: "sess-active".to_string(),
            title: "实时场次".to_string(),
            source_label: "chrome.exe".to_string(),
            source_mode: "process_loopback".to_string(),
            asr_provider: "local_whisper".to_string(),
            glossary_profile_id: None,
            started_at: 1000,
        });
        svc.flush();

        let err = svc
            .delete_session("sess-active")
            .expect_err("must reject deleting active live session");
        assert!(matches!(err, AppError::InvalidInput(_)));

        svc.clear_live_session("sess-active");
        svc.delete_session("sess-active")
            .expect("delete succeeds after live session ends");
    }

    #[test]
    fn save_utterance_db_failure_cleans_up_staged_audio_clip() {
        let (_dir, paths, _cfg, _db, svc) = open_test_storage();

        // Missing parent session triggers SQLite foreign-key failure.
        svc.enqueue_final_utterance(
            NewUtteranceInput {
                id: "utt-orphan".to_string(),
                session_id: "sess-nonexistent".to_string(),
                timestamp_ms: 1000,
                duration_ms: 1000,
                text_ja: "存在しないセッション".to_string(),
                tokens: Vec::new(),
                translation: None,
                created_at: 1000,
            },
            Some(make_sine_pcm(1.0, 440.0)),
        );
        svc.flush();

        let session_dir = paths.audio_cache_dir.join("sess-nonexistent");
        assert!(
            !session_dir.exists(),
            "staged audio file/dir must be cleaned up when DB insert fails"
        );
    }

    #[test]
    fn ima_adpcm_rejects_inflated_samples_per_block_header() {
        let mut bad_wav = encode_ima_adpcm_wav(&make_sine_pcm(0.1, 440.0), CLIP_SAMPLE_RATE);
        // Set block_align = 4 (max_spb = 1) and samples_per_block = 65535 inside fmt chunk.
        // Header layout: RIFF(12) + "fmt "(4) + size(4) = offset 20 for fmt payload.
        bad_wav[32..34].copy_from_slice(&4u16.to_le_bytes()); // block_align
        bad_wav[38..40].copy_from_slice(&65535u16.to_le_bytes()); // samples_per_block

        let err = decode_wav_to_pcm16(&bad_wav)
            .expect_err("must reject samples_per_block exceeding IMA block capacity");
        assert!(matches!(err, AppError::InvalidInput(_)));
    }

    #[test]
    fn export_sanitizes_srt_blank_lines_and_markdown_structure() {
        let session = SessionSummary {
            id: "sess-fmt".to_string(),
            title: "标题第一行\n# 注入标题".to_string(),
            source_label: "obs\n- 注入列表".to_string(),
            source_mode: "system_device".to_string(),
            asr_provider: "deepgram".to_string(),
            glossary_profile_id: None,
            started_at: 1_765_000_000_000,
            ended_at: None,
            utterance_count: 1,
        };
        let utts = vec![UtteranceRecord {
            id: "utt-fmt".to_string(),
            session_id: "sess-fmt".to_string(),
            timestamp_ms: 1_765_000_001_000,
            duration_ms: 1500,
            text_ja: "# 見出し風\n\n   \n> 引用風".to_string(),
            tokens: Vec::new(),
            translation: Some("---\n\n第一行\n```code".to_string()),
            audio_clip_path: None,
            audio_clip_bytes: 0,
            has_audio_clip: false,
            created_at: 1_765_000_001_000,
        }];

        let srt = format_srt(&utts, session.started_at, true);
        // Inside cue 1 there must be no empty lines separating text lines.
        assert!(srt.contains("1\n00:00:01,000 --> 00:00:02,500\n# 見出し風\n> 引用風\n---\n第一行\n```code\n\n"));

        let md = format_markdown(&session, &utts, true);
        assert!(md.starts_with("# 标题第一行 # 注入标题\n"));
        assert!(md.contains("- **音频来源**: obs - 注入列表 (`system_device`)\n"));
        assert!(md.contains("\\# 見出し風\n"));
        assert!(md.contains("\\> 引用風\n"));
        assert!(md.contains("> \\---\n>\n> 第一行\n> \\```code\n"));
    }
}
