use rs_fsrs::{Rating as FsrsRating, State as FsrsState};
use serde::{Deserialize, Serialize};

pub const DEFAULT_ANKI_CONNECT_ENDPOINT: &str = "http://127.0.0.1:8765";

/// Stability threshold (in days) above which a `Review` card is counted as mastered.
pub const MASTERED_STABILITY_DAYS: f64 = 21.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VocabState {
    #[default]
    New,
    Learning,
    Review,
    Relearning,
}

impl VocabState {
    pub fn to_db_i64(self) -> i64 {
        match self {
            Self::New => 0,
            Self::Learning => 1,
            Self::Review => 2,
            Self::Relearning => 3,
        }
    }

    pub fn from_db_i64(value: i64) -> Self {
        match value {
            1 => Self::Learning,
            2 => Self::Review,
            3 => Self::Relearning,
            _ => Self::New,
        }
    }

    pub fn to_fsrs(self) -> FsrsState {
        match self {
            Self::New => FsrsState::New,
            Self::Learning => FsrsState::Learning,
            Self::Review => FsrsState::Review,
            Self::Relearning => FsrsState::Relearning,
        }
    }

    pub fn from_fsrs(state: FsrsState) -> Self {
        match state {
            FsrsState::New => Self::New,
            FsrsState::Learning => Self::Learning,
            FsrsState::Review => Self::Review,
            FsrsState::Relearning => Self::Relearning,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::New => "new",
            Self::Learning => "learning",
            Self::Review => "review",
            Self::Relearning => "relearning",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ReviewRating {
    Again,
    Hard,
    Good,
    Easy,
}

impl ReviewRating {
    pub fn to_db_i64(self) -> i64 {
        match self {
            Self::Again => 1,
            Self::Hard => 2,
            Self::Good => 3,
            Self::Easy => 4,
        }
    }

    pub fn from_db_i64(value: i64) -> Self {
        match value {
            1 => Self::Again,
            2 => Self::Hard,
            4 => Self::Easy,
            _ => Self::Good,
        }
    }

    pub fn to_fsrs(self) -> FsrsRating {
        match self {
            Self::Again => FsrsRating::Again,
            Self::Hard => FsrsRating::Hard,
            Self::Good => FsrsRating::Good,
            Self::Easy => FsrsRating::Easy,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DuplicateStrategy {
    /// Insert a new independent entry even if the same lemma already exists.
    #[default]
    CreateNew,
    /// Update the most recent existing entry with the same lemma (preserving FSRS progress).
    UpdateExisting,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct VocabItem {
    pub id: String,
    pub lemma: String,
    pub surface: String,
    pub reading: String,
    pub pos: String,
    pub meaning_summary: String,
    pub ai_note: Option<String>,
    pub example_sentence_ja: String,
    pub example_translation: Option<String>,
    #[serde(alias = "utterance_id")]
    pub source_utterance_id: Option<String>,
    #[serde(alias = "audio_clip_path")]
    pub audio_path: Option<String>,
    pub has_audio_clip: bool,
    pub tags: Vec<String>,
    pub anki_note_id: Option<i64>,
    pub state: VocabState,
    pub due_at: i64,
    pub stability: f64,
    pub difficulty: f64,
    pub reps: i32,
    pub lapses: i32,
    pub last_review_at: Option<i64>,
    pub created_at: i64,
    pub updated_at: i64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CreateVocabInput {
    pub lemma: String,
    #[serde(default)]
    pub surface: String,
    #[serde(default)]
    pub reading: String,
    #[serde(default)]
    pub pos: String,
    #[serde(default)]
    pub meaning_summary: String,
    #[serde(default)]
    pub ai_note: Option<String>,
    #[serde(default)]
    pub example_sentence_ja: String,
    #[serde(default)]
    pub example_translation: Option<String>,
    #[serde(default, alias = "utterance_id")]
    pub source_utterance_id: Option<String>,
    #[serde(default, alias = "audio_clip_path")]
    pub audio_path: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub duplicate_strategy: DuplicateStrategy,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct UpdateVocabInput {
    #[serde(default)]
    pub lemma: Option<String>,
    #[serde(default)]
    pub surface: Option<String>,
    #[serde(default)]
    pub reading: Option<String>,
    #[serde(default)]
    pub pos: Option<String>,
    #[serde(default)]
    pub meaning_summary: Option<String>,
    #[serde(default)]
    pub ai_note: Option<String>,
    #[serde(default)]
    pub example_sentence_ja: Option<String>,
    #[serde(default)]
    pub example_translation: Option<String>,
    #[serde(default)]
    pub tags: Option<Vec<String>>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct VocabListFilter {
    #[serde(default)]
    pub query: Option<String>,
    #[serde(default)]
    pub tag: Option<String>,
    #[serde(default)]
    pub state: Option<VocabState>,
    #[serde(default)]
    pub due_only: bool,
    #[serde(default)]
    pub unsynced_anki_only: bool,
    #[serde(default)]
    pub limit: Option<u32>,
    #[serde(default)]
    pub offset: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewRatingPreview {
    pub due_at: i64,
    pub interval_ms: i64,
    pub scheduled_days: f64,
    pub label: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewIntervalPreviews {
    pub again: ReviewRatingPreview,
    pub hard: ReviewRatingPreview,
    pub good: ReviewRatingPreview,
    pub easy: ReviewRatingPreview,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewQueueItem {
    pub item: VocabItem,
    pub previews: ReviewIntervalPreviews,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct VocabStats {
    pub total: u64,
    pub due_count: u64,
    pub new_count: u64,
    pub learning_count: u64,
    pub review_count: u64,
    pub mastered_count: u64,
    pub reviewed_today: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewQueueResponse {
    pub items: Vec<ReviewQueueItem>,
    pub stats: VocabStats,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ReviewLogRecord {
    pub id: String,
    pub vocab_id: String,
    pub rating: ReviewRating,
    pub state_before: VocabState,
    pub state_after: VocabState,
    pub stability_before: f64,
    pub stability_after: f64,
    pub difficulty_before: f64,
    pub difficulty_after: f64,
    pub scheduled_days: f64,
    pub elapsed_days: f64,
    pub reviewed_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnkiConnectInfo {
    pub endpoint: String,
    pub version: u32,
    pub decks: Vec<String>,
    pub models: Vec<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnkiFieldMapping {
    #[serde(default)]
    pub word: Option<String>,
    #[serde(default)]
    pub surface: Option<String>,
    #[serde(default)]
    pub reading: Option<String>,
    #[serde(default)]
    pub pos: Option<String>,
    #[serde(default)]
    pub meaning: Option<String>,
    #[serde(default)]
    pub ai_note: Option<String>,
    #[serde(default)]
    pub example_sentence: Option<String>,
    #[serde(default)]
    pub example_translation: Option<String>,
    #[serde(default)]
    pub audio: Option<String>,
}

fn default_anki_endpoint() -> String {
    DEFAULT_ANKI_CONNECT_ENDPOINT.to_string()
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnkiPushOptions {
    #[serde(default = "default_anki_endpoint")]
    pub endpoint: String,
    pub deck_name: String,
    pub model_name: String,
    pub field_mapping: AnkiFieldMapping,
    #[serde(default)]
    pub extra_tags: Vec<String>,
    #[serde(default = "default_true")]
    pub include_audio: bool,
    #[serde(default)]
    pub allow_duplicate: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct AnkiPushItemResult {
    pub vocab_id: String,
    pub lemma: String,
    pub anki_note_id: Option<i64>,
    pub skipped: bool,
    pub uploaded_audio: Option<String>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct AnkiPushResult {
    pub pushed_count: usize,
    pub skipped_count: usize,
    pub failed_count: usize,
    pub results: Vec<AnkiPushItemResult>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExportTsvResult {
    pub output_path: String,
    pub exported_count: usize,
    pub bytes_written: usize,
}

/// Normalizes a list of tags by trimming whitespace, dropping empty strings, and deduplicating
/// while preserving insertion order.
pub fn normalize_tags(tags: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut out = Vec::new();
    for raw in tags {
        let trimmed = raw.trim();
        if !trimmed.is_empty() && !out.iter().any(|existing: &String| existing == trimmed) {
            out.push(trimmed.to_string());
        }
    }
    out
}

pub fn normalize_optional_text(value: Option<String>) -> Option<String> {
    value
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}
