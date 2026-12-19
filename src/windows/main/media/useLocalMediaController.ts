import { useCallback, useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { flushSync } from "react-dom";
import {
  type MediaCapabilities,
  type MediaControlAction,
  type MediaCue,
  type MediaCueEvent,
  type MediaInfo,
  type MediaJob,
  type MediaJobAction,
  type MediaJobMode,
  type MediaLayout,
  type MediaPlayback,
  type MediaPosition,
  type MediaVideoSubtitles,
  type MediaViewport,
  type SubtitleToken,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { isTauriRuntime } from "../layout";
import {
  DEFAULT_VIDEO_STYLE,
  DEFAULT_VIDEO_SUBTITLES,
  type DisplayMediaCue,
  MAX_AUDIO_CLIP_MS,
  MOCK_CAPABILITIES,
  MOCK_CUES,
  MOCK_JOBS,
  MOCK_MEDIA_INFO,
  type MediaPlayerPrefs,
  SUPPORTED_MEDIA_EXTENSIONS,
  extractFileStem,
  findActiveCueIndex,
  loadMediaPlayerPrefs,
  mergeDisplayCues,
  sanitizeVideoSubtitles,
  saveMediaPlayerPrefs,
  shouldClearPreviews,
  viewportEquals,
} from "./mediaUtils";

export interface UseLocalMediaControllerOptions {
  onNotice: (status: string | null, error?: string | null) => void;
  /** Optional getter for the current video stage physical viewport rect. */
  getViewportRect?: () => MediaViewport | null;
}

export interface OpenPlayerOptions {
  track?: number;
  jobId?: string;
  layout?: MediaLayout;
  viewport?: MediaViewport | null;
}

interface PendingCueEvent {
  kind: "preview" | "subtitles";
  event: MediaCueEvent;
}

interface PlaybackAnchor {
  sessionId: number;
  revision: number;
  positionMs: number;
  speed: number;
  paused: boolean;
  ended: boolean;
  durationMs: number;
  receivedAt: number;
}

interface ViewportQueueState {
  sessionId: number;
  inFlight: boolean;
  hasPending: boolean;
  pendingRect: MediaViewport | null;
  hasSent: boolean;
  lastSentRect: MediaViewport | null;
  rafId: number | null;
}

export interface LocalMediaController {
  capabilities: MediaCapabilities | null;
  capabilitiesLoading: boolean;
  jobs: MediaJob[];
  mediaMap: Record<string, MediaInfo>;
  selectedJobId: string | null;
  selectedJob: MediaJob | null;
  selectedMedia: MediaInfo | null;
  /** Actual playback session (independent from selectedJob). */
  playback: MediaPlayback | null;
  /** Media metadata for the currently playing session (may differ from selectedMedia). */
  playbackMedia: MediaInfo | null;
  /** True when active playback session matches selectedJob's media_id and track. */
  isPlaybackForSelectedMedia: boolean;
  /** True when active playback's video subtitle source is the selectedJob. */
  isSelectedJobSubtitleSource: boolean;
  cues: DisplayMediaCue[];
  cuesLoading: boolean;
  committedCount: number;
  previewCount: number;
  /** Currently active cue ID for the selected job (only updates when cue changes). */
  activeCueId: string | null;
  activeCueIndex: number;
  /** Saved user preferences (volume, speed, video subtitles mode & style). */
  playerPrefs: MediaPlayerPrefs;
  importing: boolean;
  startingJob: boolean;
  openingPlayer: boolean;
  exporting: boolean;
  playingClipCueId: string | null;
  tokensByText: Record<string, SubtitleToken[]>;
  importMode: MediaJobMode;
  setImportMode: (mode: MediaJobMode) => void;
  importTranslate: boolean;
  setImportTranslate: (translate: boolean) => void;
  /** Read interpolated playback position (ms) without triggering React re-renders. */
  getPlaybackPositionMs: () => number;
  /** Subscribe to interpolated playback position updates (isolated from subtitle list). */
  subscribePosition: (listener: (positionMs: number) => void) => () => void;
  /** Schedule a rAF-coalesced, single-in-flight media_viewport update for the active session. */
  reportViewport: (rect: MediaViewport | null) => void;
  refreshSnapshot: () => Promise<void>;
  selectJob: (jobId: string) => void;
  /** Switch selected job back to the currently playing media/subtitle job. */
  selectPlayingJob: () => void;
  importAndStart: (overrideMode?: MediaJobMode) => Promise<void>;
  openPlayerForSelected: (options?: OpenPlayerOptions) => Promise<boolean>;
  sendPlaybackControl: (action: MediaControlAction) => Promise<boolean>;
  bindSubtitleJob: (jobId: string) => Promise<boolean>;
  updateVideoSubtitles: (next: MediaVideoSubtitles) => Promise<boolean>;
  switchTrack: (trackIndex: number) => Promise<void>;
  controlJob: (jobId: string, action: MediaJobAction) => Promise<void>;
  restartSelectedWithOptions: (opts: {
    track?: number;
    translate?: boolean;
    mode?: MediaJobMode;
  }) => Promise<void>;
  playCueClip: (cue: DisplayMediaCue) => Promise<void>;
  stopCueClip: () => void;
  exportSubtitles: (format: "srt" | "json") => Promise<void>;
  ensureTokensForText: (text: string) => Promise<SubtitleToken[]>;
}

function countPreviewMap(
  previewByBlock: Map<number, Map<string, MediaCue>>,
): number {
  let total = 0;
  for (const map of previewByBlock.values()) {
    total += map.size;
  }
  return total;
}

export function useLocalMediaController({
  onNotice,
  getViewportRect,
}: UseLocalMediaControllerOptions): LocalMediaController {
  const [capabilities, setCapabilities] = useState<MediaCapabilities | null>(
    null,
  );
  const [capabilitiesLoading, setCapabilitiesLoading] = useState(true);
  const [jobs, setJobs] = useState<MediaJob[]>([]);
  const [mediaMap, setMediaMap] = useState<Record<string, MediaInfo>>({});
  const [selectedJobId, setSelectedJobId] = useState<string | null>(null);
  const [cues, setCues] = useState<DisplayMediaCue[]>([]);
  const [cuesLoading, setCuesLoading] = useState(false);
  const [playback, setPlayback] = useState<MediaPlayback | null>(null);
  const [activeCueId, setActiveCueId] = useState<string | null>(null);
  const [playerPrefs, setPlayerPrefs] = useState<MediaPlayerPrefs>(() =>
    loadMediaPlayerPrefs(),
  );

  const [importMode, setImportMode] = useState<MediaJobMode>("watch");
  // Per docs/LOCAL_MEDIA.md section 1: default translate to false so user explicitly opts in.
  const [importTranslate, setImportTranslate] = useState(false);

  const [importing, setImporting] = useState(false);
  const [startingJob, setStartingJob] = useState(false);
  const [openingPlayer, setOpeningPlayer] = useState(false);
  const [exporting, setExporting] = useState(false);
  const [playingClipCueId, setPlayingClipCueId] = useState<string | null>(null);
  const [tokensByText, setTokensByText] = useState<
    Record<string, SubtitleToken[]>
  >({});

  // Refs for stable access inside async callbacks and rAF loops
  const getViewportRectRef = useRef(getViewportRect);
  getViewportRectRef.current = getViewportRect;

  const selectedJobIdRef = useRef<string | null>(null);
  selectedJobIdRef.current = selectedJobId;

  const jobsRef = useRef<MediaJob[]>([]);
  jobsRef.current = jobs;

  const cuesRef = useRef<DisplayMediaCue[]>([]);
  cuesRef.current = cues;

  const playbackRef = useRef<MediaPlayback | null>(null);
  const activeCueIdRef = useRef<string | null>(null);
  activeCueIdRef.current = activeCueId;

  const playerPrefsRef = useRef<MediaPlayerPrefs>(playerPrefs);
  playerPrefsRef.current = playerPrefs;

  const isPlaybackForSelectedRef = useRef(false);

  // Per-job subtitle snapshot & revision buffering
  const committedCuesRef = useRef<Map<string, MediaCue>>(new Map());
  const committedByBlockRef = useRef<Map<number, Set<string>>>(new Map());
  const previewByBlockRef = useRef<Map<number, Map<string, MediaCue>>>(
    new Map(),
  );
  const subtitleRevisionRef = useRef<number>(0);
  const snapshotLoadingJobRef = useRef<string | null>(null);
  const pendingCueEventsRef = useRef<PendingCueEvent[]>([]);
  const snapshotReqSeqRef = useRef<number>(0);

  // Playback clock anchor (isolated from React state)
  const playbackAnchorRef = useRef<PlaybackAnchor>({
    sessionId: 0,
    revision: 0,
    positionMs: 0,
    speed: 1,
    paused: true,
    ended: false,
    durationMs: 0,
    receivedAt: performance.now(),
  });
  const positionListenersRef = useRef<Set<(positionMs: number) => void>>(
    new Set(),
  );

  // Serialized media_open queue & resync guards
  const openChainRef = useRef<Promise<void>>(Promise.resolve());
  const openInFlightRef = useRef<number>(0);
  const statusResyncInFlightRef = useRef<boolean>(false);
  const mockSessionSeqRef = useRef<number>(1);
  const mockRevSeqRef = useRef<number>(1);

  // Per-session viewport queue
  const viewportQueueRef = useRef<ViewportQueueState | null>(null);

  // Audio clip & tokenizer refs
  const clipAudioRef = useRef<HTMLAudioElement | null>(null);
  const clipRequest = useRef(0);
  const clipUrlRef = useRef<string | null>(null);
  const tokenInflightRef = useRef<Map<string, Promise<SubtitleToken[]>>>(
    new Map(),
  );
  const tokensRef = useRef<Record<string, SubtitleToken[]>>({});
  tokensRef.current = tokensByText;

  const computeInterpolatedPosition = useCallback((): number => {
    const anchor = playbackAnchorRef.current;
    if (anchor.sessionId <= 0) return 0;
    const maxDuration =
      anchor.durationMs > 0 ? anchor.durationMs : Number.MAX_SAFE_INTEGER;
    if (anchor.paused || anchor.ended) {
      return Math.min(maxDuration, Math.max(0, Math.round(anchor.positionMs)));
    }
    const elapsed = Math.max(0, performance.now() - anchor.receivedAt);
    return Math.min(
      maxDuration,
      Math.max(0, Math.round(anchor.positionMs + elapsed * anchor.speed)),
    );
  }, []);

  const syncActiveCueForPosition = useCallback((posMs: number) => {
    if (!isPlaybackForSelectedRef.current) {
      if (activeCueIdRef.current !== null) {
        activeCueIdRef.current = null;
        setActiveCueId(null);
      }
      return;
    }
    const list = cuesRef.current;
    const idx = findActiveCueIndex(list, posMs);
    const nextId = idx >= 0 && list[idx] ? list[idx]!.id : null;
    if (nextId !== activeCueIdRef.current) {
      activeCueIdRef.current = nextId;
      setActiveCueId(nextId);
    }
  }, []);

  const notifyPositionListeners = useCallback(
    (posMs: number) => {
      for (const listener of positionListenersRef.current) {
        listener(posMs);
      }
      syncActiveCueForPosition(posMs);
    },
    [syncActiveCueForPosition],
  );

  const subscribePosition = useCallback(
    (listener: (positionMs: number) => void) => {
      positionListenersRef.current.add(listener);
      listener(computeInterpolatedPosition());
      return () => {
        positionListenersRef.current.delete(listener);
      };
    },
    [computeInterpolatedPosition],
  );

  const persistPrefs = useCallback((patch: Partial<MediaPlayerPrefs>) => {
    const next: MediaPlayerPrefs = {
      ...playerPrefsRef.current,
      ...patch,
      ...(patch.subtitles
        ? { subtitles: sanitizeVideoSubtitles(patch.subtitles) }
        : {}),
    };
    playerPrefsRef.current = next;
    setPlayerPrefs(next);
    saveMediaPlayerPrefs(next);
  }, []);

  const flushViewportQueue = useCallback((queue: ViewportQueueState) => {
    if (queue.inFlight || !queue.hasPending) return;
    const targetRect = queue.pendingRect;
    queue.hasPending = false;
    if (queue.hasSent && viewportEquals(queue.lastSentRect, targetRect)) {
      return;
    }
    if (!isTauriRuntime()) {
      queue.hasSent = true;
      queue.lastSentRect = targetRect;
      return;
    }
    queue.inFlight = true;
    const sessionId = queue.sessionId;
    void ipc
      .mediaViewport(sessionId, targetRect)
      .then(() => {
        queue.hasSent = true;
        queue.lastSentRect = targetRect;
      })
      .catch(() => {
        // Stale session or transient error; next layout change or status resync will recover.
      })
      .finally(() => {
        queue.inFlight = false;
        if (viewportQueueRef.current === queue && queue.hasPending) {
          flushViewportQueue(queue);
        }
      });
  }, []);

  const reportViewport = useCallback(
    (rect: MediaViewport | null) => {
      const current = playbackRef.current;
      if (!current) return;
      const sessionId = current.session_id;
      let queue = viewportQueueRef.current;
      if (!queue || queue.sessionId !== sessionId) {
        if (queue?.rafId !== null && queue?.rafId !== undefined) {
          window.cancelAnimationFrame(queue.rafId);
        }
        queue = {
          sessionId,
          inFlight: false,
          hasPending: false,
          pendingRect: null,
          hasSent: false,
          lastSentRect: null,
          rafId: null,
        };
        viewportQueueRef.current = queue;
      }
      queue.pendingRect = rect;
      queue.hasPending = true;
      // Hiding must work even when the WebView stops scheduling frames.
      if (rect === null) {
        if (queue.rafId !== null) window.cancelAnimationFrame(queue.rafId);
        queue.rafId = null;
        flushViewportQueue(queue);
        return;
      }
      if (queue.rafId !== null) return;
      const capturedQueue = queue;
      capturedQueue.rafId = window.requestAnimationFrame(() => {
        capturedQueue.rafId = null;
        if (viewportQueueRef.current !== capturedQueue) return;
        flushViewportQueue(capturedQueue);
      });
    },
    [flushViewportQueue],
  );

  const mountedRef = useRef(false);
  useLayoutEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      reportViewport(null);
    };
  }, [reportViewport]);

  const rebuildCues = useCallback(() => {
    const merged = mergeDisplayCues(
      committedCuesRef.current,
      previewByBlockRef.current,
    );
    cuesRef.current = merged;
    setCues(merged);


    syncActiveCueForPosition(computeInterpolatedPosition());
  }, [computeInterpolatedPosition, syncActiveCueForPosition]);

  const stopCueClip = useCallback(() => {
    clipRequest.current++;
    if (clipAudioRef.current) {
      clipAudioRef.current.onended = null;
      clipAudioRef.current.onerror = null;
      clipAudioRef.current.pause();
      clipAudioRef.current.src = "";
      clipAudioRef.current = null;
    }
    if (clipUrlRef.current) {
      URL.revokeObjectURL(clipUrlRef.current);
      clipUrlRef.current = null;
    }
    setPlayingClipCueId(null);
  }, []);

  const fetchMediaInfoMap = useCallback(async (mediaIds: string[]) => {
    const unique = Array.from(new Set(mediaIds.filter(Boolean)));
    if (unique.length === 0) return;
    const entries = await Promise.all(
      unique.map(async (id) => {
        try {
          const info = await ipc.mediaInfo(id);
          return [id, info] as const;
        } catch {
          return null;
        }
      }),
    );
    setMediaMap((prev) => {
      let changed = false;
      const next = { ...prev };
      for (const entry of entries) {
        if (entry) {
          next[entry[0]] = entry[1];
          changed = true;
        }
      }
      return changed ? next : prev;
    });
  }, []);

  const resyncPlaybackStatusRef = useRef<() => Promise<void>>(async () => {});

  const applyPlaybackState = useCallback(
    (
      pb: MediaPlayback | null,
      source: "event" | "control" | "status" | "open",
    ) => {
      const current = playbackRef.current;
      if (pb === null) {
        if (source === "event" && openInFlightRef.current > 0) {
          // Null close event may interleave with an in-flight media_open.
          void resyncPlaybackStatusRef.current();
          return;
        }
        const prevSessionId = current?.session_id;
        playbackRef.current = null;
        setPlayback(null);
        playbackAnchorRef.current = {
          sessionId: 0,
          revision: 0,
          positionMs: 0,
          speed: 1,
          paused: true,
          ended: false,
          durationMs: 0,
          receivedAt: performance.now(),
        };
        if (prevSessionId && viewportQueueRef.current?.sessionId === prevSessionId) {
          if (viewportQueueRef.current.rafId !== null) {
            window.cancelAnimationFrame(viewportQueueRef.current.rafId);
          }
          viewportQueueRef.current = null;
        }
        notifyPositionListeners(0);
        return;
      }

      if (current) {
        if (pb.session_id < current.session_id) return;
        if (pb.session_id === current.session_id) {
          if (pb.revision < current.revision) return;
          if (
            pb.revision === current.revision &&
            source !== "status" &&
            source !== "open"
          ) {
            return;
          }
        }
      }

      const sessionChanged = !current || current.session_id !== pb.session_id;
      playbackRef.current = pb;
      setPlayback(pb);

      playbackAnchorRef.current = {
        sessionId: pb.session_id,
        revision: pb.revision,
        positionMs: pb.position_ms,
        speed: pb.speed || 1,
        paused: pb.paused,
        ended: pb.ended,
        durationMs: pb.duration_ms,
        receivedAt: performance.now(),
      };

      if (sessionChanged) {
        if (viewportQueueRef.current?.rafId !== null && viewportQueueRef.current) {
          window.cancelAnimationFrame(viewportQueueRef.current.rafId);
        }
        viewportQueueRef.current = null;
        setMediaMap((prev) => {
          if (!prev[pb.media_id]) {
            void fetchMediaInfoMap([pb.media_id]);
          }
          return prev;
        });
      }

      notifyPositionListeners(pb.position_ms);
    },
    [fetchMediaInfoMap, notifyPositionListeners],
  );

  const resyncPlaybackStatus = useCallback(async () => {
    if (!isTauriRuntime() || statusResyncInFlightRef.current) return;
    statusResyncInFlightRef.current = true;
    try {
      const pb = await ipc.mediaControl({ type: "status" });
      applyPlaybackState(pb, "status");
    } catch {
      // Ignore transient status failures.
    } finally {
      statusResyncInFlightRef.current = false;
    }
  }, [applyPlaybackState]);

  resyncPlaybackStatusRef.current = resyncPlaybackStatus;

  const applyIncrementalCueEvent = useCallback(
    (kind: "preview" | "subtitles", event: MediaCueEvent): boolean => {
      if (event.subtitle_revision <= subtitleRevisionRef.current) {
        return true;
      }
      if (event.subtitle_revision > subtitleRevisionRef.current + 1) {
        // Revision gap detected -> caller should reload snapshot.
        return false;
      }
      subtitleRevisionRef.current = event.subtitle_revision;

      if (kind === "preview") {
        if (event.cues.length === 0 && event.preview_count === 0) {
          previewByBlockRef.current.clear();
        } else {
          let blockMap = previewByBlockRef.current.get(event.block);
          if (!blockMap) {
            blockMap = new Map<string, MediaCue>();
            previewByBlockRef.current.set(event.block, blockMap);
          }
          for (const cue of event.cues) {
            blockMap.set(cue.id, cue);
          }
          if (event.preview_count === 0) {
            previewByBlockRef.current.clear();
          }
        }
      } else {
        // Committed subtitles for this block replace all previews in this block.
        previewByBlockRef.current.delete(event.block);
        if (event.preview_count === 0) {
          previewByBlockRef.current.clear();
        }
        const prevIds = committedByBlockRef.current.get(event.block);
        if (prevIds) {
          for (const id of prevIds) {
            committedCuesRef.current.delete(id);
          }
        }
        const nextIds = new Set<string>();
        for (const cue of event.cues) {
          committedCuesRef.current.set(cue.id, cue);
          nextIds.add(cue.id);
        }
        committedByBlockRef.current.set(event.block, nextIds);
      }

      const actualCommitted = committedCuesRef.current.size;
      const actualPreview = countPreviewMap(previewByBlockRef.current);
      if (
        actualCommitted !== event.committed_count ||
        actualPreview !== event.preview_count
      ) {
        // Count mismatch -> trigger snapshot reload to stay strictly consistent.
        return false;
      }

      rebuildCues();
      return true;
    },
    [rebuildCues],
  );

  const loadJobSubtitles = useCallback(
    async (jobId: string, silent = false) => {
      const seq = ++snapshotReqSeqRef.current;
      snapshotLoadingJobRef.current = jobId;
      pendingCueEventsRef.current = [];

      if (!silent) {
        committedCuesRef.current = new Map();
        committedByBlockRef.current = new Map();
        previewByBlockRef.current = new Map();
        subtitleRevisionRef.current = 0;
        cuesRef.current = [];
        setCues([]);


      }

      if (!isTauriRuntime()) {
        for (const cue of MOCK_CUES) {
          committedCuesRef.current.set(cue.id, cue);
        }
        subtitleRevisionRef.current = MOCK_CUES.length;
        snapshotLoadingJobRef.current = null;
        rebuildCues();
        return;
      }

      if (!silent) setCuesLoading(true);
      try {
        const snapshot = await ipc.mediaSubtitleSnapshot(jobId);
        if (
          selectedJobIdRef.current !== jobId ||
          snapshotReqSeqRef.current !== seq
        ) {
          return;
        }

        const nextCommitted = new Map<string, MediaCue>();
        for (const cue of snapshot.committed) {
          nextCommitted.set(cue.id, cue);
        }
        const nextPreviewByBlock = new Map<number, Map<string, MediaCue>>();
        if (snapshot.preview.length > 0) {
          const blockKey = snapshot.preview_block ?? -1;
          const blockMap = new Map<string, MediaCue>();
          for (const cue of snapshot.preview) {
            blockMap.set(cue.id, cue);
          }
          nextPreviewByBlock.set(blockKey, blockMap);
        }

        committedCuesRef.current = nextCommitted;
        committedByBlockRef.current = new Map();
        previewByBlockRef.current = nextPreviewByBlock;
        subtitleRevisionRef.current = snapshot.subtitle_revision;

        // Sync counts back into jobs array if newer
        setJobs((prev) =>
          prev.map((item) =>
            item.id === snapshot.job_id &&
            snapshot.subtitle_revision >= item.subtitle_revision
              ? {
                  ...item,
                  committed_count: snapshot.committed_count,
                  preview_count: snapshot.preview_count,
                  subtitle_revision: snapshot.subtitle_revision,
                }
              : item,
          ),
        );

        // Replay buffered incremental events newer than snapshot revision
        const buffered = pendingCueEventsRef.current
          .filter(
            (item) =>
              item.event.job_id === jobId &&
              item.event.subtitle_revision > snapshot.subtitle_revision,
          )
          .sort(
            (a, b) => a.event.subtitle_revision - b.event.subtitle_revision,
          );
        pendingCueEventsRef.current = [];
        snapshotLoadingJobRef.current = null;

        let replayOk = true;
        for (const item of buffered) {
          if (!applyIncrementalCueEvent(item.kind, item.event)) {
            replayOk = false;
            break;
          }
        }
        if (replayOk) {
          rebuildCues();
        } else {
          void loadJobSubtitles(jobId, true);
        }
      } catch (err) {
        if (
          selectedJobIdRef.current === jobId &&
          snapshotReqSeqRef.current === seq
        ) {
          snapshotLoadingJobRef.current = null;
          onNotice(null, `加载字幕失败：${parseAppError(err).message}`);
        }
      } finally {
        if (
          selectedJobIdRef.current === jobId &&
          snapshotReqSeqRef.current === seq
        ) {
          setCuesLoading(false);
        }
      }
    },
    [applyIncrementalCueEvent, onNotice, rebuildCues],
  );

  const refreshSnapshot = useCallback(async () => {
    setCapabilitiesLoading(true);
    if (!isTauriRuntime()) {
      setCapabilities(MOCK_CAPABILITIES);
      setMediaMap({ [MOCK_MEDIA_INFO.id]: MOCK_MEDIA_INFO });
      setJobs(MOCK_JOBS);
      setSelectedJobId((prev) => prev ?? MOCK_JOBS[0]?.id ?? null);
      setCapabilitiesLoading(false);
      return;
    }

    try {
      const [caps, jobList, pb] = await Promise.all([
        ipc.mediaCapabilities(),
        ipc.mediaJobs(),
        ipc.mediaControl({ type: "status" }).catch(() => null),
      ]);
      setCapabilities(caps);
      if (!caps.libmpv) setImportMode("full");
      setJobs(jobList);
      applyPlaybackState(pb, "status");

      const mediaIds = jobList.map((j) => j.media_id);
      if (pb) mediaIds.push(pb.media_id);
      await fetchMediaInfoMap(mediaIds);

      setSelectedJobId((prev) => {
        if (prev && jobList.some((j) => j.id === prev)) return prev;
        if (pb) {
          if (pb.subtitle_job_id) {
            const subJob = jobList.find((j) => j.id === pb.subtitle_job_id);
            if (subJob) return subJob.id;
          }
          const matching = jobList.find(
            (j) => j.media_id === pb.media_id && j.track === pb.track,
          );
          if (matching) return matching.id;
        }
        return jobList[0]?.id ?? null;
      });
    } catch (err) {
      onNotice(null, `读取本地媒体状态失败：${parseAppError(err).message}`);
    } finally {
      setCapabilitiesLoading(false);
    }
  }, [applyPlaybackState, fetchMediaInfoMap, onNotice]);

  // Subscribe to all 6 events first, then fetch initial snapshot (docs/LOCAL_MEDIA.md section 4).
  useEffect(() => {
    let disposed = false;

    if (!isTauriRuntime()) {
      void refreshSnapshot();
      return () => {
        disposed = true;
        stopCueClip();
      };
    }

    const handleCueEvent = (kind: "preview" | "subtitles", event: MediaCueEvent) => {
      if (disposed) return;
      // Keep job counts synchronized in sidebar
      setJobs((prev) =>
        prev.map((item) =>
          item.id === event.job_id &&
          event.subtitle_revision >= item.subtitle_revision
            ? {
                ...item,
                committed_count: event.committed_count,
                preview_count: event.preview_count,
                subtitle_revision: event.subtitle_revision,
              }
            : item,
        ),
      );

      if (event.job_id !== selectedJobIdRef.current) return;
      if (snapshotLoadingJobRef.current === event.job_id) {
        pendingCueEventsRef.current.push({ kind, event });
        return;
      }
      const ok = applyIncrementalCueEvent(kind, event);
      if (!ok) {
        void loadJobSubtitles(event.job_id, true);
      }
    };

    const setup = async () => {
      const unlisteners = await Promise.all([
        ipc.onMediaPlayback((pb) => {
          if (disposed) return;
          applyPlaybackState(pb, "event");
        }),
        ipc.onMediaPosition((pos: MediaPosition) => {
          if (disposed) return;
          const current = playbackRef.current;
          if (!current || current.session_id !== pos.session_id) {
            if (!current || pos.session_id > current.session_id) {
              void resyncPlaybackStatus();
            }
            return;
          }
          const anchor = playbackAnchorRef.current;
          if (pos.revision <= anchor.revision) return;
          if (pos.revision > anchor.revision + 1) {
            void resyncPlaybackStatus();
            return;
          }
          anchor.revision = pos.revision;
          anchor.positionMs = pos.position_ms;
          anchor.receivedAt = performance.now();
          playbackRef.current = {
            ...current,
            revision: pos.revision,
            position_ms: pos.position_ms,
          };
          notifyPositionListeners(pos.position_ms);
        }),
        ipc.onMediaJob((job) => {
          if (disposed) return;
          setJobs((prev) => {
            const exists = prev.some((item) => item.id === job.id);
            if (!exists) return [job, ...prev];
            return prev.map((item) => (item.id === job.id ? job : item));
          });
          setMediaMap((prev) => {
            if (!prev[job.media_id]) {
              void fetchMediaInfoMap([job.media_id]);
            }
            return prev;
          });
          if (
            selectedJobIdRef.current === job.id &&
            job.subtitle_revision >= subtitleRevisionRef.current &&
            (job.preview_count === 0 || shouldClearPreviews(job.status))
          ) {
            if (previewByBlockRef.current.size > 0) {
              previewByBlockRef.current.clear();
              rebuildCues();
            }
            // A pause or failure can discard previews with only a job event.
            if (job.subtitle_revision > subtitleRevisionRef.current) {
              void loadJobSubtitles(job.id, true);
            }
          }
        }),
        ipc.onMediaPreview((event) => handleCueEvent("preview", event)),
        ipc.onMediaSubtitles((event) => handleCueEvent("subtitles", event)),
        ipc.onMediaCompleted((job) => {
          if (disposed) return;
          setJobs((prev) =>
            prev.map((item) => (item.id === job.id ? job : item)),
          );
          onNotice("本地媒体全片字幕识别已完成", null);
        }),
      ]);

      if (disposed) {
        for (const off of unlisteners) off();
        return;
      }

      await refreshSnapshot();

      return () => {
        for (const off of unlisteners) off();
      };
    };

    let cleanup: (() => void) | undefined;
    void setup().then((fn) => {
      if (disposed) {
        fn?.();
      } else {
        cleanup = fn;
      }
    });

    return () => {
      disposed = true;
      cleanup?.();
      stopCueClip();
    };
  }, [
    applyIncrementalCueEvent,
    applyPlaybackState,
    fetchMediaInfoMap,
    loadJobSubtitles,
    notifyPositionListeners,
    onNotice,
    rebuildCues,
    refreshSnapshot,
    resyncPlaybackStatus,
    stopCueClip,
  ]);

  // Reload subtitle snapshot whenever selected job changes.
  useEffect(() => {
    stopCueClip();
    if (!selectedJobId) {
      committedCuesRef.current.clear();
      committedByBlockRef.current.clear();
      previewByBlockRef.current.clear();
      subtitleRevisionRef.current = 0;
      cuesRef.current = [];
      setCues([]);


      activeCueIdRef.current = null;
      setActiveCueId(null);
      return;
    }
    void loadJobSubtitles(selectedJobId);
  }, [loadJobSubtitles, selectedJobId, stopCueClip]);

  const selectedJob = useMemo(
    () => jobs.find((j) => j.id === selectedJobId) ?? null,
    [jobs, selectedJobId],
  );

  const selectedMedia = useMemo(
    () => (selectedJob ? (mediaMap[selectedJob.media_id] ?? null) : null),
    [mediaMap, selectedJob],
  );

  const playbackMedia = useMemo(
    () => (playback ? (mediaMap[playback.media_id] ?? null) : null),
    [mediaMap, playback],
  );

  const isPlaybackForSelectedMedia = Boolean(
    playback &&
      selectedJob &&
      playback.media_id === selectedJob.media_id &&
      playback.track === selectedJob.track,
  );
  isPlaybackForSelectedRef.current = isPlaybackForSelectedMedia;

  const isSelectedJobSubtitleSource = Boolean(
    playback && selectedJob && playback.subtitle_job_id === selectedJob.id,
  );

  // Recompute active cue when switching between jobs or playback status changes
  useEffect(() => {
    syncActiveCueForPosition(computeInterpolatedPosition());
  }, [
    computeInterpolatedPosition,
    isPlaybackForSelectedMedia,
    playback?.session_id,
    syncActiveCueForPosition,
  ]);

  // rAF interpolation clock: ONLY updates isolated listeners and activeCueId (zero list re-renders per frame).
  useEffect(() => {
    if (!playback || playback.paused || playback.ended) return;
    let rafId = 0;
    const tick = () => {
      const anchor = playbackAnchorRef.current;
      if (anchor.paused || anchor.ended || anchor.sessionId <= 0) return;
      const posMs = computeInterpolatedPosition();
      notifyPositionListeners(posMs);
      rafId = window.requestAnimationFrame(tick);
    };
    rafId = window.requestAnimationFrame(tick);
    return () => window.cancelAnimationFrame(rafId);
  }, [computeInterpolatedPosition, notifyPositionListeners, playback]);

  const activeCueIndex = useMemo(() => {
    if (!activeCueId) return -1;
    return cues.findIndex((c) => c.id === activeCueId);
  }, [activeCueId, cues]);

  const selectJob = useCallback((jobId: string) => {
    setSelectedJobId(jobId);
  }, []);

  const selectPlayingJob = useCallback(() => {
    const pb = playbackRef.current;
    if (!pb) return;
    const list = jobsRef.current;
    if (pb.subtitle_job_id) {
      const subJob = list.find((j) => j.id === pb.subtitle_job_id);
      if (subJob) {
        setSelectedJobId(subJob.id);
        return;
      }
    }
    const trackJob = list.find(
      (j) => j.media_id === pb.media_id && j.track === pb.track,
    );
    if (trackJob) {
      setSelectedJobId(trackJob.id);
      return;
    }
    const mediaJob = list.find((j) => j.media_id === pb.media_id);
    if (mediaJob) {
      setSelectedJobId(mediaJob.id);
    }
  }, []);

  // Apply saved user preferences (volume, speed, subtitles) to a newly created session.
  const applySavedPrefsToNewSession = useCallback(
    async (sessionId: number, pb: MediaPlayback) => {
      if (!isTauriRuntime()) return;
      const prefs = playerPrefsRef.current;
      try {
        if (Math.round(pb.volume) !== Math.round(prefs.volume)) {
          const next = await ipc.mediaControl(
            { type: "volume", value: prefs.volume },
            sessionId,
          );
          if (next) applyPlaybackState(next, "control");
        }
        if (Math.abs(pb.speed - prefs.speed) > 0.001) {
          const next = await ipc.mediaControl(
            { type: "speed", value: prefs.speed },
            sessionId,
          );
          if (next) applyPlaybackState(next, "control");
        }
        const next = await ipc.mediaControl(
          { type: "subtitles", value: prefs.subtitles },
          sessionId,
        );
        if (next) applyPlaybackState(next, "control");
      } catch {
        // Non-fatal: session may have been superseded or closed.
      }
    },
    [applyPlaybackState],
  );

  // Serialize media_open requests so rapid clicks never race each other.
  const enqueueOpen = useCallback(
    async (args: {
      mediaId: string;
      track: number;
      jobId?: string;
      layout?: MediaLayout;
      viewport?: MediaViewport | null;
    }): Promise<MediaPlayback | null> => {
      let result: MediaPlayback | null = null;
      const task = openChainRef.current.catch(() => {}).then(async () => {
        openInFlightRef.current += 1;
        try {
          const prevSessionId = playbackRef.current?.session_id ?? 0;
          // Mount the stage before measuring, including watch-mode imports.
          flushSync(() => setOpeningPlayer(true));
          const viewport = args.viewport !== undefined
            ? args.viewport
            : args.layout === "embedded" ? getViewportRectRef.current?.() : null;
          const pb = await ipc.mediaOpen({ ...args, viewport });
          if (!mountedRef.current && viewport) {
            await ipc.mediaViewport(pb.session_id, null).catch(() => {});
          }
          applyPlaybackState(pb, "open");
          if (pb.session_id !== prevSessionId) {
            await applySavedPrefsToNewSession(pb.session_id, pb);
          }
          result = playbackRef.current ?? pb;
        } finally {
          openInFlightRef.current -= 1;
          setOpeningPlayer(false);
        }
      });
      openChainRef.current = task;
      await task;
      return result;
    },
    [applyPlaybackState, applySavedPrefsToNewSession],
  );

  const importAndStart = useCallback(
    async (overrideMode?: MediaJobMode) => {
      const mode = overrideMode ?? importMode;
      if (!isTauriRuntime()) {
        onNotice("浏览器预览模式无法选择本地文件，当前显示示例媒体。", null);
        return;
      }
      if (capabilities && (!capabilities.ffprobe || !capabilities.ffmpeg)) {
        onNotice(
          null,
          "缺少 ffprobe.exe 或 ffmpeg.exe，请先按说明配置本地媒体组件。",
        );
        return;
      }

      if (mode === "watch" && !capabilities?.libmpv) {
        onNotice(null, "边看边识别需要 libmpv-2.dll，请选择全片后台模式。");
        return;
      }
      setImporting(true);
      try {
        const path = await ipc.dialogPickOpenFile("打开本地音视频", [
          ...SUPPORTED_MEDIA_EXTENSIONS,
        ]);
        if (!path) return;
        const media = await ipc.mediaImport(path);
        setMediaMap((prev) => ({ ...prev, [media.id]: media }));
        const firstTrack = media.tracks[0];
        if (!firstTrack) {
          onNotice(null, "所选媒体文件未包含可用音轨。");
          return;
        }

        const job = await ipc.mediaStart({
          mediaId: media.id,
          track: firstTrack.index,
          translate: importTranslate,
          mode,
        });
        setJobs((prev) => {
          const exists = prev.some((item) => item.id === job.id);
          return exists
            ? prev.map((item) => (item.id === job.id ? job : item))
            : [job, ...prev];
        });
        setSelectedJobId(job.id);

        if (mode === "watch" && capabilities?.libmpv) {
          try {
            await enqueueOpen({
              mediaId: media.id,
              track: firstTrack.index,
              jobId: job.id,
              layout: "embedded",
            });
          } catch (err) {
            onNotice(
              null,
              `播放器打开失败，任务已保留，可改用全片后台模式：${parseAppError(err).message}`,
            );
            return;
          }
        }

        onNotice(
          mode === "watch"
            ? "已导入媒体并启动边看边识别（默认内嵌暂停，点击播放即可开始）"
            : "已导入媒体并启动全片后台识别",
          null,
        );
      } catch (err) {
        onNotice(null, `导入本地媒体失败：${parseAppError(err).message}`);
      } finally {
        setImporting(false);
      }
    },
    [capabilities, enqueueOpen, importMode, importTranslate, onNotice],
  );

  const openPlayerForSelected = useCallback(
    async (options?: OpenPlayerOptions) => {
      if (!selectedJob) return false;
      const track = options?.track ?? selectedJob.track;
      const jobId = options?.jobId ?? selectedJob.id;
      const layout = options?.layout ?? "embedded";

      if (!isTauriRuntime()) {
        const sid = mockSessionSeqRef.current++;
        const rev = mockRevSeqRef.current++;
        const mockPb: MediaPlayback = {
          session_id: sid,
          revision: rev,
          media_id: selectedJob.media_id,
          track,
          position_ms: 1_500,
          duration_ms: selectedMedia?.duration_ms ?? 246_000,
          paused: true,
          speed: playerPrefsRef.current.speed,
          volume: playerPrefsRef.current.volume,
          ended: false,
          layout,
          fullscreen: false,
          subtitle_job_id: jobId,
          subtitles: playerPrefsRef.current.subtitles,
        };
        applyPlaybackState(mockPb, "open");
        return true;
      }
      if (capabilities && !capabilities.libmpv) {
        onNotice(null, "缺少 libmpv-2.dll，无法打开本地播放器。");
        return false;
      }

      try {
        await enqueueOpen({
          mediaId: selectedJob.media_id,
          track,
          jobId,
          layout,
          viewport: options?.viewport,
        });
        return true;
      } catch (err) {
        onNotice(null, `打开播放器失败：${parseAppError(err).message}`);
        return false;
      }
    },
    [applyPlaybackState, capabilities, enqueueOpen, onNotice, selectedJob, selectedMedia?.duration_ms],
  );

  const sendPlaybackControl = useCallback(
    async (action: MediaControlAction) => {
      if (action.type === "volume") {
        persistPrefs({ volume: action.value });
      } else if (action.type === "speed") {
        persistPrefs({ speed: action.value });
      } else if (action.type === "subtitles") {
        const merged = sanitizeVideoSubtitles({
          mode: action.value.mode ?? playerPrefsRef.current.subtitles.mode,
          style: {
            ...playerPrefsRef.current.subtitles.style,
            ...(action.value.style ?? {}),
          },
        });
        persistPrefs({ subtitles: merged });
      }

      if (!isTauriRuntime()) {
        const prev = playbackRef.current;
        if (action.type === "status") return Boolean(prev);
        if (action.type === "close") {
          applyPlaybackState(null, "control");
          return true;
        }
        if (!prev) return false;
        const rev = mockRevSeqRef.current++;
        let next: MediaPlayback = { ...prev, revision: rev };
        if (action.type === "play") {
          next = {
            ...next,
            paused: false,
            ended: false,
            position_ms: prev.ended ? 0 : computeInterpolatedPosition(),
          };
        } else if (action.type === "pause") {
          next = {
            ...next,
            paused: true,
            position_ms: computeInterpolatedPosition(),
          };
        } else if (action.type === "seek") {
          next = { ...next, position_ms: action.value, ended: false };
        } else if (action.type === "speed") {
          next = { ...next, speed: action.value };
        } else if (action.type === "volume") {
          next = { ...next, volume: action.value };
        } else if (action.type === "track") {
          next = { ...next, track: action.value };
        } else if (action.type === "layout") {
          next = { ...next, layout: action.value, fullscreen: false };
        } else if (action.type === "fullscreen") {
          next = { ...next, fullscreen: action.value };
        } else if (action.type === "subtitle_job") {
          next = { ...next, subtitle_job_id: action.value };
        } else if (action.type === "subtitles") {
          next = {
            ...next,
            subtitles: sanitizeVideoSubtitles({
              mode: action.value.mode ?? prev.subtitles.mode,
              style: {
                ...DEFAULT_VIDEO_STYLE,
                ...(action.value.style ?? {}),
              },
            }),
          };
        }
        applyPlaybackState(next, "control");
        return true;
      }

      const current = playbackRef.current;
      if (action.type !== "status" && !current) {
        return false;
      }
      const sessionId =
        action.type === "status" ? undefined : current?.session_id;

      try {
        const pb = await ipc.mediaControl(action, sessionId);
        // Ignore stale response if a newer session was opened while in-flight
        if (
          sessionId !== undefined &&
          playbackRef.current?.session_id !== sessionId
        ) {
          return false;
        }
        applyPlaybackState(pb, action.type === "status" ? "status" : "control");
        return true;
      } catch (err) {
        const parsed = parseAppError(err);
        if (parsed.code === "INVALID_INPUT" && sessionId !== undefined) {
          // Stale session_id: resync real status instead of replaying on a new session.
          void resyncPlaybackStatus();
          return false;
        }
        onNotice(null, `播放控制失败：${parsed.message}`);
        return false;
      }
    },
    [
      applyPlaybackState,
      computeInterpolatedPosition,
      onNotice,
      persistPrefs,
      resyncPlaybackStatus,
    ],
  );

  const bindSubtitleJob = useCallback(
    async (jobId: string) => {
      return sendPlaybackControl({ type: "subtitle_job", value: jobId });
    },
    [sendPlaybackControl],
  );

  const updateVideoSubtitles = useCallback(
    async (next: MediaVideoSubtitles) => {
      const sanitized = sanitizeVideoSubtitles(next);
      if (!playbackRef.current) {
        persistPrefs({ subtitles: sanitized });
        return true;
      }
      // Always send full { mode, style } because backend `subtitles` replaces the whole object.
      return sendPlaybackControl({ type: "subtitles", value: sanitized });
    },
    [persistPrefs, sendPlaybackControl],
  );

  const controlJob = useCallback(
    async (jobId: string, action: MediaJobAction) => {
      if (action === "watch" && !capabilities?.libmpv) {
        onNotice(null, "缺少 libmpv-2.dll，无法切换为边看边识别。");
        return;
      }
      if (!isTauriRuntime()) {
        setJobs((prev) =>
          prev.map((j) => {
            if (j.id !== jobId) return j;
            if (action === "pause") return { ...j, status: "paused", preview_count: 0 };
            if (action === "resume") return { ...j, status: "running" };
            if (action === "cancel") return { ...j, status: "cancelled", preview_count: 0 };
            if (action === "watch") return { ...j, mode: "watch" };
            if (action === "full") return { ...j, mode: "full" };
            return j;
          }),
        );
        return;
      }
      try {
        const updated = await ipc.mediaJobControl(jobId, action);
        setJobs((prev) =>
          prev.map((item) => (item.id === updated.id ? updated : item)),
        );
      } catch (err) {
        onNotice(null, `任务控制失败：${parseAppError(err).message}`);
      }
    },
    [capabilities, onNotice],
  );

  const restartSelectedWithOptions = useCallback(
    async (opts: {
      track?: number;
      translate?: boolean;
      mode?: MediaJobMode;
    }) => {
      if (!selectedJob) return;
      if (!isTauriRuntime()) {
        const nextJob: MediaJob = {
          ...selectedJob,
          track: opts.track ?? selectedJob.track,
          translate: opts.translate ?? selectedJob.translate,
          mode: opts.mode ?? selectedJob.mode,
          status: "running",
          error: null,
        };
        setJobs((prev) =>
          prev.map((item) => (item.id === selectedJob.id ? nextJob : item)),
        );
        return;
      }

      setStartingJob(true);
      try {
        if (
          (opts.track !== undefined || opts.translate !== undefined) &&
          ["queued", "running", "waiting", "blocked"].includes(selectedJob.status)
        ) {
          const paused = await ipc.mediaJobControl(selectedJob.id, "pause");
          setJobs((prev) =>
            prev.map((item) => (item.id === paused.id ? paused : item)),
          );
        }
        const nextJob = await ipc.mediaStart({
          mediaId: selectedJob.media_id,
          track: opts.track ?? selectedJob.track,
          translate: opts.translate ?? selectedJob.translate,
          mode: opts.mode ?? selectedJob.mode,
        });
        setJobs((prev) => {
          const exists = prev.some((item) => item.id === nextJob.id);
          return exists
            ? prev.map((item) => (item.id === nextJob.id ? nextJob : item))
            : [nextJob, ...prev];
        });
        setSelectedJobId(nextJob.id);

        // If playback is active for the same media & track, explicitly bind the new job as video subtitle source.
        const pb = playbackRef.current;
        if (
          pb &&
          pb.media_id === nextJob.media_id &&
          pb.track === nextJob.track
        ) {
          await sendPlaybackControl({
            type: "subtitle_job",
            value: nextJob.id,
          });
        }
      } catch (err) {
        onNotice(null, `启动识别任务失败：${parseAppError(err).message}`);
      } finally {
        setStartingJob(false);
      }
    },
    [onNotice, selectedJob, sendPlaybackControl],
  );

  const switchTrack = useCallback(
    async (trackIndex: number) => {
      if (!selectedJob || selectedJob.track === trackIndex) return;
      if (isPlaybackForSelectedMedia) {
        if (!(await sendPlaybackControl({ type: "track", value: trackIndex }))) {
          return;
        }
      }
      await restartSelectedWithOptions({ track: trackIndex });
    },
    [
      isPlaybackForSelectedMedia,
      restartSelectedWithOptions,
      selectedJob,
      sendPlaybackControl,
    ],
  );

  const playCueClip = useCallback(
    async (cue: DisplayMediaCue) => {
      if (!selectedJob) return;
      if (playingClipCueId === cue.id) {
        stopCueClip();
        return;
      }
      stopCueClip();

      if (!isTauriRuntime()) {
        onNotice("浏览器预览模式无法解码本地音频片段。", null);
        return;
      }

      const duration = selectedMedia?.duration_ms ?? cue.end_ms;
      const startMs = Math.max(0, Math.min(cue.start_ms, duration - 1));
      const clampedEndMs = Math.min(
        duration,
        startMs + MAX_AUDIO_CLIP_MS,
        Math.max(startMs + 1, cue.end_ms),
      );

      setPlayingClipCueId(cue.id);
      const request = clipRequest.current;
      try {
        const wav = await ipc.mediaAudioClip(
          selectedJob.media_id,
          selectedJob.track,
          startMs,
          clampedEndMs,
        );
        if (request !== clipRequest.current) return;
        const blob = new Blob([wav], { type: "audio/wav" });
        const url = URL.createObjectURL(blob);
        clipUrlRef.current = url;
        const audio = new Audio(url);
        clipAudioRef.current = audio;
        audio.onended = () => stopCueClip();
        audio.onerror = () => {
          stopCueClip();
          onNotice(null, "原声片段播放失败");
        };
        await audio.play();
      } catch (err) {
        if (request !== clipRequest.current) return;
        stopCueClip();
        onNotice(null, `提取原声片段失败：${parseAppError(err).message}`);
      }
    },
    [
      onNotice,
      playingClipCueId,
      selectedJob,
      selectedMedia?.duration_ms,
      stopCueClip,
    ],
  );

  const exportSubtitles = useCallback(
    async (format: "srt" | "json") => {
      if (!selectedJob) return;
      const exportable = Math.max(
        selectedJob.committed_count,
        committedCuesRef.current.size,
      );
      if (exportable <= 0) {
        onNotice(null, "当前尚无已提交字幕可导出（预览中条目不可导出）。");
        return;
      }
      if (!isTauriRuntime()) {
        onNotice(`浏览器预览模式无法导出 .${format} 文件。`, null);
        return;
      }
      const stem = selectedMedia
        ? extractFileStem(selectedMedia.path)
        : `media-${selectedJob.id.slice(0, 8)}`;
      const savePath = await ipc.dialogPickSaveFile(
        `${stem}.${format}`,
        format,
      );
      if (!savePath) return;

      setExporting(true);
      try {
        const count = await ipc.mediaExport(selectedJob.id, savePath);
        onNotice(`已导出 ${count} 条已提交字幕到 ${savePath}`, null);
      } catch (err) {
        onNotice(null, `导出字幕失败：${parseAppError(err).message}`);
      } finally {
        setExporting(false);
      }
    },
    [onNotice, selectedJob, selectedMedia],
  );

  const ensureTokensForText = useCallback(
    async (text: string): Promise<SubtitleToken[]> => {
      const trimmed = text.trim();
      if (!trimmed) return [];
      const cached = tokensRef.current[trimmed];
      if (cached) return cached;
      const inflight = tokenInflightRef.current.get(trimmed);
      if (inflight) return inflight;

      if (!isTauriRuntime()) {
        const mockTokens: SubtitleToken[] = trimmed.split("").map((ch) => ({
          surface: ch,
          lemma: ch,
          reading: ch,
          pos: "名詞",
          ruby: [{ text: ch, reading: null }],
          lookup_able: /[\u4E00-\u9FFF\u3040-\u30FF]/.test(ch),
        }));
        setTokensByText((prev) => ({ ...prev, [trimmed]: mockTokens }));
        return mockTokens;
      }

      const promise = ipc
        .nlpAnalyzeJapanese(trimmed)
        .then((tokens) => {
          setTokensByText((prev) => ({ ...prev, [trimmed]: tokens }));
          return tokens;
        })
        .catch(() => [])
        .finally(() => {
          tokenInflightRef.current.delete(trimmed);
        });

      tokenInflightRef.current.set(trimmed, promise);
      return promise;
    },
    [],
  );

  return {
    capabilities,
    capabilitiesLoading,
    jobs,
    mediaMap,
    selectedJobId,
    selectedJob,
    selectedMedia,
    playback,
    playbackMedia,
    isPlaybackForSelectedMedia,
    isSelectedJobSubtitleSource,
    cues,
    cuesLoading,
    committedCount: selectedJob?.committed_count ?? 0,
    previewCount: selectedJob?.preview_count ?? 0,
    activeCueId,
    activeCueIndex,
    playerPrefs,
    importing,
    startingJob,
    openingPlayer,
    exporting,
    playingClipCueId,
    tokensByText,
    importMode,
    setImportMode,
    importTranslate,
    setImportTranslate,
    getPlaybackPositionMs: computeInterpolatedPosition,
    subscribePosition,
    reportViewport,
    refreshSnapshot,
    selectJob,
    selectPlayingJob,
    importAndStart,
    openPlayerForSelected,
    sendPlaybackControl,
    bindSubtitleJob,
    updateVideoSubtitles,
    switchTrack,
    controlJob,
    restartSelectedWithOptions,
    playCueClip,
    stopCueClip,
    exportSubtitles,
    ensureTokensForText,
  };
}

export { DEFAULT_VIDEO_SUBTITLES };
