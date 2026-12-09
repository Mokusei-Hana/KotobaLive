import type {
  LiveSubtitleSnapshot,
  SubtitleClearEvent,
  SubtitleEvent,
  TranslationDeltaEvent,
} from "./ipc";

const MAX_PENDING_TRANSLATIONS = 128;
const MAX_RETIRED_SESSIONS = 32;

const STAGE_RANK: Record<SubtitleEvent["stage"], number> = {
  partial: 0,
  final: 1,
  translated: 2,
};

export function isTranslationDeltaEvent(
  payload: TranslationDeltaEvent | SubtitleEvent,
): payload is TranslationDeltaEvent {
  return "full_text" in payload && "is_done" in payload;
}

export function applyDeltaToSubtitle(
  prev: SubtitleEvent,
  payload: TranslationDeltaEvent,
): SubtitleEvent {
  const nextTranslation = payload.full_text
    ? payload.full_text
    : prev.translation;
  const nextStage: SubtitleEvent["stage"] =
    payload.is_done && !payload.error && nextTranslation
      ? "translated"
      : prev.stage;
  return {
    ...prev,
    stage:
      STAGE_RANK[nextStage] >= STAGE_RANK[prev.stage] ? nextStage : prev.stage,
    translation: nextTranslation,
    translation_streaming: !payload.is_done && !payload.error,
  };
}

export interface LiveSubtitleReducerState {
  items: SubtitleEvent[];
  revision: number;
  clearEpoch: number;
  activeSessionId: string | null;
  retiredSessionIds: Set<string>;
  sessionUtteranceIds: Set<string>;
  sessionUtteranceCount: number;
  pendingTranslations: Map<string, TranslationDeltaEvent>;
}

export function createLiveSubtitleReducerState(): LiveSubtitleReducerState {
  return {
    items: [],
    revision: 0,
    clearEpoch: 0,
    activeSessionId: null,
    retiredSessionIds: new Set(),
    sessionUtteranceIds: new Set(),
    sessionUtteranceCount: 0,
    pendingTranslations: new Map(),
  };
}

export function applySnapshotToReducerState(
  state: LiveSubtitleReducerState,
  snapshot: LiveSubtitleSnapshot,
  maxItems: number,
): LiveSubtitleReducerState {
  // Never regress to an older snapshot revision if newer events already committed.
  if (snapshot.revision > 0 && snapshot.revision < state.revision) {
    return state;
  }
  const trimmedItems =
    snapshot.items.length > maxItems
      ? snapshot.items.slice(snapshot.items.length - maxItems)
      : snapshot.items.slice();
  const nextUtteranceIds = new Set(trimmedItems.map((u) => u.utterance_id));
  return {
    items: trimmedItems,
    revision: snapshot.revision,
    clearEpoch: snapshot.clear_epoch,
    activeSessionId: snapshot.session_id?.trim() || null,
    retiredSessionIds: new Set(state.retiredSessionIds),
    sessionUtteranceIds: nextUtteranceIds,
    sessionUtteranceCount: snapshot.session_utterance_count,
    pendingTranslations: new Map(),
  };
}

export function applyClearToReducerState(
  state: LiveSubtitleReducerState,
  clearEvent?: SubtitleClearEvent,
): LiveSubtitleReducerState {
  if (
    clearEvent &&
    clearEvent.live_revision > 0 &&
    clearEvent.live_revision <= state.revision
  ) {
    return state;
  }
  const incomingSession = clearEvent?.session_id?.trim() || null;
  const sessionSwitched =
    incomingSession !== null &&
    state.activeSessionId !== null &&
    incomingSession !== state.activeSessionId;

  const nextRetired = new Set(state.retiredSessionIds);
  if (sessionSwitched && state.activeSessionId) {
    nextRetired.add(state.activeSessionId);
    if (nextRetired.size > MAX_RETIRED_SESSIONS) {
      const oldest = nextRetired.values().next().value;
      if (oldest !== undefined) {
        nextRetired.delete(oldest);
      }
    }
  }

  return {
    items: [],
    revision: clearEvent
      ? Math.max(state.revision, clearEvent.live_revision)
      : state.revision,
    clearEpoch: clearEvent
      ? Math.max(state.clearEpoch, clearEvent.clear_epoch)
      : state.clearEpoch + 1,
    activeSessionId: incomingSession ?? state.activeSessionId,
    retiredSessionIds: nextRetired,
    sessionUtteranceIds: sessionSwitched ? new Set() : state.sessionUtteranceIds,
    sessionUtteranceCount:
      clearEvent !== undefined
        ? clearEvent.session_utterance_count
        : sessionSwitched
          ? 0
          : state.sessionUtteranceCount,
    pendingTranslations: new Map(),
  };
}

export function upsertSubtitleItem(
  items: SubtitleEvent[],
  incoming: SubtitleEvent,
  pendingTranslations: Map<string, TranslationDeltaEvent>,
  maxItems: number,
): SubtitleEvent[] {
  const existingIdx = items.findIndex(
    (item) => item.utterance_id === incoming.utterance_id,
  );
  const prev = existingIdx >= 0 ? items[existingIdx] : undefined;
  if (prev) {
    const prevRank = STAGE_RANK[prev.stage];
    const incomingRank = STAGE_RANK[incoming.stage];
    let merged: SubtitleEvent;
    if (incomingRank < prevRank) {
      merged = {
        ...prev,
        translation: prev.translation ?? incoming.translation,
        has_audio_clip: prev.has_audio_clip || incoming.has_audio_clip,
      };
    } else {
      merged = {
        ...incoming,
        stage: incomingRank > prevRank ? incoming.stage : prev.stage,
        translation: incoming.translation ?? prev.translation,
        translation_streaming:
          incoming.translation !== null
            ? incoming.translation_streaming
            : prev.translation_streaming,
        has_audio_clip: incoming.has_audio_clip || prev.has_audio_clip,
      };
    }

    const pending = pendingTranslations.get(incoming.utterance_id);
    if (pending) {
      pendingTranslations.delete(incoming.utterance_id);
      merged = applyDeltaToSubtitle(merged, pending);
    }

    const next = items.slice();
    next[existingIdx] = merged;
    return next;
  }

  if (
    items.length >= maxItems &&
    items[0] &&
    incoming.timestamp_ms < items[0].timestamp_ms
  ) {
    return items;
  }

  let toInsert = incoming;
  const pending = pendingTranslations.get(incoming.utterance_id);
  if (pending) {
    pendingTranslations.delete(incoming.utterance_id);
    toInsert = applyDeltaToSubtitle(toInsert, pending);
  }

  const last = items[items.length - 1];
  let next: SubtitleEvent[];
  if (!last || toInsert.timestamp_ms >= last.timestamp_ms) {
    next = [...items, toInsert];
  } else {
    let insertIdx = items.length;
    while (
      insertIdx > 0 &&
      items[insertIdx - 1]!.timestamp_ms > toInsert.timestamp_ms
    ) {
      insertIdx -= 1;
    }
    next = items.slice();
    next.splice(insertIdx, 0, toInsert);
  }

  if (next.length > maxItems) {
    return next.slice(next.length - maxItems);
  }
  return next;
}

export function applySubtitleUpdateToState(
  state: LiveSubtitleReducerState,
  incoming: SubtitleEvent,
  maxItems: number,
): LiveSubtitleReducerState {
  const rev = incoming.live_revision ?? 0;
  if (rev > 0 && rev <= state.revision) {
    return state;
  }
  const incomingEpoch = incoming.clear_epoch ?? 0;
  if (incomingEpoch > 0 && incomingEpoch < state.clearEpoch) {
    return state;
  }

  const incomingSession = incoming.session_id?.trim() || "";
  if (incomingSession) {
    if (state.retiredSessionIds.has(incomingSession)) {
      return state;
    }
    if (
      state.activeSessionId !== null &&
      state.activeSessionId !== incomingSession
    ) {
      const nextRetired = new Set(state.retiredSessionIds);
      nextRetired.add(state.activeSessionId);
      if (nextRetired.size > MAX_RETIRED_SESSIONS) {
        const oldest = nextRetired.values().next().value;
        if (oldest !== undefined) {
          nextRetired.delete(oldest);
        }
      }
      const nextIds = new Set<string>([incoming.utterance_id]);
      return {
        items: [incoming],
        revision: Math.max(state.revision, rev),
        clearEpoch: Math.max(state.clearEpoch, incomingEpoch),
        activeSessionId: incomingSession,
        retiredSessionIds: nextRetired,
        sessionUtteranceIds: nextIds,
        sessionUtteranceCount:
          incoming.session_utterance_count && incoming.session_utterance_count > 0
            ? incoming.session_utterance_count
            : 1,
        pendingTranslations: new Map(),
      };
    }
  }

  const nextActiveSession =
    state.activeSessionId ?? (incomingSession || null);
  const nextPending = new Map(state.pendingTranslations);
  const nextItems = upsertSubtitleItem(
    state.items,
    incoming,
    nextPending,
    maxItems,
  );
  const hadId = state.sessionUtteranceIds.has(incoming.utterance_id);
  const nextIds = hadId
    ? state.sessionUtteranceIds
    : new Set(state.sessionUtteranceIds).add(incoming.utterance_id);
  const nextCount =
    incoming.session_utterance_count && incoming.session_utterance_count > 0
      ? incoming.session_utterance_count
      : hadId
        ? state.sessionUtteranceCount
        : state.sessionUtteranceCount + 1;

  return {
    ...state,
    items: nextItems,
    revision: Math.max(state.revision, rev),
    clearEpoch: Math.max(state.clearEpoch, incomingEpoch),
    activeSessionId: nextActiveSession,
    sessionUtteranceIds: nextIds,
    sessionUtteranceCount: nextCount,
    pendingTranslations: nextPending,
  };
}

export function applyTranslationToState(
  state: LiveSubtitleReducerState,
  payload: TranslationDeltaEvent | SubtitleEvent,
  maxItems: number,
): LiveSubtitleReducerState {
  if (!isTranslationDeltaEvent(payload)) {
    return applySubtitleUpdateToState(state, payload, maxItems);
  }

  const rev = payload.live_revision ?? 0;
  if (rev > 0 && rev <= state.revision) {
    return state;
  }
  const incomingEpoch = payload.clear_epoch ?? 0;
  if (incomingEpoch > 0 && incomingEpoch < state.clearEpoch) {
    return state;
  }

  const existingIdx = state.items.findIndex(
    (item) => item.utterance_id === payload.utterance_id,
  );
  const prev = existingIdx >= 0 ? state.items[existingIdx] : undefined;
  if (!prev) {
    const nextPending = new Map(state.pendingTranslations);
    if (
      !nextPending.has(payload.utterance_id) &&
      nextPending.size >= MAX_PENDING_TRANSLATIONS
    ) {
      const oldestKey = nextPending.keys().next().value;
      if (oldestKey !== undefined) {
        nextPending.delete(oldestKey);
      }
    }
    nextPending.set(payload.utterance_id, payload);
    return {
      ...state,
      revision: Math.max(state.revision, rev),
      clearEpoch: Math.max(state.clearEpoch, incomingEpoch),
      pendingTranslations: nextPending,
    };
  }

  const nextItems = state.items.slice();
  nextItems[existingIdx] = applyDeltaToSubtitle(prev, payload);
  return {
    ...state,
    items: nextItems,
    revision: Math.max(state.revision, rev),
    clearEpoch: Math.max(state.clearEpoch, incomingEpoch),
  };
}

export type BufferedLiveEvent =
  | { kind: "update"; payload: SubtitleEvent }
  | { kind: "translation"; payload: TranslationDeltaEvent | SubtitleEvent }
  | { kind: "cleared"; payload: SubtitleClearEvent };

export function replayBufferedLiveEvents(
  initial: LiveSubtitleReducerState,
  events: BufferedLiveEvent[],
  maxItems: number,
): LiveSubtitleReducerState {
  let state = initial;
  for (const ev of events) {
    if (ev.kind === "cleared") {
      state = applyClearToReducerState(state, ev.payload);
    } else if (ev.kind === "update") {
      state = applySubtitleUpdateToState(state, ev.payload, maxItems);
    } else {
      state = applyTranslationToState(state, ev.payload, maxItems);
    }
  }
  return state;
}
