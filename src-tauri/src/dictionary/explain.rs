use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use tokio::sync::watch;
use tokio::task::AbortHandle;
use tracing::{debug, warn};

use crate::config::{AppConfig, ConfigStore, LlmProfileConfig};
use crate::dictionary::{AiExplainDeltaEvent, AiExplainRequest, DictionaryEventSink};
use crate::error::{AppError, AppResult};
use crate::glossary::GlossaryStore;
use crate::translate::{
    render_system_prompt, resolve_effective_explain_config, resolve_effective_realtime_config,
    ChatMessage, OpenAiCompatLlmClient,
};

enum ExplainAbortHandle {
    Tokio(AbortHandle),
    Tauri(tauri::async_runtime::JoinHandle<()>),
}

impl ExplainAbortHandle {
    fn abort(&self) {
        match self {
            Self::Tokio(h) => h.abort(),
            Self::Tauri(h) => h.abort(),
        }
    }
}

struct InFlightExplain {
    task_id: u64,
    cancel_tx: watch::Sender<bool>,
    abort_handle: Option<ExplainAbortHandle>,
}

struct ExplainCoordinatorState {
    closed: bool,
    next_task_id: u64,
    in_flight: HashMap<String, InFlightExplain>,
}

impl ExplainCoordinatorState {
    fn is_task_active(&self, request_id: &str, task_id: u64) -> bool {
        !self.closed
            && self
                .in_flight
                .get(request_id)
                .is_some_and(|task| task.task_id == task_id)
    }
}

/// Manages streaming AI context explanation requests using `config.translation.explain_model`
/// (with `explain_follows_realtime` support) and reuses T08's pooled `OpenAiCompatLlmClient`.
///
/// Lock order: whenever both locks are needed, acquire `emit_lock` BEFORE `state`.
pub struct AiExplainCoordinator {
    config: Arc<ConfigStore>,
    glossary: GlossaryStore,
    llm_client: Arc<OpenAiCompatLlmClient>,
    event_sink: Arc<dyn DictionaryEventSink>,
    emit_lock: Arc<Mutex<()>>,
    state: Arc<Mutex<ExplainCoordinatorState>>,
}

impl AiExplainCoordinator {
    pub fn new(
        config: Arc<ConfigStore>,
        glossary: GlossaryStore,
        llm_client: Arc<OpenAiCompatLlmClient>,
        event_sink: Arc<dyn DictionaryEventSink>,
    ) -> Self {
        Self {
            config,
            glossary,
            llm_client,
            event_sink,
            emit_lock: Arc::new(Mutex::new(())),
            state: Arc::new(Mutex::new(ExplainCoordinatorState {
                closed: false,
                next_task_id: 1,
                in_flight: HashMap::new(),
            })),
        }
    }

    /// Starts a streaming AI context explanation task in the background and returns immediately.
    /// Incremental deltas and terminal completion/error status are emitted via `dict:ai-explain-delta`.
    pub fn start_stream(self: &Arc<Self>, req: AiExplainRequest) -> AppResult<()> {
        if req.request_id.trim().is_empty() {
            return Err(AppError::InvalidInput(
                "request_id cannot be empty".to_string(),
            ));
        }
        let request_id = req.request_id.clone();
        if req.surface.trim().is_empty() && req.lemma.trim().is_empty() {
            return Err(AppError::InvalidInput(
                "surface or lemma must be non-empty".to_string(),
            ));
        }
        if req.sentence_ja.trim().is_empty() {
            return Err(AppError::InvalidInput(
                "sentence_ja cannot be empty".to_string(),
            ));
        }

        let cfg = self.config.get()?;
        let (profile, target_language, glossary_profile_id) = resolve_explain_runtime(&cfg);
        let (task_id, cancel_tx, cancel_rx, prev_task) = self.register_in_flight(&request_id)?;
        if let Some(prev) = prev_task {
            let _ = prev.cancel_tx.send(true);
            if let Some(handle) = prev.abort_handle {
                handle.abort();
            }
        }

        let coord = Arc::clone(self);
        let req_id_for_task = request_id.clone();

        let fut = async move {
            coord
                .execute_explain(
                    req_id_for_task,
                    req,
                    profile,
                    target_language,
                    glossary_profile_id,
                    task_id,
                    cancel_rx,
                )
                .await;
        };

        let abort_handle = match tokio::runtime::Handle::try_current() {
            Ok(handle) => ExplainAbortHandle::Tokio(handle.spawn(fut).abort_handle()),
            Err(_) => ExplainAbortHandle::Tauri(tauri::async_runtime::spawn(fut)),
        };

        if let Ok(mut state) = self.state.lock() {
            if !state.closed {
                if let Some(entry) = state.in_flight.get_mut(&request_id) {
                    if entry.task_id == task_id {
                        entry.abort_handle = Some(abort_handle);
                        return Ok(());
                    }
                }
            }
        }

        let _ = cancel_tx.send(true);
        abort_handle.abort();
        Ok(())
    }

    /// Immediately cancels an in-flight AI context explanation stream.
    pub fn cancel(&self, request_id: &str) -> bool {
        let _emit_guard = self.emit_lock.lock();
        let removed = self
            .state
            .lock()
            .ok()
            .and_then(|mut state| state.in_flight.remove(request_id));

        let Some(task) = removed else {
            return false;
        };

        let _ = task.cancel_tx.send(true);
        if let Some(handle) = task.abort_handle {
            handle.abort();
        }

        self.event_sink.on_ai_explain_delta(AiExplainDeltaEvent {
            request_id: request_id.to_string(),
            delta: String::new(),
            full_text: String::new(),
            is_done: true,
            error: None,
        });
        true
    }

    /// Cancels all active AI context explanation streams without closing the coordinator.
    pub fn cancel_all(&self) {
        self.drain_all(false);
    }

    /// Permanently closes the coordinator for app shutdown, rejecting any subsequent stream
    /// registrations and cancelling all currently active streams atomically.
    pub fn shutdown(&self) {
        self.drain_all(true);
    }

    fn drain_all(&self, mark_closed: bool) {
        let _emit_guard = self.emit_lock.lock();
        let drained: Vec<(String, InFlightExplain)> = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if mark_closed {
                state.closed = true;
            }
            state.in_flight.drain().collect()
        };

        for (request_id, task) in drained {
            let _ = task.cancel_tx.send(true);
            if let Some(handle) = task.abort_handle {
                handle.abort();
            }
            self.event_sink.on_ai_explain_delta(AiExplainDeltaEvent {
                request_id,
                delta: String::new(),
                full_text: String::new(),
                is_done: true,
                error: None,
            });
        }
    }

    #[allow(clippy::type_complexity)]
    fn register_in_flight(
        &self,
        request_id: &str,
    ) -> AppResult<(
        u64,
        watch::Sender<bool>,
        watch::Receiver<bool>,
        Option<InFlightExplain>,
    )> {
        let mut state = self
            .state
            .lock()
            .map_err(|_| AppError::Internal("explain state lock poisoned".to_string()))?;
        if state.closed {
            return Err(AppError::Dictionary(
                "应用正在退出，已中止 AI 语境解析".to_string(),
            ));
        }

        let task_id = state.next_task_id;
        state.next_task_id = state.next_task_id.wrapping_add(1);
        let (cancel_tx, cancel_rx) = watch::channel(false);

        let prev = state.in_flight.insert(
            request_id.to_string(),
            InFlightExplain {
                task_id,
                cancel_tx: cancel_tx.clone(),
                abort_handle: None,
            },
        );
        Ok((task_id, cancel_tx, cancel_rx, prev))
    }

    fn remove_in_flight(&self, request_id: &str, task_id: u64) {
        if let Ok(mut state) = self.state.lock() {
            if state
                .in_flight
                .get(request_id)
                .is_some_and(|t| t.task_id == task_id)
            {
                state.in_flight.remove(request_id);
            }
        }
    }

    fn is_task_active(&self, request_id: &str, task_id: u64, cancel_rx: &watch::Receiver<bool>) -> bool {
        if *cancel_rx.borrow() {
            return false;
        }
        self.state
            .lock()
            .map(|s| s.is_task_active(request_id, task_id))
            .unwrap_or(false)
    }

    async fn load_glossary_block(&self, preset_glossary_id: Option<String>) -> String {
        let glossary = self.glossary.clone();
        match tokio::task::spawn_blocking(move || {
            if let Some(pid) = preset_glossary_id {
                match glossary.format_profile_for_translation_prompt(&pid) {
                    Ok(Some(formatted)) => return formatted,
                    Ok(None) => {}
                    Err(err) => {
                        warn!(
                            profile_id = %pid,
                            error = %err,
                            "Failed to load scene glossary profile for AI explain"
                        );
                        return String::new();
                    }
                }
            }
            glossary.format_for_translation_prompt().unwrap_or_default()
        })
        .await
        {
            Ok(block) => block,
            Err(err) => {
                warn!(error = %err, "Failed to load glossary for AI context explanation");
                String::new()
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn execute_explain(
        &self,
        request_id: String,
        req: AiExplainRequest,
        profile: LlmProfileConfig,
        target_language: String,
        glossary_profile_id: Option<String>,
        task_id: u64,
        cancel_rx: watch::Receiver<bool>,
    ) {
        if !self.is_task_active(&request_id, task_id, &cancel_rx) {
            self.remove_in_flight(&request_id, task_id);
            return;
        }

        let glossary_block = self.load_glossary_block(glossary_profile_id).await;
        if !self.is_task_active(&request_id, task_id, &cancel_rx) {
            self.remove_in_flight(&request_id, task_id);
            return;
        }

        let messages = build_explain_messages(&req, &profile, &target_language, &glossary_block);

        let accumulated = Arc::new(Mutex::new(String::new()));
        let acc_for_cb = Arc::clone(&accumulated);
        let sink_for_cb = Arc::clone(&self.event_sink);
        let req_id_for_cb = request_id.clone();
        let emit_lock_for_cb = Arc::clone(&self.emit_lock);
        let state_for_cb = Arc::clone(&self.state);
        let cancel_for_cb = cancel_rx.clone();

        let result = self
            .llm_client
            .stream_chat_completion(&profile, &messages, Some(cancel_rx.clone()), move |delta| {
                if delta.is_empty() || *cancel_for_cb.borrow() {
                    return;
                }
                let Ok(_emit_guard) = emit_lock_for_cb.lock() else {
                    return;
                };
                let active = !*cancel_for_cb.borrow()
                    && state_for_cb
                        .lock()
                        .map(|s| s.is_task_active(&req_id_for_cb, task_id))
                        .unwrap_or(false);
                if !active {
                    return;
                }
                let full_text = match acc_for_cb.lock() {
                    Ok(mut guard) => {
                        guard.push_str(&delta);
                        guard.clone()
                    }
                    Err(_) => return,
                };
                sink_for_cb.on_ai_explain_delta(AiExplainDeltaEvent {
                    request_id: req_id_for_cb.clone(),
                    delta,
                    full_text,
                    is_done: false,
                    error: None,
                });
            })
            .await;

        let _emit_guard = self.emit_lock.lock();
        let active = {
            let Ok(mut state) = self.state.lock() else {
                return;
            };
            if *cancel_rx.borrow() || !state.is_task_active(&request_id, task_id) {
                false
            } else {
                state.in_flight.remove(&request_id);
                true
            }
        };

        if !active {
            return;
        }

        match result {
            Ok(final_text) => {
                debug!(
                    request_id = %request_id,
                    model = %profile.model,
                    chars = final_text.chars().count(),
                    "Completed AI context explanation stream"
                );
                self.event_sink.on_ai_explain_delta(AiExplainDeltaEvent {
                    request_id,
                    delta: String::new(),
                    full_text: final_text,
                    is_done: true,
                    error: None,
                });
            }
            Err(err) => {
                let err_msg = err.to_string();
                let partial = accumulated
                    .lock()
                    .map(|g| g.trim().to_string())
                    .unwrap_or_default();
                warn!(
                    request_id = %request_id,
                    model = %profile.model,
                    error = %err_msg,
                    "AI context explanation stream failed"
                );
                self.event_sink.on_ai_explain_delta(AiExplainDeltaEvent {
                    request_id,
                    delta: String::new(),
                    full_text: partial,
                    is_done: true,
                    error: Some(err_msg),
                });
            }
        }
    }
}

impl Drop for AiExplainCoordinator {
    fn drop(&mut self) {
        if let Ok(mut state) = self.state.lock() {
            state.closed = true;
            for (_, task) in state.in_flight.drain() {
                let _ = task.cancel_tx.send(true);
                if let Some(handle) = task.abort_handle {
                    handle.abort();
                }
            }
        }
    }
}

fn resolve_explain_runtime(cfg: &AppConfig) -> (LlmProfileConfig, String, Option<String>) {
    let profile = resolve_effective_explain_config(cfg);
    let realtime_effective = resolve_effective_realtime_config(cfg);
    (
        profile,
        realtime_effective.target_language,
        realtime_effective.glossary_profile_id,
    )
}

pub fn build_explain_messages(
    req: &AiExplainRequest,
    profile: &LlmProfileConfig,
    target_language: &str,
    glossary_block: &str,
) -> Vec<ChatMessage> {
    let template = if profile.system_prompt.trim().is_empty() {
        LlmProfileConfig::default_explain().system_prompt
    } else {
        profile.system_prompt.clone()
    };

    let mut context_lines = vec![format!("- 原句：{}", req.sentence_ja.trim())];
    if let Some(tr) = req
        .sentence_translation
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        context_lines.push(format!("- 当前译文：{tr}"));
    }
    let context_block = context_lines.join("\n");

    let system_prompt =
        render_system_prompt(&template, target_language, glossary_block, &context_block);

    let surface = req.surface.trim();
    let lemma = req.lemma.trim();
    let reading = req.reading.trim();

    let mut user_lines = Vec::new();
    user_lines.push(format!(
        "请解析目标词：{}（词典原型：{}，读音：{}）",
        if surface.is_empty() { lemma } else { surface },
        if lemma.is_empty() { surface } else { lemma },
        if reading.is_empty() { "未知" } else { reading },
    ));
    user_lines.push(format!("所在句子：{}", req.sentence_ja.trim()));
    if let Some(tr) = req
        .sentence_translation
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        user_lines.push(format!("参考译文：{tr}"));
    }
    user_lines.push(
        "请用简洁清晰的分点给出：\n1. 当前语境含义\n2. 词形与活用拆解（若存在变形）\n3. 常见搭配或语气差异"
            .to_string(),
    );

    vec![
        ChatMessage::system(system_prompt),
        ChatMessage::user(user_lines.join("\n")),
    ]
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use serde_json::{json, Value};
    use tempfile::tempdir;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;

    use super::*;
    use crate::db::Database;
    use crate::glossary::UpsertGlossaryEntryInput;

    #[derive(Default)]
    struct RecordingExplainSink {
        events: Mutex<Vec<AiExplainDeltaEvent>>,
    }

    impl RecordingExplainSink {
        fn snapshot(&self) -> Vec<AiExplainDeltaEvent> {
            self.events.lock().unwrap().clone()
        }
    }

    impl DictionaryEventSink for RecordingExplainSink {
        fn on_import_progress(&self, _event: crate::dictionary::DictImportProgressEvent) {}

        fn on_ai_explain_delta(&self, event: AiExplainDeltaEvent) {
            self.events.lock().unwrap().push(event);
        }
    }

    struct CapturedRequest {
        auth: Option<String>,
        body: Value,
    }

    async fn spawn_mock_sse_server(
        chunks: Vec<String>,
        delay_ms: u64,
    ) -> (String, Arc<Mutex<Vec<CapturedRequest>>>, tokio::task::JoinHandle<()>) {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let captured = Arc::new(Mutex::new(Vec::new()));
        let captured_clone = Arc::clone(&captured);

        let handle = tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    break;
                };
                let captured = Arc::clone(&captured_clone);
                let chunks = chunks.clone();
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
                                let headers = String::from_utf8_lossy(&buf[..pos]);
                                for line in headers.lines() {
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
                    let auth = header_text.lines().find_map(|line| {
                        let (k, v) = line.split_once(':')?;
                        if k.trim().eq_ignore_ascii_case("authorization") {
                            Some(v.trim().to_string())
                        } else {
                            None
                        }
                    });
                    let body: Value =
                        serde_json::from_slice(&buf[end..end + content_len]).unwrap_or(Value::Null);
                    captured.lock().unwrap().push(CapturedRequest { auth, body });

                    let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-cache\r\nConnection: close\r\n\r\n";
                    if socket.write_all(head.as_bytes()).await.is_err() {
                        return;
                    }
                    for chunk in chunks {
                        if delay_ms > 0 {
                            tokio::time::sleep(Duration::from_millis(delay_ms)).await;
                        }
                        if socket.write_all(chunk.as_bytes()).await.is_err() {
                            return;
                        }
                        let _ = socket.flush().await;
                    }
                });
            }
        });

        (format!("http://{addr}/v1"), captured, handle)
    }

    fn sse_delta(text: &str) -> String {
        format!(
            "data: {}\n\n",
            json!({"choices":[{"delta":{"content": text}}]})
        )
    }

    #[tokio::test]
    async fn streams_independent_explain_model_with_active_glossary() {
        let dir = tempdir().unwrap();
        let cfg_store = Arc::new(ConfigStore::load_or_init(dir.path().join("config.json")).unwrap());
        let db = Database::open(&dir.path().join("app.db")).unwrap();
        let glossary = GlossaryStore::new(db);
        let profile = glossary
            .create_profile("偶像术语".to_string(), "test".to_string())
            .unwrap();
        glossary
            .upsert_entry(UpsertGlossaryEntryInput {
                id: None,
                profile_id: profile.id.clone(),
                term: "推す".to_string(),
                reading: Some("おす".to_string()),
                translation: "应援/推".to_string(),
                category: Some("slang".to_string()),
                note: None,
                enabled: true,
            })
            .unwrap();
        glossary.set_active_profile(Some(profile.id)).unwrap();

        let (explain_url, captured, server) = spawn_mock_sse_server(
            vec![
                sse_delta("1. 语境含义：没吃。\n"),
                sse_delta("2. 活用拆解：食べる 的否定过去形。"),
                "data: [DONE]\n\n".to_string(),
            ],
            5,
        )
        .await;

        let mut cfg = cfg_store.get().unwrap();
        cfg.translation.realtime_model.base_url = "http://127.0.0.1:9/v1".to_string();
        cfg.translation.realtime_model.model = "realtime-model-a".to_string();
        cfg.translation.realtime_model.api_key = "sk-realtime".to_string();
        cfg.translation.explain_follows_realtime = false;
        cfg.translation.explain_model.base_url = explain_url;
        cfg.translation.explain_model.model = "explain-model-pro".to_string();
        cfg.translation.explain_model.api_key = "sk-explain-dedicated".to_string();
        cfg.translation.explain_model.system_prompt =
            "专用解析Prompt {{target_lang}}\n术语：\n{{glossary}}\n语境：\n{{context}}".to_string();
        cfg_store.update(cfg).unwrap();

        let sink = Arc::new(RecordingExplainSink::default());
        let client = Arc::new(OpenAiCompatLlmClient::new().unwrap());
        let coord = Arc::new(AiExplainCoordinator::new(
            cfg_store,
            glossary,
            client,
            sink.clone(),
        ));

        coord
            .start_stream(AiExplainRequest {
                request_id: "exp-1".to_string(),
                surface: "食べなかった".to_string(),
                lemma: "食べる".to_string(),
                reading: "たべなかった".to_string(),
                sentence_ja: "昨日は何も食べなかったよ".to_string(),
                sentence_translation: Some("昨天什么都没吃哦".to_string()),
            })
            .unwrap();

        for _ in 0..80 {
            if sink.snapshot().iter().any(|e| e.is_done) {
                break;
            }
            tokio::time::sleep(Duration::from_millis(15)).await;
        }

        let events = sink.snapshot();
        assert!(events.len() >= 3);
        let done_ev = events.last().unwrap();
        assert!(done_ev.is_done);
        assert!(done_ev.error.is_none());
        assert!(done_ev.full_text.contains("否定过去形"));

        let reqs = captured.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].auth.as_deref(), Some("Bearer sk-explain-dedicated"));
        assert_eq!(reqs[0].body["model"], "explain-model-pro");
        let sys = reqs[0].body["messages"][0]["content"].as_str().unwrap();
        assert!(sys.contains("专用解析Prompt"));
        assert!(sys.contains("推す -> 应援/推"));

        server.abort();
    }

    #[tokio::test]
    async fn follows_realtime_connection_while_keeping_explain_prompt_and_supports_cancel() {
        let dir = tempdir().unwrap();
        let cfg_store = Arc::new(ConfigStore::load_or_init(dir.path().join("config.json")).unwrap());
        let db = Database::open(&dir.path().join("app.db")).unwrap();
        let glossary = GlossaryStore::new(db);

        let (realtime_url, captured, server) = spawn_mock_sse_server(
            vec![
                sse_delta("第一段 "),
                sse_delta("第二段（不应在取消后到达）"),
                sse_delta("第三段"),
                "data: [DONE]\n\n".to_string(),
            ],
            120,
        )
        .await;

        let mut cfg = cfg_store.get().unwrap();
        cfg.translation.realtime_model.base_url = realtime_url;
        cfg.translation.realtime_model.model = "shared-fast-model".to_string();
        cfg.translation.realtime_model.api_key = "sk-shared-rt".to_string();
        cfg.translation.explain_follows_realtime = true;
        cfg.translation.explain_model.base_url = "http://127.0.0.1:9/v1".to_string();
        cfg.translation.explain_model.model = "ignored-explain-model".to_string();
        cfg.translation.explain_model.system_prompt =
            "保留的独立解析指令 {{target_lang}}".to_string();
        cfg_store.update(cfg).unwrap();

        let sink = Arc::new(RecordingExplainSink::default());
        let client = Arc::new(OpenAiCompatLlmClient::new().unwrap());
        let coord = Arc::new(AiExplainCoordinator::new(
            cfg_store,
            glossary,
            client,
            sink.clone(),
        ));

        coord
            .start_stream(AiExplainRequest {
                request_id: "exp-cancel".to_string(),
                surface: "ありがとう".to_string(),
                lemma: "ありがとう".to_string(),
                reading: "ありがとう".to_string(),
                sentence_ja: "応援ありがとう！".to_string(),
                sentence_translation: None,
            })
            .unwrap();

        // Wait for the first delta to arrive, then cancel immediately.
        for _ in 0..40 {
            if !sink.snapshot().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        assert!(coord.cancel("exp-cancel"));
        tokio::time::sleep(Duration::from_millis(300)).await;

        let events = sink.snapshot();
        assert!(events.iter().any(|e| e.delta.contains("第一段")));
        assert!(!events.iter().any(|e| e.full_text.contains("第二段")));
        assert!(events.last().unwrap().is_done);

        let reqs = captured.lock().unwrap();
        assert_eq!(reqs.len(), 1);
        assert_eq!(reqs[0].auth.as_deref(), Some("Bearer sk-shared-rt"));
        assert_eq!(reqs[0].body["model"], "shared-fast-model");
        let sys = reqs[0].body["messages"][0]["content"].as_str().unwrap();
        assert!(sys.contains("保留的独立解析指令"));

        // Shutting down coordinator rejects subsequent registrations cleanly.
        coord.shutdown();
        let after_shutdown = coord.start_stream(AiExplainRequest {
            request_id: "exp-after-shutdown".to_string(),
            surface: "ありがとう".to_string(),
            lemma: "ありがとう".to_string(),
            reading: "ありがとう".to_string(),
            sentence_ja: "応援ありがとう！".to_string(),
            sentence_translation: None,
        });
        assert!(after_shutdown.is_err());

        server.abort();
    }
}
