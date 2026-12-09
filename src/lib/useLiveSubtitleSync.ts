import { useCallback, useEffect, useRef, useState } from "react";
import {
  type SubtitleClearEvent,
  type SubtitleEvent,
  type TranslationDeltaEvent,
  ipc,
} from "./ipc";
import {
  type BufferedLiveEvent,
  type LiveSubtitleReducerState,
  applyClearToReducerState,
  applySnapshotToReducerState,
  applySubtitleUpdateToState,
  applyTranslationToState,
  createLiveSubtitleReducerState,
  replayBufferedLiveEvents,
} from "./liveSubtitleSync";

export interface UseLiveSubtitleSyncOptions {
  maxItems: number;
  /** Called whenever a real subtitle update or translation delta is applied (e.g. for overlay pendingCount). */
  onLiveEventApplied?: () => void;
  /** Called whenever live subtitles are cleared or reset for a new capture session. */
  onCleared?: () => void;
}

export interface UseLiveSubtitleSyncResult {
  items: SubtitleEvent[];
  sessionId: string | null;
  sessionUtteranceCount: number;
  clearEpoch: number;
  clearSubtitles: () => Promise<void>;
  refreshSnapshot: () => Promise<void>;
}

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/**
 * Shared live subtitle synchronization hook for both Main Workbench and Floating Overlay.
 * Registers all Tauri event listeners BEFORE fetching the authoritative backend snapshot,
 * buffers in-flight events during bootstrap, and replays only strictly newer `live_revision`
 * increments so neither window misses utterances or revives cleared rows.
 */
export function useLiveSubtitleSync({
  maxItems,
  onLiveEventApplied,
  onCleared,
}: UseLiveSubtitleSyncOptions): UseLiveSubtitleSyncResult {
  const [state, setState] = useState<LiveSubtitleReducerState>(
    createLiveSubtitleReducerState,
  );

  const maxItemsRef = useRef(maxItems);
  maxItemsRef.current = maxItems;
  const onLiveEventAppliedRef = useRef(onLiveEventApplied);
  onLiveEventAppliedRef.current = onLiveEventApplied;
  const onClearedRef = useRef(onCleared);
  onClearedRef.current = onCleared;

  const stateRef = useRef(state);
  stateRef.current = state;

  const commitState = useCallback(
    (updater: (prev: LiveSubtitleReducerState) => LiveSubtitleReducerState) => {
      setState((prev) => {
        const next = updater(prev);
        stateRef.current = next;
        return next;
      });
    },
    [],
  );

  const refreshSnapshot = useCallback(async () => {
    if (!isTauriRuntime()) return;
    try {
      const snap = await ipc.subtitleGetLiveSnapshot();
      const prevEpoch = stateRef.current.clearEpoch;
      const prevSession = stateRef.current.activeSessionId;
      commitState((prev) =>
        applySnapshotToReducerState(prev, snap, maxItemsRef.current),
      );
      if (
        snap.clear_epoch > prevEpoch ||
        (snap.session_id && prevSession && snap.session_id !== prevSession)
      ) {
        onClearedRef.current?.();
      }
    } catch {
      // Ignore transient snapshot read errors; subsequent live events or next show recovers.
    }
  }, [commitState]);

  const clearSubtitles = useCallback(async () => {
    if (!isTauriRuntime()) {
      commitState((prev) => applyClearToReducerState(prev));
      onClearedRef.current?.();
      return;
    }
    try {
      const cleared = await ipc.subtitleClearLive();
      commitState((prev) => applyClearToReducerState(prev, cleared));
      onClearedRef.current?.();
    } catch {
      commitState((prev) => applyClearToReducerState(prev));
      onClearedRef.current?.();
    }
  }, [commitState]);

  useEffect(() => {
    if (!isTauriRuntime()) {
      return;
    }

    let disposed = false;
    let ready = false;
    const buffer: BufferedLiveEvent[] = [];
    const unlisteners: Array<() => void> = [];

    const handleLiveEvent = (event: BufferedLiveEvent) => {
      if (disposed) return;
      if (!ready) {
        buffer.push(event);
        return;
      }

      const prevState = stateRef.current;
      let nextState: LiveSubtitleReducerState;
      if (event.kind === "cleared") {
        nextState = applyClearToReducerState(prevState, event.payload);
      } else if (event.kind === "update") {
        nextState = applySubtitleUpdateToState(
          prevState,
          event.payload,
          maxItemsRef.current,
        );
      } else {
        nextState = applyTranslationToState(
          prevState,
          event.payload,
          maxItemsRef.current,
        );
      }

      if (nextState === prevState) {
        return;
      }

      stateRef.current = nextState;
      setState(nextState);

      if (
        event.kind === "cleared" ||
        (nextState.activeSessionId !== null &&
          prevState.activeSessionId !== null &&
          nextState.activeSessionId !== prevState.activeSessionId)
      ) {
        onClearedRef.current?.();
      } else {
        onLiveEventAppliedRef.current?.();
      }

      // Detect revision gaps (e.g. webview throttling) and resync from authoritative backend snapshot.
      const incomingRev =
        event.kind === "cleared"
          ? event.payload.live_revision
          : (event.payload.live_revision ?? 0);
      if (
        prevState.revision > 0 &&
        incomingRev > prevState.revision + 1
      ) {
        void refreshSnapshot();
      }
    };

    void (async () => {
      try {
        const [uUpdate, uTrans, uCleared] = await Promise.all([
          ipc.onSubtitleUpdate((payload: SubtitleEvent) =>
            handleLiveEvent({ kind: "update", payload }),
          ),
          ipc.onSubtitleTranslation(
            (payload: TranslationDeltaEvent | SubtitleEvent) =>
              handleLiveEvent({ kind: "translation", payload }),
          ),
          ipc.onSubtitleCleared((payload: SubtitleClearEvent) =>
            handleLiveEvent({ kind: "cleared", payload }),
          ),
        ]);

        if (disposed) {
          uUpdate();
          uTrans();
          uCleared();
          return;
        }
        unlisteners.push(uUpdate, uTrans, uCleared);

        try {
          const snap = await ipc.subtitleGetLiveSnapshot();
          if (disposed) return;
          const prevEpoch = stateRef.current.clearEpoch;
          const base = applySnapshotToReducerState(
            stateRef.current,
            snap,
            maxItemsRef.current,
          );
          const replayed = replayBufferedLiveEvents(
            base,
            buffer,
            maxItemsRef.current,
          );
          buffer.length = 0;
          ready = true;
          stateRef.current = replayed;
          setState(replayed);
          if (replayed.clearEpoch > prevEpoch) {
            onClearedRef.current?.();
          }
        } catch {
          if (disposed) return;
          const replayed = replayBufferedLiveEvents(
            stateRef.current,
            buffer,
            maxItemsRef.current,
          );
          buffer.length = 0;
          ready = true;
          stateRef.current = replayed;
          setState(replayed);
        }
      } catch {
        ready = true;
      }
    })();

    return () => {
      disposed = true;
      for (const unlisten of unlisteners) {
        unlisten();
      }
    };
  }, [refreshSnapshot]);

  return {
    items: state.items,
    sessionId: state.activeSessionId,
    sessionUtteranceCount: state.sessionUtteranceCount,
    clearEpoch: state.clearEpoch,
    clearSubtitles,
    refreshSnapshot,
  };
}
