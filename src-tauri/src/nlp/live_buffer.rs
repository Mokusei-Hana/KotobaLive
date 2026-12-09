use std::collections::{HashMap, HashSet, VecDeque};
use std::sync::Mutex;

use serde::{Deserialize, Serialize};

use crate::nlp::{SubtitleEvent, UtteranceStage};
use crate::translate::TranslationDeltaEvent;

pub const MAX_LIVE_SUBTITLES: usize = 2000;
const MAX_PENDING_TRANSLATIONS: usize = 128;
const MAX_RETIRED_SESSIONS: usize = 32;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiveSubtitleSnapshot {
    pub revision: u64,
    pub clear_epoch: u64,
    pub session_id: Option<String>,
    pub session_utterance_count: usize,
    pub items: Vec<SubtitleEvent>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SubtitleClearEvent {
    pub live_revision: u64,
    pub clear_epoch: u64,
    pub session_id: Option<String>,
    pub session_utterance_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LiveTranslationEvent {
    #[serde(flatten)]
    pub delta: TranslationDeltaEvent,
    pub live_revision: u64,
    pub clear_epoch: u64,
}

fn stage_rank(stage: UtteranceStage) -> u8 {
    match stage {
        UtteranceStage::Partial => 0,
        UtteranceStage::Final => 1,
        UtteranceStage::Translated => 2,
    }
}

fn apply_delta_to_item(item: &mut SubtitleEvent, delta: &TranslationDeltaEvent) {
    if !delta.full_text.is_empty() {
        item.translation = Some(delta.full_text.clone());
    }
    let has_translation = item
        .translation
        .as_deref()
        .is_some_and(|t| !t.trim().is_empty());
    if delta.is_done && delta.error.is_none() && has_translation {
        item.stage = UtteranceStage::Translated;
    }
    item.translation_streaming = !delta.is_done && delta.error.is_none();
}

#[derive(Default)]
struct LiveSubtitleInner {
    revision: u64,
    clear_epoch: u64,
    active_session_id: Option<String>,
    retired_sessions: VecDeque<String>,
    retired_session_set: HashSet<String>,
    session_utterance_ids: HashSet<String>,
    /// All utterance IDs cleared in the current session (reset on session switch).
    cleared_id_set: HashSet<String>,
    pending_translations: HashMap<String, TranslationDeltaEvent>,
    pending_order: VecDeque<String>,
    items: Vec<SubtitleEvent>,
}

impl LiveSubtitleInner {
    fn retire_session(&mut self, session_id: String) {
        if self.retired_session_set.insert(session_id.clone()) {
            self.retired_sessions.push_back(session_id);
            while self.retired_sessions.len() > MAX_RETIRED_SESSIONS {
                if let Some(oldest) = self.retired_sessions.pop_front() {
                    self.retired_session_set.remove(&oldest);
                }
            }
        }
    }

    fn reset_for_new_session(&mut self, new_session_id: String) {
        if let Some(prev) = self.active_session_id.take() {
            if prev != new_session_id {
                self.retire_session(prev);
            }
        }
        self.active_session_id = Some(new_session_id);
        self.session_utterance_ids.clear();
        self.cleared_id_set.clear();
        self.pending_translations.clear();
        self.pending_order.clear();
        self.items.clear();
        self.clear_epoch = self.clear_epoch.wrapping_add(1);
    }

    fn buffer_pending_translation(&mut self, delta: TranslationDeltaEvent) {
        let key = delta.utterance_id.clone();
        if !self.pending_translations.contains_key(&key) {
            self.pending_order.push_back(key.clone());
            while self.pending_order.len() > MAX_PENDING_TRANSLATIONS {
                if let Some(oldest) = self.pending_order.pop_front() {
                    self.pending_translations.remove(&oldest);
                }
            }
        }
        self.pending_translations.insert(key, delta);
    }
}

/// Process-wide single source of truth for the active live subtitle stream.
/// Both the main workbench window and the floating overlay subscribe to versioned events
/// committed here and fetch snapshots on mount/show to stay strictly synchronized.
#[derive(Default)]
pub struct LiveSubtitleStore {
    inner: Mutex<LiveSubtitleInner>,
}

impl LiveSubtitleStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Switches immediately to a newly started capture session, retiring the previous session
    /// and emitting a versioned clear event so UI windows do not show stale subtitles while silent.
    pub fn begin_session(&self, session_id: String) -> SubtitleClearEvent {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let trimmed = session_id.trim().to_string();
        if !trimmed.is_empty() && inner.active_session_id.as_deref() != Some(trimmed.as_str()) {
            inner.reset_for_new_session(trimmed);
            inner.revision = inner.revision.wrapping_add(1);
        }
        SubtitleClearEvent {
            live_revision: inner.revision,
            clear_epoch: inner.clear_epoch,
            session_id: inner.active_session_id.clone(),
            session_utterance_count: inner.session_utterance_ids.len(),
        }
    }

    /// Commits a subtitle update (partial or final). Returns `None` if the event belongs to
    /// an already-retired previous session or an utterance cleared by the user.
    pub fn upsert_subtitle(&self, incoming: SubtitleEvent) -> Option<SubtitleEvent> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let incoming_session = incoming.session_id.trim().to_string();

        if !incoming_session.is_empty() {
            if inner.retired_session_set.contains(&incoming_session) {
                return None;
            }
            if inner.active_session_id.as_deref() != Some(incoming_session.as_str()) {
                if inner.active_session_id.is_some() {
                    inner.reset_for_new_session(incoming_session);
                } else {
                    inner.active_session_id = Some(incoming_session);
                }
            }
        }

        if inner.cleared_id_set.contains(&incoming.utterance_id) {
            return None;
        }

        inner
            .session_utterance_ids
            .insert(incoming.utterance_id.clone());

        if let Some(existing_idx) = inner
            .items
            .iter()
            .position(|item| item.utterance_id == incoming.utterance_id)
        {
            let utt_id = incoming.utterance_id.clone();
            let pending = inner.pending_translations.remove(&utt_id);
            let next_rev = inner.revision.wrapping_add(1);
            let clear_epoch = inner.clear_epoch;
            let session_count = inner.session_utterance_ids.len();

            let existing = &mut inner.items[existing_idx];
            let prev_rank = stage_rank(existing.stage);
            let incoming_rank = stage_rank(incoming.stage);
            if incoming_rank < prev_rank {
                if existing.translation.is_none() && incoming.translation.is_some() {
                    existing.translation = incoming.translation;
                }
                existing.has_audio_clip |= incoming.has_audio_clip;
            } else {
                let preserved_translation = incoming
                    .translation
                    .clone()
                    .or_else(|| existing.translation.clone());
                let preserved_streaming = if incoming.translation.is_some() {
                    incoming.translation_streaming
                } else {
                    existing.translation_streaming
                };
                let preserved_clip = existing.has_audio_clip || incoming.has_audio_clip;
                let next_stage = if incoming_rank > prev_rank {
                    incoming.stage
                } else {
                    existing.stage
                };
                *existing = SubtitleEvent {
                    stage: next_stage,
                    translation: preserved_translation,
                    translation_streaming: preserved_streaming,
                    has_audio_clip: preserved_clip,
                    ..incoming
                };
            }

            if let Some(delta) = pending {
                apply_delta_to_item(existing, &delta);
            }
            existing.live_revision = next_rev;
            existing.clear_epoch = clear_epoch;
            existing.session_utterance_count = session_count;
            let merged = existing.clone();
            inner.revision = next_rev;
            return Some(merged);
        }

        // Drop late-arriving evicted utterances older than our bounded buffer window.
        if inner.items.len() >= MAX_LIVE_SUBTITLES
            && inner
                .items
                .first()
                .is_some_and(|first| incoming.timestamp_ms < first.timestamp_ms)
        {
            return None;
        }

        let mut to_insert = incoming;
        if let Some(pending) = inner.pending_translations.remove(&to_insert.utterance_id) {
            apply_delta_to_item(&mut to_insert, &pending);
        }

        let next_rev = inner.revision.wrapping_add(1);
        to_insert.live_revision = next_rev;
        to_insert.clear_epoch = inner.clear_epoch;
        to_insert.session_utterance_count = inner.session_utterance_ids.len();
        let merged = to_insert.clone();

        if inner
            .items
            .last()
            .is_none_or(|last| to_insert.timestamp_ms >= last.timestamp_ms)
        {
            inner.items.push(to_insert);
        } else {
            let mut idx = inner.items.len();
            while idx > 0 && inner.items[idx - 1].timestamp_ms > to_insert.timestamp_ms {
                idx -= 1;
            }
            inner.items.insert(idx, to_insert);
        }

        if inner.items.len() > MAX_LIVE_SUBTITLES {
            let overflow = inner.items.len() - MAX_LIVE_SUBTITLES;
            inner.items.drain(0..overflow);
        }

        inner.revision = next_rev;
        Some(merged)
    }

    /// Applies a streaming translation delta to the live buffer and returns a versioned event
    /// to broadcast. Returns `None` if the target utterance was already cleared in the live view.
    pub fn apply_translation(
        &self,
        delta: &TranslationDeltaEvent,
    ) -> Option<LiveTranslationEvent> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if inner.cleared_id_set.contains(&delta.utterance_id) {
            return None;
        }

        let next_rev = inner.revision.wrapping_add(1);
        let clear_epoch = inner.clear_epoch;

        if let Some(existing) = inner
            .items
            .iter_mut()
            .find(|item| item.utterance_id == delta.utterance_id)
        {
            apply_delta_to_item(existing, delta);
            existing.live_revision = next_rev;
            existing.clear_epoch = clear_epoch;
            inner.revision = next_rev;
            return Some(LiveTranslationEvent {
                delta: delta.clone(),
                live_revision: next_rev,
                clear_epoch,
            });
        }

        // Only buffer early deltas when the utterance has not been seen yet (or is arriving
        // slightly out of order); if it belonged to a previous session or was cleared, skip.
        if inner.session_utterance_ids.contains(&delta.utterance_id) {
            return None;
        }

        inner.buffer_pending_translation(delta.clone());
        inner.revision = next_rev;
        Some(LiveTranslationEvent {
            delta: delta.clone(),
            live_revision: next_rev,
            clear_epoch,
        })
    }

    /// Clears all visible live subtitles (without deleting SQLite history or aborting history
    /// translation persistence) and advances `clear_epoch` so late deltas cannot revive cleared rows.
    pub fn clear(&self) -> SubtitleClearEvent {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let cleared_ids: Vec<String> = inner
            .items
            .iter()
            .map(|item| item.utterance_id.clone())
            .chain(inner.pending_translations.keys().cloned())
            .chain(inner.session_utterance_ids.iter().cloned())
            .collect();
        for id in cleared_ids {
            inner.cleared_id_set.insert(id);
        }
        inner.items.clear();
        inner.pending_translations.clear();
        inner.pending_order.clear();
        inner.clear_epoch = inner.clear_epoch.wrapping_add(1);
        inner.revision = inner.revision.wrapping_add(1);
        SubtitleClearEvent {
            live_revision: inner.revision,
            clear_epoch: inner.clear_epoch,
            session_id: inner.active_session_id.clone(),
            session_utterance_count: inner.session_utterance_ids.len(),
        }
    }

    pub fn snapshot(&self) -> LiveSubtitleSnapshot {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        LiveSubtitleSnapshot {
            revision: inner.revision,
            clear_epoch: inner.clear_epoch,
            session_id: inner.active_session_id.clone(),
            session_utterance_count: inner.session_utterance_ids.len(),
            items: inner.items.clone(),
        }
    }

    /// Returns the latest finalized utterance that does not yet have a translation or an active
    /// translation stream, so enabling bilingual translation mid-session immediately backfills 1 row.
    pub fn latest_untranslated_final(&self) -> Option<(String, String)> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .items
            .iter()
            .rev()
            .find(|item| {
                item.stage == UtteranceStage::Final
                    && !item.translation_streaming
                    && item
                        .translation
                        .as_deref()
                        .is_none_or(|t| t.trim().is_empty())
                    && !item.text_ja.trim().is_empty()
            })
            .map(|item| (item.utterance_id.clone(), item.text_ja.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn make_event(
        id: &str,
        session: &str,
        stage: UtteranceStage,
        ts: i64,
        text: &str,
    ) -> SubtitleEvent {
        SubtitleEvent {
            utterance_id: id.to_string(),
            session_id: session.to_string(),
            stage,
            timestamp_ms: ts,
            duration_ms: 1200,
            text_ja: text.to_string(),
            tokens: Vec::new(),
            translation: None,
            translation_streaming: false,
            has_audio_clip: false,
            live_revision: 0,
            clear_epoch: 0,
            session_utterance_count: 0,
        }
    }

    #[test]
    fn preserves_stage_monotonicity_and_merges_early_translations() {
        let store = LiveSubtitleStore::new();

        // Early translation arrives before subtitle:update.
        let tr = store
            .apply_translation(&TranslationDeltaEvent {
                utterance_id: "u1".to_string(),
                delta: "你好".to_string(),
                full_text: "你好".to_string(),
                is_done: true,
                error: None,
            })
            .expect("should accept early translation");
        assert_eq!(tr.live_revision, 1);

        let inserted = store
            .upsert_subtitle(make_event(
                "u1",
                "s1",
                UtteranceStage::Final,
                1000,
                "こんにちは",
            ))
            .expect("should insert u1");
        assert_eq!(inserted.stage, UtteranceStage::Translated);
        assert_eq!(inserted.translation.as_deref(), Some("你好"));
        assert_eq!(inserted.live_revision, 2);
        assert_eq!(inserted.session_utterance_count, 1);

        // Late partial for u1 must not downgrade stage or overwrite finalized text.
        let after_late_partial = store
            .upsert_subtitle(make_event(
                "u1",
                "s1",
                UtteranceStage::Partial,
                1000,
                "こんに",
            ))
            .expect("should keep u1");
        assert_eq!(after_late_partial.stage, UtteranceStage::Translated);
        assert_eq!(after_late_partial.text_ja, "こんにちは");
        assert_eq!(after_late_partial.translation.as_deref(), Some("你好"));
        assert_eq!(after_late_partial.live_revision, 3);
    }

    #[test]
    fn clear_blocks_late_translation_revival_and_begin_session_resets_immediately() {
        let store = LiveSubtitleStore::new();
        store.begin_session("s1".to_string());
        store.upsert_subtitle(make_event(
            "u1",
            "s1",
            UtteranceStage::Final,
            1000,
            "テスト",
        ));
        assert_eq!(store.snapshot().items.len(), 1);

        let cleared = store.clear();
        assert!(cleared.clear_epoch >= 1);
        assert!(store.snapshot().items.is_empty());

        // Late translation for cleared utterance is dropped.
        assert!(store
            .apply_translation(&TranslationDeltaEvent {
                utterance_id: "u1".to_string(),
                delta: "测试".to_string(),
                full_text: "测试".to_string(),
                is_done: true,
                error: None,
            })
            .is_none());
        assert!(store.snapshot().items.is_empty());

        // New utterance in same session still arrives cleanly.
        let u2 = store
            .upsert_subtitle(make_event(
                "u2",
                "s1",
                UtteranceStage::Final,
                1500,
                "次",
            ))
            .expect("u2 should arrive");
        assert_eq!(u2.session_utterance_count, 2);

        // Starting a new session immediately clears visible items even before first utterance.
        let new_session_clear = store.begin_session("s2".to_string());
        assert_eq!(new_session_clear.session_id.as_deref(), Some("s2"));
        assert_eq!(new_session_clear.session_utterance_count, 0);
        assert!(store.snapshot().items.is_empty());

        // Late event from retired session s1 is ignored.
        assert!(store
            .upsert_subtitle(make_event(
                "u3",
                "s1",
                UtteranceStage::Final,
                2100,
                "古い",
            ))
            .is_none());
        assert!(store.snapshot().items.is_empty());
    }

    #[test]
    fn latest_untranslated_final_skips_partial_and_already_translated() {
        let store = LiveSubtitleStore::new();
        store.begin_session("s1".to_string());
        store.upsert_subtitle(make_event(
            "u1",
            "s1",
            UtteranceStage::Final,
            1000,
            "最初の文",
        ));
        store.upsert_subtitle(make_event(
            "u2",
            "s1",
            UtteranceStage::Partial,
            1200,
            "まだ途中",
        ));
        assert_eq!(
            store.latest_untranslated_final(),
            Some(("u1".to_string(), "最初の文".to_string()))
        );

        store.apply_translation(&TranslationDeltaEvent {
            utterance_id: "u1".to_string(),
            delta: "第一句".to_string(),
            full_text: "第一句".to_string(),
            is_done: true,
            error: None,
        });
        assert_eq!(store.latest_untranslated_final(), None);
    }
}
