use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use tokio::sync::{watch, Semaphore};
use tokio::task::AbortHandle;
use tracing::{debug, warn};

use crate::asr::cloud_common::ConnectionTestResult;
use crate::config::{AppConfig, ConfigStore, LlmProfileConfig, LlmProviderEndpoint};
use crate::error::{AppError, AppResult};
use crate::glossary::GlossaryStore;
use crate::translate::{
    ContextTurn, OpenAiCompatLlmClient, TranslationDeltaEvent, TranslationEventSink,
    TranslationProvider, TranslationRequest, TranslationRole,
};

pub const MAX_CONCURRENT_TRANSLATIONS: usize = 3;
pub const MAX_CONTEXT_WINDOW: usize = 10;

#[derive(Debug, Clone)]
pub struct EffectiveRealtimeConfig {
    pub enabled: bool,
    pub target_language: String,
    pub profile: LlmProfileConfig,
    pub glossary_profile_id: Option<String>,
}

#[derive(Debug, Clone)]
struct ContextEntry {
    utterance_id: String,
    text_ja: String,
    translation: Option<String>,
}

enum TaskAbortHandle {
    Tokio(AbortHandle),
    Tauri(tauri::async_runtime::JoinHandle<()>),
}

impl TaskAbortHandle {
    fn abort(&self) {
        match self {
            Self::Tokio(h) => h.abort(),
            Self::Tauri(h) => h.abort(),
        }
    }
}

struct InFlightTask {
    task_id: u64,
    cancel_tx: watch::Sender<bool>,
    abort_handle: Option<TaskAbortHandle>,
}

/// Resolves the effective real-time translation configuration by merging global
/// `TranslationSettings` with the active `ScenePreset` overrides (if any).
pub fn resolve_effective_realtime_config(cfg: &AppConfig) -> EffectiveRealtimeConfig {
    let active_preset = cfg
        .scene_presets
        .iter()
        .find(|p| p.id == cfg.active_scene_preset_id);

    let enabled =
        cfg.translation.enabled && active_preset.map(|p| p.translation_enabled).unwrap_or(true);

    let mut profile = cfg.translation.realtime_model.clone();
    let mut target_language = cfg.translation.target_language.clone();
    let mut glossary_profile_id = None;

    if let Some(preset) = active_preset {
        glossary_profile_id = preset
            .glossary_profile_id
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string);

        if let Some(provider_id) = preset
            .translation_provider_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            if let Some(endpoint) = cfg
                .translation
                .providers
                .iter()
                .find(|ep| ep.id == provider_id)
            {
                profile.id = endpoint.id.clone();
                profile.name = endpoint.name.clone();
                profile.base_url = endpoint.base_url.clone();
                profile.api_key = endpoint.api_key.clone();
                if !endpoint.default_model.trim().is_empty() {
                    profile.model = endpoint.default_model.clone();
                }
            } else {
                warn!(
                    scene_id = %preset.id,
                    provider_id = %provider_id,
                    "Scene preset references unknown translation provider; falling back to global realtime_model"
                );
            }
        }

        if let Some(model_override) = preset
            .translation_model_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            profile.model = model_override.to_string();
        }

        if let Some(lang_override) = preset
            .target_language_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            target_language = lang_override.to_string();
        }

        if let Some(prompt_override) = preset
            .system_prompt_override
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            profile.system_prompt = prompt_override.to_string();
        }
    }

    EffectiveRealtimeConfig {
        enabled,
        target_language,
        profile,
        glossary_profile_id,
    }
}

/// Resolves the effective AI context explanation profile (`T09` & `translate_test_profile("explain")`).
///
/// When `explain_follows_realtime` is enabled, inherits `base_url` / `api_key` / `model` from
/// `realtime_model` while keeping `explain_model`'s dedicated `system_prompt` and sampling params.
pub fn resolve_effective_explain_config(cfg: &AppConfig) -> LlmProfileConfig {
    let mut profile = cfg.translation.explain_model.clone();
    if cfg.translation.explain_follows_realtime {
        profile.base_url = cfg.translation.realtime_model.base_url.clone();
        profile.api_key = cfg.translation.realtime_model.api_key.clone();
        profile.model = cfg.translation.realtime_model.model.clone();
    }
    profile
}

/// Real-time subtitle translation coordinator handling scene overrides, sliding context window,
/// active glossary injection, bounded concurrency, per-utterance deduplication, and cancellation.
pub struct TranslationService {
    config: Arc<ConfigStore>,
    glossary: GlossaryStore,
    llm_client: Arc<OpenAiCompatLlmClient>,
    provider: Arc<dyn TranslationProvider>,
    event_sink: Arc<dyn TranslationEventSink>,
    concurrency: Arc<Semaphore>,
    context_history: Arc<Mutex<VecDeque<ContextEntry>>>,
    in_flight: Arc<Mutex<HashMap<String, InFlightTask>>>,
    last_scene_preset_id: Mutex<String>,
    generation: Arc<AtomicU64>,
    next_task_id: AtomicU64,
}

impl TranslationService {
    pub fn new(
        config: Arc<ConfigStore>,
        glossary: GlossaryStore,
        event_sink: Arc<dyn TranslationEventSink>,
    ) -> AppResult<Self> {
        let llm_client = Arc::new(OpenAiCompatLlmClient::new()?);
        let provider: Arc<dyn TranslationProvider> = llm_client.clone();
        Ok(Self::with_provider(
            config, glossary, llm_client, provider, event_sink,
        ))
    }

    pub fn with_provider(
        config: Arc<ConfigStore>,
        glossary: GlossaryStore,
        llm_client: Arc<OpenAiCompatLlmClient>,
        provider: Arc<dyn TranslationProvider>,
        event_sink: Arc<dyn TranslationEventSink>,
    ) -> Self {
        let initial_scene_id = config
            .get()
            .map(|c| c.active_scene_preset_id)
            .unwrap_or_default();
        Self {
            config,
            glossary,
            llm_client,
            provider,
            event_sink,
            concurrency: Arc::new(Semaphore::new(MAX_CONCURRENT_TRANSLATIONS)),
            context_history: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_CONTEXT_WINDOW))),
            in_flight: Arc::new(Mutex::new(HashMap::new())),
            last_scene_preset_id: Mutex::new(initial_scene_id),
            generation: Arc::new(AtomicU64::new(1)),
            next_task_id: AtomicU64::new(1),
        }
    }

    /// Exposes the shared pooled OpenAI-compatible HTTP/SSE client for reuse by `T09`.
    pub fn llm_client(&self) -> Arc<OpenAiCompatLlmClient> {
        Arc::clone(&self.llm_client)
    }

    /// Enqueues a finalized Japanese utterance from the real-time ASR pipeline for streaming
    /// translation without blocking the caller.
    pub fn enqueue_final_utterance(self: &Arc<Self>, utterance_id: String, text_ja: String) {
        let trimmed = text_ja.trim().to_string();
        if trimmed.is_empty() || utterance_id.trim().is_empty() {
            return;
        }

        let cfg = match self.config.get() {
            Ok(c) => c,
            Err(err) => {
                warn!(error = %err, "Failed to read config for real-time translation");
                return;
            }
        };

        let effective = resolve_effective_realtime_config(&cfg);
        if !effective.enabled {
            return;
        }

        let generation_at_start = self.generation.load(Ordering::Acquire);
        let (task_id, cancel_tx, cancel_rx) = self.register_in_flight(&utterance_id, None);
        let service = Arc::clone(self);
        let utt_id_for_task = utterance_id.clone();

        let spawn_fut = async move {
            let _ = service
                .execute_translation(
                    utt_id_for_task,
                    trimmed,
                    effective,
                    generation_at_start,
                    task_id,
                    cancel_rx,
                )
                .await;
        };

        let abort_handle = match tokio::runtime::Handle::try_current() {
            Ok(handle) => TaskAbortHandle::Tokio(handle.spawn(spawn_fut).abort_handle()),
            Err(_) => TaskAbortHandle::Tauri(tauri::async_runtime::spawn(spawn_fut)),
        };

        // Store the abort handle if this task is still the active entry for `utterance_id`.
        if let Ok(mut map) = self.in_flight.lock() {
            if let Some(entry) = map.get_mut(&utterance_id) {
                if entry.task_id == task_id {
                    entry.abort_handle = Some(abort_handle);
                    return;
                }
            }
        }
        // Task was already superseded or cancelled before handle registration.
        let _ = cancel_tx.send(true);
        abort_handle.abort();
    }

    /// Manually translates (or re-translates) a single Japanese utterance using the current
    /// effective config, active glossary, and sliding context window, while emitting live
    /// `subtitle:translation` delta events.
    pub async fn translate_sentence_manual(
        &self,
        utterance_id: String,
        text_ja: String,
    ) -> AppResult<String> {
        let trimmed = text_ja.trim().to_string();
        if trimmed.is_empty() {
            return Err(AppError::InvalidInput(
                "text_ja cannot be empty".to_string(),
            ));
        }
        let utt_id = if utterance_id.trim().is_empty() {
            uuid::Uuid::new_v4().to_string()
        } else {
            utterance_id
        };

        let cfg = self.config.get()?;
        let effective = resolve_effective_realtime_config(&cfg);
        let generation_at_start = self.generation.load(Ordering::Acquire);
        let (task_id, _cancel_tx, cancel_rx) = self.register_in_flight(&utt_id, None);

        self.execute_translation(
            utt_id,
            trimmed,
            effective,
            generation_at_start,
            task_id,
            cancel_rx,
        )
        .await
    }

    /// Tests connectivity independently for either the `realtime` or `explain` profile slot.
    pub async fn test_profile(&self, role: TranslationRole) -> AppResult<ConnectionTestResult> {
        let cfg = self.config.get()?;
        let profile = match role {
            TranslationRole::Realtime => cfg.translation.realtime_model.clone(),
            TranslationRole::Explain => resolve_effective_explain_config(&cfg),
        };
        Ok(self.llm_client.test_connection(&profile, role.as_str()).await)
    }

    /// Tests connectivity for a standalone provider endpoint entry from `TranslationSettings.providers`.
    pub async fn test_endpoint(&self, endpoint: &LlmProviderEndpoint) -> ConnectionTestResult {
        let label = if endpoint.name.trim().is_empty() {
            endpoint.id.as_str()
        } else {
            endpoint.name.as_str()
        };
        let profile = LlmProfileConfig {
            id: endpoint.id.clone(),
            name: endpoint.name.clone(),
            base_url: endpoint.base_url.clone(),
            api_key: endpoint.api_key.clone(),
            model: endpoint.default_model.clone(),
            system_prompt: String::new(),
            temperature: 0.2,
            top_p: None,
            max_tokens: Some(16),
            timeout_ms: 15_000,
            context_window_sentences: 0,
        };
        self.llm_client.test_connection(&profile, label).await
    }

    /// Called whenever `AppConfig` is updated; cancels in-flight translations if disabled
    /// and clears stale sliding context when switching to a different scene preset.
    pub fn on_config_updated(&self, cfg: &AppConfig) {
        if let Ok(mut last_scene) = self.last_scene_preset_id.lock() {
            if *last_scene != cfg.active_scene_preset_id {
                *last_scene = cfg.active_scene_preset_id.clone();
                self.clear_context();
            }
        }
        if !resolve_effective_realtime_config(cfg).enabled {
            self.cancel_all();
        }
    }

    /// Immediately cancels all in-flight translation tasks (e.g. when stopping ASR capture,
    /// disabling translation, or shutting down the app).
    pub fn cancel_all(&self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        let drained: Vec<(String, InFlightTask)> = {
            let Ok(mut map) = self.in_flight.lock() else {
                return;
            };
            map.drain().collect()
        };

        for (utterance_id, task) in drained {
            let _ = task.cancel_tx.send(true);
            if let Some(handle) = task.abort_handle {
                handle.abort();
            }
            // Clear any active streaming indicator on the UI without surfacing an error.
            self.event_sink.on_delta(TranslationDeltaEvent {
                utterance_id,
                delta: String::new(),
                full_text: String::new(),
                is_done: true,
                error: None,
            });
        }
    }

    /// Clears the sliding context history (typically on session end).
    pub fn clear_context(&self) {
        if let Ok(mut history) = self.context_history.lock() {
            history.clear();
        }
    }

    /// Returns a snapshot of the current sliding context turns (for diagnostics/tests).
    pub fn context_snapshot(&self) -> Vec<ContextTurn> {
        let Ok(history) = self.context_history.lock() else {
            return Vec::new();
        };
        history
            .iter()
            .map(|e| ContextTurn {
                text_ja: e.text_ja.clone(),
                translation: e.translation.clone(),
            })
            .collect()
    }

    fn register_in_flight(
        &self,
        utterance_id: &str,
        abort_handle: Option<TaskAbortHandle>,
    ) -> (u64, watch::Sender<bool>, watch::Receiver<bool>) {
        let task_id = self.next_task_id.fetch_add(1, Ordering::Relaxed);
        let (cancel_tx, cancel_rx) = watch::channel(false);

        if let Ok(mut map) = self.in_flight.lock() {
            if let Some(prev) = map.insert(
                utterance_id.to_string(),
                InFlightTask {
                    task_id,
                    cancel_tx: cancel_tx.clone(),
                    abort_handle,
                },
            ) {
                let _ = prev.cancel_tx.send(true);
                if let Some(handle) = prev.abort_handle {
                    handle.abort();
                }
            }
        }

        (task_id, cancel_tx, cancel_rx)
    }

    fn remove_in_flight(&self, utterance_id: &str, task_id: u64) {
        if let Ok(mut map) = self.in_flight.lock() {
            if map.get(utterance_id).is_some_and(|t| t.task_id == task_id) {
                map.remove(utterance_id);
            }
        }
    }

    fn snapshot_and_record_utterance(
        &self,
        utterance_id: &str,
        text_ja: &str,
        window_size: usize,
    ) -> Vec<ContextTurn> {
        let clamped_window = window_size.min(MAX_CONTEXT_WINDOW);
        let Ok(mut history) = self.context_history.lock() else {
            return Vec::new();
        };

        let context: Vec<ContextTurn> = if clamped_window == 0 {
            Vec::new()
        } else {
            let candidates: Vec<&ContextEntry> = history
                .iter()
                .filter(|e| e.utterance_id != utterance_id)
                .collect();
            let start = candidates.len().saturating_sub(clamped_window);
            candidates[start..]
                .iter()
                .map(|e| ContextTurn {
                    text_ja: e.text_ja.clone(),
                    translation: e.translation.clone(),
                })
                .collect()
        };

        if let Some(existing) = history.iter_mut().find(|e| e.utterance_id == utterance_id) {
            existing.text_ja = text_ja.to_string();
        } else {
            if history.len() >= MAX_CONTEXT_WINDOW {
                history.pop_front();
            }
            history.push_back(ContextEntry {
                utterance_id: utterance_id.to_string(),
                text_ja: text_ja.to_string(),
                translation: None,
            });
        }

        context
    }

    fn record_completed_translation(&self, utterance_id: &str, translation: &str) {
        if translation.trim().is_empty() {
            return;
        }
        if let Ok(mut history) = self.context_history.lock() {
            if let Some(entry) = history.iter_mut().find(|e| e.utterance_id == utterance_id) {
                entry.translation = Some(translation.to_string());
            }
        }
    }

    async fn load_glossary_block(&self, preset_glossary_id: Option<String>) -> String {
        let glossary = self.glossary.clone();
        match tokio::task::spawn_blocking(move || {
            if let Some(pid) = preset_glossary_id {
                if let Ok(Some(formatted)) = glossary.format_profile_for_translation_prompt(&pid) {
                    return formatted;
                }
            }
            glossary.format_for_translation_prompt().unwrap_or_default()
        })
        .await
        {
            Ok(block) => block,
            Err(err) => {
                warn!(error = %err, "Failed to load active glossary for translation");
                String::new()
            }
        }
    }

    async fn execute_translation(
        &self,
        utterance_id: String,
        text_ja: String,
        effective: EffectiveRealtimeConfig,
        generation_at_start: u64,
        task_id: u64,
        mut cancel_rx: watch::Receiver<bool>,
    ) -> AppResult<String> {
        let context = self.snapshot_and_record_utterance(
            &utterance_id,
            &text_ja,
            effective.profile.context_window_sentences,
        );
        let glossary_block = self.load_glossary_block(effective.glossary_profile_id).await;

        let is_stale = |rx: &watch::Receiver<bool>| -> bool {
            *rx.borrow() || self.generation.load(Ordering::Acquire) != generation_at_start
        };

        if is_stale(&cancel_rx) {
            self.remove_in_flight(&utterance_id, task_id);
            return Err(AppError::Translation("cancelled".to_string()));
        }

        let _permit = tokio::select! {
            biased;
            _ = cancel_rx.wait_for(|&c| c) => {
                self.remove_in_flight(&utterance_id, task_id);
                return Err(AppError::Translation("cancelled".to_string()));
            }
            permit = self.concurrency.clone().acquire_owned() => match permit {
                Ok(p) => p,
                Err(_) => {
                    self.remove_in_flight(&utterance_id, task_id);
                    return Err(AppError::Translation("translation semaphore closed".to_string()));
                }
            }
        };

        if is_stale(&cancel_rx) {
            self.remove_in_flight(&utterance_id, task_id);
            return Err(AppError::Translation("cancelled".to_string()));
        }

        let req = TranslationRequest {
            utterance_id: utterance_id.clone(),
            text_ja,
            target_language: effective.target_language,
            context,
            glossary_block,
        };

        let accumulated = Arc::new(Mutex::new(String::new()));
        let acc_for_cb = Arc::clone(&accumulated);
        let sink_for_cb = Arc::clone(&self.event_sink);
        let utt_for_cb = utterance_id.clone();
        let gen_for_cb = Arc::clone(&self.generation);
        let cancel_for_cb = cancel_rx.clone();

        let on_delta: Box<dyn Fn(String) + Send + Sync> = Box::new(move |delta: String| {
            if delta.is_empty()
                || *cancel_for_cb.borrow()
                || gen_for_cb.load(Ordering::Acquire) != generation_at_start
            {
                return;
            }
            let full_text = match acc_for_cb.lock() {
                Ok(mut guard) => {
                    guard.push_str(&delta);
                    guard.clone()
                }
                Err(_) => return,
            };
            sink_for_cb.on_delta(TranslationDeltaEvent {
                utterance_id: utt_for_cb.clone(),
                delta,
                full_text,
                is_done: false,
                error: None,
            });
        });

        let translate_fut = self
            .provider
            .translate_stream(req, &effective.profile, on_delta);

        let result = tokio::select! {
            biased;
            _ = cancel_rx.wait_for(|&c| c) => Err(AppError::Translation("cancelled".to_string())),
            res = translate_fut => res,
        };

        self.remove_in_flight(&utterance_id, task_id);

        if is_stale(&cancel_rx) {
            return Err(AppError::Translation("cancelled".to_string()));
        }

        match result {
            Ok(final_raw) => {
                let final_text = final_raw.trim().to_string();
                self.record_completed_translation(&utterance_id, &final_text);
                self.event_sink.on_delta(TranslationDeltaEvent {
                    utterance_id: utterance_id.clone(),
                    delta: String::new(),
                    full_text: final_text.clone(),
                    is_done: true,
                    error: None,
                });
                debug!(
                    utterance_id = %utterance_id,
                    model = %effective.profile.model,
                    chars = final_text.chars().count(),
                    "Finalized subtitle translation"
                );
                Ok(final_text)
            }
            Err(err) => {
                let err_msg = err.to_string();
                let partial = accumulated
                    .lock()
                    .map(|g| g.trim().to_string())
                    .unwrap_or_default();
                warn!(
                    utterance_id = %utterance_id,
                    model = %effective.profile.model,
                    error = %err_msg,
                    "Subtitle translation failed"
                );
                self.event_sink.on_delta(TranslationDeltaEvent {
                    utterance_id,
                    delta: String::new(),
                    full_text: partial,
                    is_done: true,
                    error: Some(err_msg),
                });
                Err(err)
            }
        }
    }
}

impl Drop for TranslationService {
    fn drop(&mut self) {
        self.generation.fetch_add(1, Ordering::AcqRel);
        if let Ok(mut map) = self.in_flight.lock() {
            for (_, task) in map.drain() {
                let _ = task.cancel_tx.send(true);
                if let Some(handle) = task.abort_handle {
                    handle.abort();
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::Duration;

    use serde_json::Value;
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::config::LlmProviderEndpoint;
    use crate::db::Database;
    use crate::glossary::UpsertGlossaryEntryInput;
    use crate::translate::list_llm_presets;

    #[derive(Default)]
    struct RecordingSink {
        events: Mutex<Vec<TranslationDeltaEvent>>,
    }

    impl RecordingSink {
        fn snapshot(&self) -> Vec<TranslationDeltaEvent> {
            self.events.lock().unwrap().clone()
        }
    }

    impl TranslationEventSink for RecordingSink {
        fn on_delta(&self, event: TranslationDeltaEvent) {
            self.events.lock().unwrap().push(event);
        }
    }

    struct CapturedHttpRequest {
        path: String,
        auth_header: Option<String>,
        body: Value,
    }

    /// Spawns a lightweight local OpenAI-compatible HTTP/SSE server for deterministic tests.
    async fn spawn_mock_openai_server<F>(
        handler: F,
    ) -> (String, Arc<Mutex<Vec<CapturedHttpRequest>>>, tokio::task::JoinHandle<()>)
    where
        F: Fn(&CapturedHttpRequest) -> MockHttpResponse + Send + Sync + 'static,
    {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_clone = Arc::clone(&captured);
        let handler = Arc::new(handler);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let captured = Arc::clone(&captured_clone);
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let mut buf = Vec::new();
                    let mut tmp = [0u8; 4096];
                    let mut header_end = None;
                    let mut content_len = 0usize;

                    loop {
                        let Ok(n) = socket.read(&mut tmp).await else {
                            return;
                        };
                        if n == 0 {
                            break;
                        }
                        buf.extend_from_slice(&tmp[..n]);
                        if header_end.is_none() {
                            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                                header_end = Some(pos + 4);
                                let headers_str = String::from_utf8_lossy(&buf[..pos]);
                                for line in headers_str.lines() {
                                    if let Some((k, v)) = line.split_once(':') {
                                        if k.trim().eq_ignore_ascii_case("content-length") {
                                            content_len = v.trim().parse().unwrap_or(0);
                                        }
                                    }
                                }
                            }
                        }
                        if let Some(end) = header_end {
                            if buf.len() >= end + content_len {
                                break;
                            }
                        }
                    }

                    let Some(end) = header_end else {
                        return;
                    };
                    let header_text = String::from_utf8_lossy(&buf[..end - 4]);
                    let first_line = header_text.lines().next().unwrap_or("");
                    let path = first_line
                        .split_whitespace()
                        .nth(1)
                        .unwrap_or("")
                        .to_string();
                    let auth_header = header_text.lines().find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        if k.trim().eq_ignore_ascii_case("authorization") {
                            Some(v.trim().to_string())
                        } else {
                            None
                        }
                    });
                    let body_bytes = &buf[end..end + content_len];
                    let body: Value = serde_json::from_slice(body_bytes).unwrap_or(Value::Null);

                    let req = CapturedHttpRequest {
                        path,
                        auth_header,
                        body,
                    };
                    let response = handler(&req);
                    captured.lock().unwrap().push(req);

                    match response {
                        MockHttpResponse::Sse {
                            chunks,
                            chunk_delay_ms,
                        } => {
                            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
                            let _ = socket.write_all(head.as_bytes()).await;
                            for chunk in chunks {
                                if chunk_delay_ms > 0 {
                                    tokio::time::sleep(Duration::from_millis(chunk_delay_ms)).await;
                                }
                                if socket.write_all(chunk.as_bytes()).await.is_err() {
                                    return;
                                }
                                let _ = socket.flush().await;
                            }
                        }
                        MockHttpResponse::Json { status, body } => {
                            let body_str = body.to_string();
                            let reason = match status {
                                200 => "OK",
                                401 => "Unauthorized",
                                404 => "Not Found",
                                _ => "Error",
                            };
                            let resp = format!(
                                "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                                body_str.len(),
                                body_str
                            );
                            let _ = socket.write_all(resp.as_bytes()).await;
                        }
                    }
                });
            }
        });

        (format!("http://{addr}/v1"), captured, handle)
    }

    enum MockHttpResponse {
        Sse {
            chunks: Vec<String>,
            chunk_delay_ms: u64,
        },
        Json {
            status: u16,
            body: Value,
        },
    }

    fn make_test_env() -> (tempfile::TempDir, Arc<ConfigStore>, GlossaryStore) {
        let dir = tempdir().unwrap();
        let config = Arc::new(ConfigStore::load_or_init(dir.path().join("config.json")).unwrap());
        let db = Database::open_in_memory().unwrap();
        let glossary = GlossaryStore::new(db);
        (dir, config, glossary)
    }

    #[test]
    fn scene_override_resolves_provider_model_language_and_prompt() {
        let mut cfg = AppConfig::default();
        cfg.translation.target_language = "zh-CN".to_string();
        cfg.translation.realtime_model.base_url = "https://api.openai.com/v1".to_string();
        cfg.translation.realtime_model.api_key = "sk-global".to_string();
        cfg.translation.realtime_model.model = "gpt-4o-mini".to_string();

        cfg.translation.providers.push(LlmProviderEndpoint {
            id: "deepseek".to_string(),
            name: "DeepSeek 官方".to_string(),
            base_url: "https://api.deepseek.com/v1".to_string(),
            api_key: "sk-deepseek-key".to_string(),
            default_model: "deepseek-chat".to_string(),
        });

        if let Some(idol) = cfg.scene_presets.iter_mut().find(|p| p.id == "idol_live") {
            idol.translation_provider_override = Some("deepseek".to_string());
            idol.translation_model_override = Some("deepseek-chat-v3".to_string());
            idol.target_language_override = Some("zh-TW".to_string());
            idol.system_prompt_override = Some("偶像舞台 MC 专属翻译".to_string());
            idol.glossary_profile_id = Some("gloss-idol".to_string());
        }
        cfg.active_scene_preset_id = "idol_live".to_string();

        let eff = resolve_effective_realtime_config(&cfg);
        assert!(eff.enabled);
        assert_eq!(eff.profile.base_url, "https://api.deepseek.com/v1");
        assert_eq!(eff.profile.api_key, "sk-deepseek-key");
        assert_eq!(eff.profile.model, "deepseek-chat-v3");
        assert_eq!(eff.target_language, "zh-TW");
        assert_eq!(eff.profile.system_prompt, "偶像舞台 MC 专属翻译");
        assert_eq!(eff.glossary_profile_id.as_deref(), Some("gloss-idol"));

        // Switching to a scene without overrides falls back to global realtime_model.
        cfg.active_scene_preset_id = "video".to_string();
        let fallback = resolve_effective_realtime_config(&cfg);
        assert_eq!(fallback.profile.base_url, "https://api.openai.com/v1");
        assert_eq!(fallback.profile.api_key, "sk-global");
        assert_eq!(fallback.profile.model, "gpt-4o-mini");
        assert_eq!(fallback.target_language, "zh-CN");
    }

    #[test]
    fn explain_profile_respects_follows_realtime_flag() {
        let mut cfg = AppConfig::default();
        cfg.translation.realtime_model.base_url = "http://localhost:11434/v1".to_string();
        cfg.translation.realtime_model.api_key = String::new();
        cfg.translation.realtime_model.model = "qwen2.5:7b".to_string();

        cfg.translation.explain_model.base_url = "https://api.deepseek.com/v1".to_string();
        cfg.translation.explain_model.api_key = "sk-explain".to_string();
        cfg.translation.explain_model.model = "deepseek-chat".to_string();
        cfg.translation.explain_model.system_prompt = "EXPLAIN_PROMPT".to_string();
        cfg.translation.explain_model.temperature = 0.35;

        cfg.translation.explain_follows_realtime = false;
        let independent = resolve_effective_explain_config(&cfg);
        assert_eq!(independent.base_url, "https://api.deepseek.com/v1");
        assert_eq!(independent.model, "deepseek-chat");
        assert_eq!(independent.api_key, "sk-explain");

        cfg.translation.explain_follows_realtime = true;
        let following = resolve_effective_explain_config(&cfg);
        assert_eq!(following.base_url, "http://localhost:11434/v1");
        assert_eq!(following.model, "qwen2.5:7b");
        assert_eq!(following.api_key, "");
        assert_eq!(following.system_prompt, "EXPLAIN_PROMPT");
        assert!((following.temperature - 0.35).abs() < 1e-6);
    }

    #[test]
    fn lists_builtin_llm_presets_covering_cloud_and_local() {
        let presets = list_llm_presets();
        let ids: Vec<&str> = presets.iter().map(|p| p.id.as_str()).collect();
        for required in ["deepseek", "openai", "ollama", "lm_studio", "sakura_local"] {
            assert!(ids.contains(&required), "missing preset {required}");
        }
        let ollama = presets.iter().find(|p| p.id == "ollama").unwrap();
        assert!(!ollama.requires_api_key);
        assert!(ollama.is_local);
    }

    #[tokio::test]
    async fn streams_sse_without_api_key_injects_glossary_and_sliding_context() {
        let (_dir, config, glossary) = make_test_env();
        let sink = Arc::new(RecordingSink::default());

        let (base_url, captured, server) = spawn_mock_openai_server(|req| {
            let user_text = req.body["messages"][1]["content"].as_str().unwrap_or("");
            let reply = if user_text.contains("ライブ") {
                vec![
                    "data: {\"choices\":[{\"delta\":{\"content\":\"  \\n昨天去看了\"}}]}\n\n".to_string(),
                    "data: {\"choices\":[{\"delta\":{\"content\":\"星街彗星的演唱会！\"}}]}\n\n".to_string(),
                    "data: [DONE]\n\n".to_string(),
                ]
            } else {
                vec![
                    "data: {\"choices\":[{\"delta\":{\"content\":\"真的太棒了！\"}}]}\n\n".to_string(),
                    "data: [DONE]\n\n".to_string(),
                ]
            };
            MockHttpResponse::Sse {
                chunks: reply,
                chunk_delay_ms: 5,
            }
        })
        .await;

        // Configure trailing slash + empty API key (Ollama/local zero-auth mode).
        let mut cfg = config.get().unwrap();
        cfg.translation.realtime_model.base_url = format!("{base_url}/");
        cfg.translation.realtime_model.api_key = String::new();
        cfg.translation.realtime_model.model = "sakura-7b".to_string();
        cfg.translation.realtime_model.temperature = 0.15;
        cfg.translation.realtime_model.top_p = Some(0.9);
        cfg.translation.realtime_model.max_tokens = Some(128);
        cfg.translation.realtime_model.context_window_sentences = 4;
        config.update(cfg).unwrap();

        // Populate active glossary profile.
        let prof = glossary
            .create_profile("偶像团".to_string(), "测试术语".to_string())
            .unwrap();
        glossary
            .upsert_entry(UpsertGlossaryEntryInput {
                id: None,
                profile_id: prof.id.clone(),
                term: "星街すいせい".to_string(),
                reading: None,
                translation: "星街彗星".to_string(),
                category: None,
                note: None,
                enabled: true,
            })
            .unwrap();
        glossary.set_active_profile(Some(prof.id)).unwrap();

        let service = Arc::new(
            TranslationService::new(config.clone(), glossary.clone(), sink.clone()).unwrap(),
        );

        let first = service
            .translate_sentence_manual(
                "utt-1".to_string(),
                "昨日、星街すいせいのライブに行ったよ。".to_string(),
            )
            .await
            .unwrap();
        assert_eq!(first, "昨天去看了星街彗星的演唱会！");

        let second = service
            .translate_sentence_manual("utt-2".to_string(), "本当に最高だった！".to_string())
            .await
            .unwrap();
        assert_eq!(second, "真的太棒了！");

        // Verify HTTP requests captured on the mock server.
        {
            let reqs = captured.lock().unwrap();
            assert_eq!(reqs.len(), 2);
            assert_eq!(reqs[0].path, "/v1/chat/completions");
            assert!(
                reqs[0].auth_header.is_none(),
                "empty api_key must not emit Authorization header"
            );
            assert_eq!(reqs[0].body["model"], "sakura-7b");
            assert_eq!(reqs[0].body["stream"], true);
            assert_eq!(reqs[0].body["max_tokens"], 128);
            let sys0 = reqs[0].body["messages"][0]["content"].as_str().unwrap();
            assert!(sys0.contains("- 星街すいせい -> 星街彗星"));
            assert!(!sys0.contains("最近上下文")); // first turn has empty context

            // Second request must carry turn 1 (both Japanese and Chinese translation) as context.
            let sys1 = reqs[1].body["messages"][0]["content"].as_str().unwrap();
            assert!(sys1.contains("最近上下文"));
            assert!(sys1.contains("昨日、星街すいせいのライブに行ったよ。"));
            assert!(sys1.contains("昨天去看了星街彗星的演唱会！"));
        }

        // Verify streaming delta events emitted to sink (leading whitespace trimmed).
        let events = sink.snapshot();
        let utt1_events: Vec<&TranslationDeltaEvent> = events
            .iter()
            .filter(|e| e.utterance_id == "utt-1")
            .collect();
        assert_eq!(utt1_events.len(), 3); // 2 deltas + 1 final
        assert_eq!(utt1_events[0].delta, "昨天去看了");
        assert!(!utt1_events[0].is_done);
        assert_eq!(utt1_events[1].full_text, "昨天去看了星街彗星的演唱会！");
        assert!(utt1_events[2].is_done);
        assert!(utt1_events[2].error.is_none());

        // Switching context_window_sentences to 0 immediately omits context on next sentence.
        let mut cfg2 = config.get().unwrap();
        cfg2.translation.realtime_model.context_window_sentences = 0;
        config.update(cfg2).unwrap();

        let _ = service
            .translate_sentence_manual("utt-3".to_string(), "また行きたいな。".to_string())
            .await
            .unwrap();
        {
            let reqs = captured.lock().unwrap();
            let sys2 = reqs[2].body["messages"][0]["content"].as_str().unwrap();
            assert!(!sys2.contains("最近上下文"));
        }

        server.abort();
    }

    #[tokio::test]
    async fn independent_dual_role_connection_tests_hit_distinct_configs() {
        let (_dir, config, glossary) = make_test_env();
        let sink = Arc::new(RecordingSink::default());

        let (rt_url, rt_reqs, rt_server) = spawn_mock_openai_server(|req| {
            if req.auth_header.as_deref() == Some("Bearer sk-realtime-ok") {
                MockHttpResponse::Json {
                    status: 200,
                    body: serde_json::json!({
                        "choices": [{"message": {"content": "OK"}}]
                    }),
                }
            } else {
                MockHttpResponse::Json {
                    status: 401,
                    body: serde_json::json!({
                        "error": {"message": "bad key sk-realtime-bad"}
                    }),
                }
            }
        })
        .await;

        let (ex_url, ex_reqs, ex_server) = spawn_mock_openai_server(|req| {
            if req.auth_header.as_deref() == Some("Bearer sk-explain-ok") {
                MockHttpResponse::Json {
                    status: 200,
                    body: serde_json::json!({
                        "choices": [{"message": {"content": "OK"}}]
                    }),
                }
            } else {
                MockHttpResponse::Json {
                    status: 401,
                    body: serde_json::json!({
                        "error": {"message": "invalid api key sk-explain-wrong"}
                    }),
                }
            }
        })
        .await;

        let mut cfg = config.get().unwrap();
        cfg.translation.realtime_model.base_url = rt_url;
        cfg.translation.realtime_model.api_key = "sk-realtime-ok".to_string();
        cfg.translation.realtime_model.model = "rt-model".to_string();

        cfg.translation.explain_model.base_url = ex_url;
        cfg.translation.explain_model.api_key = "sk-explain-wrong".to_string();
        cfg.translation.explain_model.model = "ex-model".to_string();
        cfg.translation.explain_follows_realtime = false;
        config.update(cfg).unwrap();

        let service = TranslationService::new(config.clone(), glossary, sink).unwrap();

        let rt_res = service.test_profile(TranslationRole::Realtime).await.unwrap();
        assert!(rt_res.ok, "expected realtime ok: {rt_res:?}");
        assert_eq!(rt_res.provider, "realtime");
        assert_eq!(rt_res.status_code, Some(200));

        let ex_res = service.test_profile(TranslationRole::Explain).await.unwrap();
        assert!(!ex_res.ok, "expected explain auth failure: {ex_res:?}");
        assert_eq!(ex_res.provider, "explain");
        assert_eq!(ex_res.status_code, Some(401));
        assert!(
            !ex_res.message.contains("sk-explain-wrong"),
            "error message leaked raw API key: {}",
            ex_res.message
        );

        assert_eq!(rt_reqs.lock().unwrap().len(), 1);
        assert_eq!(rt_reqs.lock().unwrap()[0].body["model"], "rt-model");
        assert_eq!(ex_reqs.lock().unwrap().len(), 1);
        assert_eq!(ex_reqs.lock().unwrap()[0].body["model"], "ex-model");

        rt_server.abort();
        ex_server.abort();
    }

    #[tokio::test]
    async fn cancels_in_flight_translations_and_limits_concurrency() {
        let (_dir, config, glossary) = make_test_env();
        let sink = Arc::new(RecordingSink::default());

        let active_count = Arc::new(AtomicUsize::new(0));
        let max_seen = Arc::new(AtomicUsize::new(0));

        struct SlowMockProvider {
            active: Arc<AtomicUsize>,
            max_seen: Arc<AtomicUsize>,
        }

        #[async_trait::async_trait]
        impl TranslationProvider for SlowMockProvider {
            async fn translate_stream(
                &self,
                req: TranslationRequest,
                _profile: &LlmProfileConfig,
                on_delta: Box<dyn Fn(String) + Send + Sync>,
            ) -> Result<String, AppError> {
                let cur = self.active.fetch_add(1, Ordering::SeqCst) + 1;
                self.max_seen.fetch_max(cur, Ordering::SeqCst);
                on_delta(format!("译:{}", req.utterance_id));
                tokio::time::sleep(Duration::from_millis(80)).await;
                self.active.fetch_sub(1, Ordering::SeqCst);
                Ok(format!("译:{}", req.utterance_id))
            }
        }

        let llm_client = Arc::new(OpenAiCompatLlmClient::new().unwrap());
        let provider = Arc::new(SlowMockProvider {
            active: Arc::clone(&active_count),
            max_seen: Arc::clone(&max_seen),
        });
        let service = Arc::new(TranslationService::with_provider(
            config,
            glossary,
            llm_client,
            provider,
            sink.clone(),
        ));

        // Enqueue 5 utterances concurrently: concurrency must stay <= MAX_CONCURRENT_TRANSLATIONS (3).
        for i in 1..=5 {
            service.enqueue_final_utterance(format!("u-{i}"), format!("テスト{i}"));
        }

        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(
            max_seen.load(Ordering::SeqCst) <= MAX_CONCURRENT_TRANSLATIONS,
            "exceeded concurrency cap: {}",
            max_seen.load(Ordering::SeqCst)
        );
        let events = sink.snapshot();
        for i in 1..=5 {
            let utt = format!("u-{i}");
            assert!(
                events
                    .iter()
                    .any(|e| e.utterance_id == utt && e.is_done && e.full_text == format!("译:{utt}")),
                "missing finalized translation for {utt}"
            );
        }

        // Now enqueue slow items and cancel immediately.
        service.enqueue_final_utterance("cancel-1".to_string(), "キャンセルテスト".to_string());
        tokio::time::sleep(Duration::from_millis(15)).await;
        service.cancel_all();
        tokio::time::sleep(Duration::from_millis(120)).await;

        let cancel_events: Vec<TranslationDeltaEvent> = sink
            .snapshot()
            .into_iter()
            .filter(|e| e.utterance_id == "cancel-1")
            .collect();
        // Last event for cancel-1 must be the clean cancellation done event with no error.
        assert!(cancel_events
            .last()
            .is_some_and(|e| e.is_done && e.error.is_none() && e.full_text.is_empty()));
    }
}
