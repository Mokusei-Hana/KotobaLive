pub mod db;
pub mod explain;
pub mod yomitan;

use std::path::Path;
use std::sync::Arc;

use serde::{Deserialize, Serialize};

use crate::config::ConfigStore;
use crate::dictionary::db::DictDb;
use crate::dictionary::explain::AiExplainCoordinator;
use crate::error::AppResult;
use crate::glossary::GlossaryStore;
use crate::translate::OpenAiCompatLlmClient;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DictionaryInfo {
    pub id: String,
    pub title: String,
    pub revision: String,
    pub source_type: String,
    pub enabled: bool,
    pub priority: i32,
    pub entry_count: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DictLookupEntry {
    pub dictionary_id: String,
    pub dictionary_title: String,
    pub expression: String,
    pub reading: String,
    pub tags: Vec<String>,
    pub glosses: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DictLookupResult {
    pub query_surface: String,
    pub query_lemma: String,
    pub entries: Vec<DictLookupEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiExplainRequest {
    pub request_id: String,
    pub surface: String,
    pub lemma: String,
    pub reading: String,
    pub sentence_ja: String,
    pub sentence_translation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DictImportProgressEvent {
    pub filename: String,
    pub processed_entries: u64,
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AiExplainDeltaEvent {
    pub request_id: String,
    pub delta: String,
    pub full_text: String,
    pub is_done: bool,
    pub error: Option<String>,
}

/// Sink for forwarding dictionary import progress (`dict:import-progress`) and streaming
/// AI explanation updates (`dict:ai-explain-delta`) to Tauri IPC.
pub trait DictionaryEventSink: Send + Sync + 'static {
    fn on_import_progress(&self, event: DictImportProgressEvent);
    fn on_ai_explain_delta(&self, event: AiExplainDeltaEvent);
}

#[derive(Default)]
pub struct NoopDictionaryEventSink;

impl DictionaryEventSink for NoopDictionaryEventSink {
    fn on_import_progress(&self, _event: DictImportProgressEvent) {}
    fn on_ai_explain_delta(&self, _event: AiExplainDeltaEvent) {}
}

/// Unified dictionary and AI context explanation service managed in `AppState`.
pub struct DictionaryService {
    db: DictDb,
    explain: Arc<AiExplainCoordinator>,
    event_sink: Arc<dyn DictionaryEventSink>,
}

impl DictionaryService {
    pub fn open(
        dict_db_path: &Path,
        config: Arc<ConfigStore>,
        glossary: GlossaryStore,
        llm_client: Arc<OpenAiCompatLlmClient>,
        event_sink: Arc<dyn DictionaryEventSink>,
    ) -> AppResult<Self> {
        let db = DictDb::open(dict_db_path)?;
        let explain = Arc::new(AiExplainCoordinator::new(
            config,
            glossary,
            llm_client,
            Arc::clone(&event_sink),
        ));
        Ok(Self {
            db,
            explain,
            event_sink,
        })
    }

    pub fn lookup(
        &self,
        surface: &str,
        lemma: &str,
        reading: Option<&str>,
    ) -> AppResult<DictLookupResult> {
        self.db.lookup(surface, lemma, reading)
    }

    pub fn list_dictionaries(&self) -> AppResult<Vec<DictionaryInfo>> {
        self.db.list_dictionaries()
    }

    pub fn import_yomitan(&self, zip_path: &Path) -> AppResult<DictionaryInfo> {
        self.db.import_yomitan(zip_path, self.event_sink.as_ref())
    }

    pub fn set_enabled(&self, dict_id: &str, enabled: bool) -> AppResult<()> {
        self.db.set_enabled(dict_id, enabled)
    }

    pub fn reorder(&self, ordered_ids: &[String]) -> AppResult<()> {
        self.db.reorder(ordered_ids)
    }

    pub fn delete(&self, dict_id: &str) -> AppResult<()> {
        self.db.delete(dict_id)
    }

    pub fn start_ai_explain_stream(&self, req: AiExplainRequest) -> AppResult<()> {
        self.explain.start_stream(req)
    }

    pub fn cancel_ai_explain(&self, request_id: &str) -> bool {
        self.explain.cancel(request_id)
    }

    pub fn cancel_all_ai_explains(&self) {
        self.explain.cancel_all();
    }

    pub fn shutdown(&self) {
        self.explain.shutdown();
    }
}
