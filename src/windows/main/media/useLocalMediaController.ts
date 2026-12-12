import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  type MediaCapabilities,
  type MediaControlAction,
  type MediaCue,
  type MediaInfo,
  type MediaJob,
  type MediaJobAction,
  type MediaJobMode,
  type MediaPlayback,
  type SubtitleToken,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { isTauriRuntime } from "../layout";
import {
  type DisplayMediaCue,
  MAX_AUDIO_CLIP_MS,
  MOCK_CAPABILITIES,
  MOCK_CUES,
  MOCK_JOBS,
  MOCK_MEDIA_INFO,
  SUPPORTED_MEDIA_EXTENSIONS,
  extractFileStem,
  findActiveCueIndex,
  mergeDisplayCues,
  shouldClearPreviews,
} from "./mediaUtils";

export interface UseLocalMediaControllerOptions {
  onNotice: (status: string | null, error?: string | null) => void;
}

export interface LocalMediaController {
  capabilities: MediaCapabilities | null;
  capabilitiesLoading: boolean;
  jobs: MediaJob[];
  mediaMap: Record<string, MediaInfo>;
  selectedJobId: string | null;
  selectedJob: MediaJob | null;
  selectedMedia: MediaInfo | null;
  cues: DisplayMediaCue[];
  cuesLoading: boolean;
  playback: MediaPlayback | null;
  /** Smoothly interpolated playback position (ms) when playing the selected media. */
  displayPositionMs: number;
  isPlaybackForSelectedMedia: boolean;
  activeCueIndex: number;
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
  refreshSnapshot: () => Promise<void>;
  selectJob: (jobId: string) => void;
  importAndStart: (overrideMode?: MediaJobMode) => Promise<void>;
  openPlayerForSelected: (trackOverride?: number) => Promise<boolean>;
  sendPlaybackControl: (action: MediaControlAction) => Promise<boolean>;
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

export function useLocalMediaController({
  onNotice,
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
  const [displayPositionMs, setDisplayPositionMs] = useState(0);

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

  const selectedJobIdRef = useRef<string | null>(null);
  selectedJobIdRef.current = selectedJobId;

  const committedCuesRef = useRef<Map<string, MediaCue>>(new Map());
  const committedByBlockRef = useRef<Map<number, Set<string>>>(new Map());
  const previewByBlockRef = useRef<Map<number, Map<string, MediaCue>>>(
    new Map(),
  );

  const playbackAnchorRef = useRef<{
    positionMs: number;
    timestampMs: number;
    speed: number;
    running: boolean;
  }>({
    positionMs: 0,
    timestampMs: performance.now(),
    speed: 1,
    running: false,
  });

  const clipAudioRef = useRef<HTMLAudioElement | null>(null);
  const clipRequest = useRef(0);
  const clipUrlRef = useRef<string | null>(null);
  const tokenInflightRef = useRef<Map<string, Promise<SubtitleToken[]>>>(
    new Map(),
  );
  const tokensRef = useRef<Record<string, SubtitleToken[]>>({});
  tokensRef.current = tokensByText;

  const rebuildCues = useCallback(() => {
    setCues(
      mergeDisplayCues(committedCuesRef.current, previewByBlockRef.current),
    );
  }, []);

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
    const unique = Array.from(new Set(mediaIds));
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
      const next = { ...prev };
      for (const entry of entries) {
        if (entry) {
          next[entry[0]] = entry[1];
        }
      }
      return next;
    });
  }, []);

  const loadJobSubtitles = useCallback(
    async (jobId: string) => {
      committedCuesRef.current = new Map();
      committedByBlockRef.current = new Map();
      previewByBlockRef.current = new Map();
      setCues([]);

      if (!isTauriRuntime()) {
        for (const cue of MOCK_CUES) {
          committedCuesRef.current.set(cue.id, cue);
        }
        rebuildCues();
        return;
      }

      setCuesLoading(true);
      try {
        const list = await ipc.mediaSubtitles(jobId);
        if (selectedJobIdRef.current !== jobId) return;
        for (const cue of list) {
          committedCuesRef.current.set(cue.id, cue);
        }
        rebuildCues();
      } catch (err) {
        if (selectedJobIdRef.current === jobId) {
          onNotice(null, `加载字幕失败：${parseAppError(err).message}`);
        }
      } finally {
        if (selectedJobIdRef.current === jobId) {
          setCuesLoading(false);
        }
      }
    },
    [onNotice, rebuildCues],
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
      setPlayback(pb);
      if (pb) {
        playbackAnchorRef.current = {
          positionMs: pb.position_ms,
          timestampMs: performance.now(),
          speed: pb.speed || 1,
          running: !pb.paused && !pb.ended,
        };
        setDisplayPositionMs(pb.position_ms);
      }

      await fetchMediaInfoMap(jobList.map((j) => j.media_id));

      setSelectedJobId((prev) => {
        if (prev && jobList.some((j) => j.id === prev)) return prev;
        if (pb) {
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
  }, [fetchMediaInfoMap, onNotice]);

  // Subscribe to all 5 events first, then fetch initial snapshot (docs/LOCAL_MEDIA.md section 4).
  useEffect(() => {
    let disposed = false;

    if (!isTauriRuntime()) {
      void refreshSnapshot();
      return () => {
        disposed = true;
        stopCueClip();
      };
    }

    const setup = async () => {
      const unlisteners = await Promise.all([
        ipc.onMediaPlayback((pb) => {
          if (disposed) return;
          setPlayback(pb);
          if (pb) {
            playbackAnchorRef.current = {
              positionMs: pb.position_ms,
              timestampMs: performance.now(),
              speed: pb.speed || 1,
              running: !pb.paused && !pb.ended,
            };
            setDisplayPositionMs(pb.position_ms);
          } else {
            playbackAnchorRef.current.running = false;
          }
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
            shouldClearPreviews(job.status)
          ) {
            if (previewByBlockRef.current.size > 0) {
              previewByBlockRef.current.clear();
              rebuildCues();
            }
          }
        }),
        ipc.onMediaPreview((event) => {
          if (disposed || event.job_id !== selectedJobIdRef.current) return;
          let blockMap = previewByBlockRef.current.get(event.block);
          if (!blockMap) {
            blockMap = new Map<string, MediaCue>();
            previewByBlockRef.current.set(event.block, blockMap);
          }
          for (const cue of event.cues) {
            blockMap.set(cue.id, cue);
          }
          rebuildCues();
        }),
        ipc.onMediaSubtitles((event) => {
          if (disposed || event.job_id !== selectedJobIdRef.current) return;
          // Replace all previews for this block; empty array denotes silence.
          previewByBlockRef.current.delete(event.block);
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
          rebuildCues();
        }),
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
  }, [fetchMediaInfoMap, onNotice, rebuildCues, refreshSnapshot, stopCueClip]);

  // Reload subtitles whenever selected job changes.
  useEffect(() => {
    stopCueClip();
    if (!selectedJobId) {
      committedCuesRef.current.clear();
      committedByBlockRef.current.clear();
      previewByBlockRef.current.clear();
      setCues([]);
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

  const isPlaybackForSelectedMedia = Boolean(
    playback && selectedJob && playback.media_id === selectedJob.media_id &&
      playback.track === selectedJob.track,
  );

  // Smooth rAF interpolation for active playback clock between ~200ms backend ticks.
  useEffect(() => {
    if (!playback || playback.paused || playback.ended) return;
    let rafId = 0;
    const maxDuration = selectedMedia?.duration_ms ?? Number.MAX_SAFE_INTEGER;
    const tick = () => {
      const anchor = playbackAnchorRef.current;
      if (!anchor.running) return;
      const elapsed = performance.now() - anchor.timestampMs;
      const nextPos = Math.min(
        maxDuration,
        Math.max(0, Math.round(anchor.positionMs + elapsed * anchor.speed)),
      );
      setDisplayPositionMs(nextPos);
      rafId = window.requestAnimationFrame(tick);
    };
    rafId = window.requestAnimationFrame(tick);
    return () => window.cancelAnimationFrame(rafId);
  }, [playback, selectedMedia?.duration_ms]);

  const activeCueIndex = useMemo(() => {
    if (!isPlaybackForSelectedMedia) return -1;
    return findActiveCueIndex(cues, displayPositionMs);
  }, [cues, displayPositionMs, isPlaybackForSelectedMedia]);

  const selectJob = useCallback((jobId: string) => {
    setSelectedJobId(jobId);
  }, []);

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

        if (mode === "watch" && capabilities?.libmpv) {
          try {
            const pb = await ipc.mediaOpen(media.id, firstTrack.index);
            setPlayback(pb);
            playbackAnchorRef.current = {
              positionMs: pb.position_ms,
              timestampMs: performance.now(),
              speed: pb.speed || 1,
              running: !pb.paused && !pb.ended,
            };
            setDisplayPositionMs(pb.position_ms);
          } catch (err) {
            onNotice(
              null,
              `播放器打开失败，请改用全片后台模式：${parseAppError(err).message}`,
            );
            return;
          }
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
        onNotice(
          mode === "watch"
            ? "已导入媒体并启动边看边识别（初始暂停，点击播放即可开始）"
            : "已导入媒体并启动全片后台识别",
          null,
        );
      } catch (err) {
        onNotice(null, `导入本地媒体失败：${parseAppError(err).message}`);
      } finally {
        setImporting(false);
      }
    },
    [capabilities, importMode, importTranslate, onNotice],
  );

  const openPlayerForSelected = useCallback(
    async (trackOverride?: number) => {
      if (!selectedJob) return false;
      if (!isTauriRuntime()) {
        const mockPb: MediaPlayback = {
          media_id: selectedJob.media_id,
          track: trackOverride ?? selectedJob.track,
          position_ms: 1_500,
          paused: true,
          speed: 1,
          volume: 80,
          ended: false,
        };
        setPlayback(mockPb);
        setDisplayPositionMs(mockPb.position_ms);
        return true;
      }
      if (capabilities && !capabilities.libmpv) {
        onNotice(null, "缺少 libmpv-2.dll，无法打开独立播放窗口。");
        return false;
      }

      setOpeningPlayer(true);
      try {
        const pb = await ipc.mediaOpen(
          selectedJob.media_id,
          trackOverride ?? selectedJob.track,
        );
        setPlayback(pb);
        playbackAnchorRef.current = {
          positionMs: pb.position_ms,
          timestampMs: performance.now(),
          speed: pb.speed || 1,
          running: !pb.paused && !pb.ended,
        };
        setDisplayPositionMs(pb.position_ms);
        return true;
      } catch (err) {
        onNotice(null, `打开播放器失败：${parseAppError(err).message}`);
        return false;
      } finally {
        setOpeningPlayer(false);
      }
    },
    [capabilities, onNotice, selectedJob],
  );

  const sendPlaybackControl = useCallback(
    async (action: MediaControlAction) => {
      if (!isTauriRuntime()) {
        setPlayback((prev) => {
          if (action.type === "close") return null;
          if (!prev) return null;
          if (action.type === "play") return { ...prev, paused: false, ended: false };
          if (action.type === "pause") return { ...prev, paused: true };
          if (action.type === "seek") {
            setDisplayPositionMs(action.value);
            return { ...prev, position_ms: action.value, ended: false };
          }
          if (action.type === "speed") return { ...prev, speed: action.value };
          if (action.type === "volume") return { ...prev, volume: action.value };
          if (action.type === "track") return { ...prev, track: action.value };
          return prev;
        });
        return true;
      }
      try {
        const pb = await ipc.mediaControl(action);
        setPlayback(pb);
        if (pb) {
          playbackAnchorRef.current = {
            positionMs: pb.position_ms,
            timestampMs: performance.now(),
            speed: pb.speed || 1,
            running: !pb.paused && !pb.ended,
          };
          setDisplayPositionMs(pb.position_ms);
        } else {
          playbackAnchorRef.current.running = false;
        }
        return true;
      } catch (err) {
        onNotice(null, `播放控制失败：${parseAppError(err).message}`);
        return false;
      }
    },
    [onNotice],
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
            if (action === "pause") return { ...j, status: "paused" };
            if (action === "resume") return { ...j, status: "running" };
            if (action === "cancel") return { ...j, status: "cancelled" };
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
        // Changing track or translation creates a separate job. Stop the old
        // one first so disabling translation also stops sending new text.
        if (
          (opts.track !== undefined || opts.translate !== undefined) &&
          ["queued", "running", "waiting", "blocked"].includes(selectedJob.status)
        ) {
          const paused = await ipc.mediaJobControl(selectedJob.id, "pause");
          setJobs((prev) => prev.map((item) => item.id === paused.id ? paused : item));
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
      } catch (err) {
        onNotice(null, `启动识别任务失败：${parseAppError(err).message}`);
      } finally {
        setStartingJob(false);
      }
    },
    [onNotice, selectedJob],
  );

  const switchTrack = useCallback(
    async (trackIndex: number) => {
      if (!selectedJob || selectedJob.track === trackIndex) return;
      if (isPlaybackForSelectedMedia) {
        if (!(await sendPlaybackControl({ type: "track", value: trackIndex }))) return;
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
    [onNotice, playingClipCueId, selectedJob, selectedMedia?.duration_ms, stopCueClip],
  );

  const exportSubtitles = useCallback(
    async (format: "srt" | "json") => {
      if (!selectedJob) return;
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
        onNotice(`已导出 ${count} 条字幕到 ${savePath}`, null);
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
      if (!isTauriRuntime()) return [];

      const inflight = tokenInflightRef.current.get(trimmed);
      if (inflight) return inflight;

      const req = ipc
        .nlpAnalyzeJapanese(trimmed)
        .then((tokens) => {
          setTokensByText((prev) =>
            prev[trimmed] ? prev : { ...prev, [trimmed]: tokens },
          );
          return tokens;
        })
        .catch(() => [])
        .finally(() => {
          tokenInflightRef.current.delete(trimmed);
        });

      tokenInflightRef.current.set(trimmed, req);
      return req;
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
    cues,
    cuesLoading,
    playback,
    displayPositionMs,
    isPlaybackForSelectedMedia,
    activeCueIndex,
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
    refreshSnapshot,
    selectJob,
    importAndStart,
    openPlayerForSelected,
    sendPlaybackControl,
    switchTrack,
    controlJob,
    restartSelectedWithOptions,
    playCueClip,
    stopCueClip,
    exportSubtitles,
    ensureTokensForText,
  };
}
