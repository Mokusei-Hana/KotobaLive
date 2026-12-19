import {
  type MouseEvent as ReactMouseEvent,
  memo,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  AlertCircle,
  ArrowDownToLine,
  Captions,
  Download,
  FileJson,
  FileText,
  Languages,
  Loader2,
  Navigation,
  Pause,
  Play,
  Search,
  Settings,
  Sparkles,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import {
  Badge,
  Button,
  EmptyState,
  IconButton,
  Input,
  Popover,
  RubyText,
  type RubyToken,
  SegmentedTabs,
  Select,
} from "@/design-system";
import type {
  MediaInfo,
  MediaJob,
  MediaJobAction,
  MediaJobMode,
  SubtitleDisplayMode,
  SubtitleToken,
} from "@/lib/ipc";
import {
  type DisplayMediaCue,
  describeMediaError,
  extractFileName,
  formatMediaSpecs,
  formatMediaTime,
  formatTrackLabel,
  getJobProgressPercent,
  getJobStatusMeta,
} from "./mediaUtils";

export interface ActiveMediaTokenSelection {
  cueId: string;
  tokenIndex: number;
}

export interface MediaSubtitleTimelineProps {
  job: MediaJob | null;
  media: MediaInfo | null;
  cues: DisplayMediaCue[];
  cuesLoading: boolean;
  committedCount: number;
  previewCount: number;
  activeCueId: string | null;
  isPlaybackForSelectedMedia: boolean;
  isSelectedJobSubtitleSource: boolean;
  startingJob: boolean;
  exporting: boolean;
  playingClipCueId: string | null;
  tokensByText: Record<string, SubtitleToken[]>;
  showFurigana: boolean;
  selectedToken: ActiveMediaTokenSelection | null;
  onToggleFurigana: () => void;
  onSwitchTrack: (trackIndex: number) => void;
  onBindSubtitleJob: (jobId: string) => void;
  onControlJob: (jobId: string, action: MediaJobAction) => void;
  onRestartWithOptions: (opts: {
    track?: number;
    translate?: boolean;
    mode?: MediaJobMode;
  }) => void;
  onSeekToCue: (startMs: number) => void;
  onPlayCueClip: (cue: DisplayMediaCue) => void;
  onExport: (format: "srt" | "json") => void;
  onEnsureTokens: (text: string) => Promise<SubtitleToken[]>;
  onTokenClick: (payload: {
    cue: DisplayMediaCue;
    token: SubtitleToken;
    tokenIndex: number;
    anchorRect: DOMRect;
    anchorEl: HTMLElement;
  }) => void;
  onNavigateAsrSettings: () => void;
  onNavigateTranslationSettings: () => void;
  onImport: () => void;
}

const ROW_GAP_PX = 6;
const OVERSCAN_PX = 420;

function findOffsetIndex(offsets: Float64Array, targetY: number): number {
  const count = offsets.length - 1;
  if (count <= 0) return 0;
  let lo = 0;
  let hi = count - 1;
  let ans = 0;
  while (lo <= hi) {
    const mid = (lo + hi) >> 1;
    if (offsets[mid]! <= targetY) {
      ans = mid;
      lo = mid + 1;
    } else {
      hi = mid - 1;
    }
  }
  return ans;
}

interface SubtitleRowProps {
  cue: DisplayMediaCue;
  isActive: boolean;
  isPlayingClip: boolean;
  displayMode: SubtitleDisplayMode;
  jobTranslate: boolean;
  showFurigana: boolean;
  tokens: SubtitleToken[] | undefined;
  selectedTokenIndex: number | null;
  onSeekToCue: (startMs: number) => void;
  onPlayCueClip: (cue: DisplayMediaCue) => void;
  onEnsureTokens: (text: string) => Promise<SubtitleToken[]>;
  onTokenClick: MediaSubtitleTimelineProps["onTokenClick"];
  onMeasureHeight: (cueId: string, height: number) => void;
}

const SubtitleRow = memo(function SubtitleRow({
  cue,
  isActive,
  isPlayingClip,
  displayMode,
  jobTranslate,
  showFurigana,
  tokens,
  selectedTokenIndex,
  onSeekToCue,
  onPlayCueClip,
  onEnsureTokens,
  onTokenClick,
  onMeasureHeight,
}: SubtitleRowProps) {
  const rowRef = useRef<HTMLDivElement | null>(null);
  const trimmedText = cue.text.trim();

  useEffect(() => {
    const el = rowRef.current;
    if (!el) return;
    const report = () => {
      const h = el.getBoundingClientRect().height;
      if (h > 0) onMeasureHeight(cue.id, h);
    };
    report();
    const ro = new ResizeObserver(report);
    ro.observe(el);
    return () => ro.disconnect();
  }, [cue.id, onMeasureHeight]);

  const handleRowTokenClick = useCallback(
    (
      _token: RubyToken,
      event: ReactMouseEvent<HTMLSpanElement>,
      tokenIndex: number,
    ) => {
      event.stopPropagation();
      const fullToken = tokens?.[tokenIndex];
      if (!fullToken) return;
      const anchorEl = event.currentTarget;
      onTokenClick({
        cue,
        token: fullToken,
        tokenIndex,
        anchorRect: anchorEl.getBoundingClientRect(),
        anchorEl,
      });
    },
    [cue, onTokenClick, tokens],
  );

  return (
    <div
      ref={rowRef}
      onMouseEnter={() => {
        if (trimmedText && !tokens) {
          void onEnsureTokens(trimmedText);
        }
      }}
      className={`group flex items-start gap-2.5 rounded-[var(--radius-panel)] border px-3 py-2 transition-[background-color,border-color,box-shadow] duration-[130ms] ${
        isActive
          ? "border-[var(--accent-border)] bg-[var(--accent-soft)] shadow-[0_2px_10px_-6px_var(--accent-soft-strong)]"
          : cue.isPreview
            ? "border-dashed border-[var(--border-strong)] bg-[var(--bg-surface)]/75"
            : "border-[var(--border-subtle)] bg-[var(--bg-surface)] hover:border-[var(--accent-border)] hover:shadow-[0_4px_14px_-10px_rgba(15,23,42,0.16)]"
      }`}
    >
      {/* Clickable Timestamp -> Seek */}
      <button
        type="button"
        onClick={() => onSeekToCue(cue.start_ms)}
        title={`点击跳转到 ${formatMediaTime(cue.start_ms)}`}
        className={`kl-tabular kl-font-mono mt-0.5 shrink-0 cursor-pointer rounded-full border px-2 py-0.5 text-[11px] font-medium transition-[background-color,border-color,color] duration-[130ms] ${
          isActive
            ? "border-transparent bg-[var(--accent-solid)] font-semibold text-[var(--accent-on-solid)] shadow-[0_2px_6px_-2px_var(--accent-solid)]"
            : "border-[var(--accent-border)] bg-[var(--accent-soft)] text-[var(--accent-text)] hover:bg-[var(--accent-soft-strong)]"
        }`}
      >
        {formatMediaTime(cue.start_ms)}
      </button>

      {/* Subtitle Content */}
      <div className="min-w-0 flex-1">
        {displayMode !== "translated_only" && (
          <div className="text-[14.5px] leading-[1.8] text-[var(--text-primary)] break-words">
            {tokens && tokens.length > 0 ? (
              <RubyText
                tokens={tokens}
                showFurigana={showFurigana}
                selectedTokenIndex={selectedTokenIndex}
                onTokenClick={handleRowTokenClick}
              />
            ) : (
              <span className="kl-font-jp">{cue.text}</span>
            )}
            {cue.isPreview && (
              <Badge
                tone="neutral"
                className="ml-1.5 align-middle !px-1.5 !py-0 !text-[10px]"
              >
                预览
              </Badge>
            )}
          </div>
        )}

        {displayMode !== "original_only" && cue.translation && (
          <p
            className={`mt-1 text-[13px] leading-relaxed break-words ${
              displayMode === "translated_only"
                ? "text-[var(--text-primary)]"
                : "border-l-2 border-[var(--accent-border)] pl-2 text-[var(--text-secondary)]"
            }`}
          >
            {cue.translation}
          </p>
        )}

        {displayMode === "translated_only" && !cue.translation && (
          <p className="text-xs italic text-[var(--text-muted)]">
            {jobTranslate ? "译文生成中…" : "当前任务未开启翻译"}
          </p>
        )}
      </div>

      {/* Right Actions: Replay Audio Clip */}
      <div className="flex shrink-0 items-center gap-0.5 pt-0.5">
        <IconButton
          size="sm"
          active={isPlayingClip}
          aria-label={isPlayingClip ? "停止复听" : "复听原声片段"}
          title={
            isPlayingClip
              ? "停止原声复听"
              : "提取并复听本句原声（WAV）"
          }
          onClick={() => onPlayCueClip(cue)}
          className={
            isPlayingClip
              ? ""
              : "opacity-55 transition-opacity group-hover:opacity-100"
          }
        >
          {isPlayingClip ? (
            <VolumeX className="h-3.5 w-3.5" strokeWidth={1.7} />
          ) : (
            <Volume2 className="h-3.5 w-3.5" strokeWidth={1.6} />
          )}
        </IconButton>
      </div>
    </div>
  );
});

export function MediaSubtitleTimeline({
  job,
  media,
  cues,
  cuesLoading,
  committedCount,
  previewCount,
  activeCueId,
  isPlaybackForSelectedMedia,
  isSelectedJobSubtitleSource,
  startingJob,
  exporting,
  playingClipCueId,
  tokensByText,
  showFurigana,
  selectedToken,
  onToggleFurigana,
  onSwitchTrack,
  onBindSubtitleJob,
  onControlJob,
  onRestartWithOptions,
  onSeekToCue,
  onPlayCueClip,
  onExport,
  onEnsureTokens,
  onTokenClick,
  onNavigateAsrSettings,
  onNavigateTranslationSettings,
  onImport,
}: MediaSubtitleTimelineProps) {
  const [searchQuery, setSearchQuery] = useState("");
  const [displayMode, setDisplayMode] =
    useState<SubtitleDisplayMode>("bilingual");
  const [autoFollow, setAutoFollow] = useState(true);
  const [exportMenuOpen, setExportMenuOpen] = useState(false);

  // Virtualizer state
  const listRef = useRef<HTMLDivElement | null>(null);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(480);
  const rowHeightsRef = useRef<Map<string, number>>(new Map());
  const [heightVersion, setHeightVersion] = useState(0);
  const heightFlushRafRef = useRef<number | null>(null);
  const scrollRafRef = useRef<number | null>(null);
  const userScrollingRef = useRef(false);
  const scrollTimerRef = useRef<number | null>(null);

  // Reset search & cached heights when switching jobs.
  useEffect(() => {
    setSearchQuery("");
    rowHeightsRef.current.clear();
    setHeightVersion((v) => v + 1);
    if (listRef.current) {
      listRef.current.scrollTop = 0;
      setScrollTop(0);
    }
  }, [job?.id]);

  // Clear cached row heights when display mode or furigana changes
  useEffect(() => {
    rowHeightsRef.current.clear();
    setHeightVersion((v) => v + 1);
  }, [displayMode, showFurigana]);

  // Observe scroll container viewport height
  useEffect(() => {
    const el = listRef.current;
    if (!el) return;
    const update = () => {
      const h = el.clientHeight;
      if (h > 0) setViewportHeight(h);
    };
    update();
    const ro = new ResizeObserver(update);
    ro.observe(el);
    return () => ro.disconnect();
  }, [job?.id]);

  useEffect(() => {
    return () => {
      if (scrollTimerRef.current !== null) {
        window.clearTimeout(scrollTimerRef.current);
      }
      if (scrollRafRef.current !== null) {
        window.cancelAnimationFrame(scrollRafRef.current);
      }
      if (heightFlushRafRef.current !== null) {
        window.cancelAnimationFrame(heightFlushRafRef.current);
      }
    };
  }, []);

  const handleMeasureHeight = useCallback((cueId: string, height: number) => {
    const rounded = Math.ceil(height);
    const prev = rowHeightsRef.current.get(cueId);
    if (prev !== undefined && Math.abs(prev - rounded) <= 1) return;
    rowHeightsRef.current.set(cueId, rounded);
    if (heightFlushRafRef.current === null) {
      heightFlushRafRef.current = window.requestAnimationFrame(() => {
        heightFlushRafRef.current = null;
        setHeightVersion((v) => v + 1);
      });
    }
  }, []);

  const filteredCues = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return cues;
    return cues.filter(
      (cue) =>
        cue.text.toLowerCase().includes(q) ||
        (cue.translation?.toLowerCase().includes(q) ?? false),
    );
  }, [cues, searchQuery]);

  const estimatedRowHeight = displayMode === "bilingual" ? 76 : 52;

  // Prefix-sum offsets for O(log N) windowed slicing & instant jump-to-active
  const rowOffsets = useMemo(() => {
    void heightVersion;
    const n = filteredCues.length;
    const offsets = new Float64Array(n + 1);
    let y = 0;
    for (let i = 0; i < n; i += 1) {
      offsets[i] = y;
      const cue = filteredCues[i]!;
      const h = rowHeightsRef.current.get(cue.id) ?? estimatedRowHeight;
      y += h + (i < n - 1 ? ROW_GAP_PX : 0);
    }
    offsets[n] = y;
    return offsets;
  }, [estimatedRowHeight, filteredCues, heightVersion]);

  const totalHeight = rowOffsets[filteredCues.length] ?? 0;

  const { startIndex, endIndex, topSpacerHeight, bottomSpacerHeight } =
    useMemo(() => {
      const n = filteredCues.length;
      if (n === 0) {
        return {
          startIndex: 0,
          endIndex: 0,
          topSpacerHeight: 0,
          bottomSpacerHeight: 0,
        };
      }
      const start = findOffsetIndex(
        rowOffsets,
        Math.max(0, scrollTop - OVERSCAN_PX),
      );
      const end = Math.min(
        n,
        findOffsetIndex(rowOffsets, scrollTop + viewportHeight + OVERSCAN_PX) +
          1,
      );
      const top = rowOffsets[start] ?? 0;
      const renderedEnd = rowOffsets[end] ?? totalHeight;
      const bottom = Math.max(0, totalHeight - renderedEnd);
      return {
        startIndex: start,
        endIndex: end,
        topSpacerHeight: top,
        bottomSpacerHeight: bottom,
      };
    }, [filteredCues.length, rowOffsets, scrollTop, totalHeight, viewportHeight]);

  const visibleCues = useMemo(
    () => filteredCues.slice(startIndex, endIndex),
    [endIndex, filteredCues, startIndex],
  );

  // Lazily tokenize ONLY the currently visible slice when furigana is enabled.
  useEffect(() => {
    if (!job || !showFurigana || visibleCues.length === 0) return;
    for (const cue of visibleCues) {
      const text = cue.text.trim();
      if (text && !tokensByText[text]) {
        void onEnsureTokens(text);
      }
    }
  }, [job, onEnsureTokens, showFurigana, tokensByText, visibleCues]);

  const scrollToActiveCue = useCallback(
    (behavior: ScrollBehavior = "smooth") => {
      if (!activeCueId || !listRef.current) return;
      const idx = filteredCues.findIndex((c) => c.id === activeCueId);
      if (idx < 0) return;
      const rowTop = rowOffsets[idx] ?? 0;
      const rowHeight =
        (rowOffsets[idx + 1] ?? rowTop + estimatedRowHeight) - rowTop;
      const target = Math.max(
        0,
        rowTop - listRef.current.clientHeight / 2 + rowHeight / 2,
      );
      listRef.current.scrollTo({ top: target, behavior });
    },
    [activeCueId, estimatedRowHeight, filteredCues, rowOffsets],
  );

  // Smooth auto-follow active cue during playback (works even when off-screen).
  useEffect(() => {
    if (!autoFollow || !activeCueId || searchQuery.trim()) return;
    if (userScrollingRef.current) return;
    scrollToActiveCue("smooth");
  }, [activeCueId, autoFollow, scrollToActiveCue, searchQuery]);

  const handleUserInteractionScroll = useCallback(() => {
    if (!autoFollow) return;
    userScrollingRef.current = true;
    if (scrollTimerRef.current !== null) {
      window.clearTimeout(scrollTimerRef.current);
    }
    scrollTimerRef.current = window.setTimeout(() => {
      userScrollingRef.current = false;
    }, 3500);
  }, [autoFollow]);

  const handleContainerScroll = useCallback(() => {
    if (scrollRafRef.current !== null) return;
    scrollRafRef.current = window.requestAnimationFrame(() => {
      scrollRafRef.current = null;
      if (listRef.current) {
        setScrollTop(listRef.current.scrollTop);
      }
    });
  }, []);

  const handleJumpToActive = useCallback(() => {
    userScrollingRef.current = false;
    setAutoFollow(true);
    scrollToActiveCue("smooth");
  }, [scrollToActiveCue]);

  if (!job) {
    return (
      <div className="flex flex-1 items-center justify-center p-6">
        <EmptyState
          icon={<Sparkles className="h-4 w-4" strokeWidth={1.5} />}
          title="选择或导入本地音视频"
          description="导入本地视频或音频后，默认内嵌在主窗口同步播放与渲染画面字幕，也可随时分离为独立窗口或全屏，并在右侧检索、点词查词与导出。"
          action={
            <Button size="sm" variant="primary" onClick={onImport}>
              打开本地媒体
            </Button>
          }
        />
      </div>
    );
  }

  const fileName = media
    ? extractFileName(media.path)
    : `媒体任务 ${job.id.slice(0, 8)}`;
  const statusMeta = getJobStatusMeta(job.status);
  const progressPct = getJobProgressPercent(job);
  const errorAdvice = job.error ? describeMediaError(job.error) : null;
  const trackOptions =
    media?.tracks.map((t) => ({
      value: String(t.index),
      label: formatTrackLabel(t),
    })) ?? [];

  const canExport = committedCount > 0 && !exporting;

  return (
    <section className="flex min-w-0 flex-1 flex-col overflow-hidden bg-[var(--bg-window)]">
      <div className="max-h-[calc(100%-76px)] shrink-0 overflow-y-auto">
        <div className="flex shrink-0 flex-col gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-2.5">
          <div className="flex flex-wrap items-start justify-between gap-2">
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-1.5">
                <h2
                  className="max-w-full truncate text-[14px] font-semibold tracking-[-0.01em] text-[var(--text-primary)]"
                  title={media?.path ?? fileName}
                >
                  {fileName}
                </h2>
                <Badge tone={statusMeta.tone} className="!px-1.5 !py-0 !text-[10.5px]">
                  {statusMeta.label}
                </Badge>
                {isSelectedJobSubtitleSource && (
                  <Badge tone="live" className="!px-1.5 !py-0 !text-[10.5px]">
                    画面字幕源
                  </Badge>
                )}
              </div>
              <div className="mt-1 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[11px] text-[var(--text-secondary)]">
                <span className="kl-tabular font-medium text-[var(--text-primary)]">
                  已提交 {committedCount} 条
                  {previewCount > 0 ? ` · 预览 ${previewCount} 条` : ""}
                </span>
                <span>·</span>
                <span className="kl-tabular text-[var(--text-muted)]">
                  {job.completed}/{job.total} 块 ({progressPct}%)
                </span>
                {media && (
                  <>
                    <span>·</span>
                    <span>{formatMediaSpecs(media)}</span>
                  </>
                )}
                <span>·</span>
                <span>语言：{job.language || "auto"}</span>
              </div>
            </div>

            {/* Primary Job & Export Actions (flex-wrap so right edge never clips) */}
            <div className="flex max-w-full flex-wrap items-center gap-1.5">
              {trackOptions.length > 1 && (
                <div className="min-w-[120px] max-w-[172px]">
                  <Select
                    aria-label="切换音轨"
                    value={String(job.track)}
                    options={trackOptions}
                    disabled={startingJob}
                    onChange={(e) => onSwitchTrack(Number(e.target.value))}
                    className="!h-7 !text-[11.5px]"
                  />
                </div>
              )}

              {isPlaybackForSelectedMedia && !isSelectedJobSubtitleSource && (
                <Button
                  size="sm"
                  variant="secondary"
                  leftIcon={<Captions className="h-3.5 w-3.5" strokeWidth={1.6} />}
                  onClick={() => onBindSubtitleJob(job.id)}
                  title="将此任务绑定为当前视频的画面字幕来源"
                  className="!h-7 !px-2 !text-[11.5px]"
                >
                  用于画面
                </Button>
              )}

              {statusMeta.canPause && (
                <Button
                  size="sm"
                  variant="secondary"
                  leftIcon={<Pause className="h-3.5 w-3.5" strokeWidth={1.6} />}
                  onClick={() => onControlJob(job.id, "pause")}
                  className="!h-7 !px-2 !text-[11.5px]"
                >
                  暂停
                </Button>
              )}

              {statusMeta.canResume && (
                <Button
                  size="sm"
                  variant="primary"
                  leftIcon={<Play className="h-3.5 w-3.5" strokeWidth={1.6} />}
                  onClick={() => onControlJob(job.id, "resume")}
                  className="!h-7 !px-2 !text-[11.5px]"
                >
                  继续
                </Button>
              )}

              {job.status !== "completed" && job.status !== "cancelled" && (
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={startingJob}
                  onClick={() =>
                    onControlJob(job.id, job.mode === "watch" ? "full" : "watch")
                  }
                  title={
                    job.mode === "watch"
                      ? "切换为全片后台补齐，关闭播放器后也会继续识别"
                      : "切换为边看边识别，优先识别播放位置附近"
                  }
                  className="!h-7 !px-2 !text-[11.5px]"
                >
                  {job.mode === "watch" ? "全片补齐" : "切回边看"}
                </Button>
              )}

              {statusMeta.isActive && (
                <Button
                  size="sm"
                  variant="ghost"
                  onClick={() => onControlJob(job.id, "cancel")}
                  title="取消调度并保留已提交字幕"
                  className="!h-7 !px-2 !text-[11.5px]"
                >
                  取消
                </Button>
              )}

              <Button
                size="sm"
                variant="secondary"
                active={job.translate}
                loading={startingJob}
                leftIcon={<Languages className="h-3.5 w-3.5" strokeWidth={1.6} />}
                onClick={() =>
                  onRestartWithOptions({ translate: !job.translate })
                }
                title={
                  job.translate
                    ? "当前任务已启用翻译；点击可切换为仅本地原文任务"
                    : "当前任务仅识别原文；点击将启用当前场景翻译（原文将发往翻译服务商）"
                }
                className="!h-7 !px-2 !text-[11.5px]"
              >
                {job.translate ? "已开翻译" : "开启翻译"}
              </Button>

              <Popover
                open={exportMenuOpen}
                onClose={() => setExportMenuOpen(false)}
                align="right"
                className="!min-w-[184px] !p-1.5"
                trigger={
                  <Button
                    size="sm"
                    variant="secondary"
                    loading={exporting}
                    disabled={!canExport}
                    leftIcon={
                      <Download className="h-3.5 w-3.5" strokeWidth={1.6} />
                    }
                    title={
                      committedCount > 0
                        ? `导出 ${committedCount} 条已提交字幕`
                        : "暂无已提交字幕可导出（预览中条目不可导出）"
                    }
                    onClick={() => setExportMenuOpen((v) => !v)}
                    className="!h-7 !px-2 !text-[11.5px]"
                  >
                    {committedCount > 0 ? `导出 ${committedCount} 条` : "导出"}
                  </Button>
                }
              >
                <div className="flex flex-col gap-0.5">
                  <p className="px-2 py-1 text-[10.5px] text-[var(--text-muted)]">
                    仅导出已提交字幕（共 {committedCount} 条）
                  </p>
                  <button
                    type="button"
                    onClick={() => {
                      setExportMenuOpen(false);
                      onExport("srt");
                    }}
                    className="flex cursor-pointer items-center gap-2 rounded-[var(--radius-control)] px-2.5 py-1.5 text-left text-xs text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]"
                  >
                    <FileText
                      className="h-3.5 w-3.5 text-[var(--text-secondary)]"
                      strokeWidth={1.6}
                    />
                    <span>导出 SRT 字幕</span>
                  </button>
                  <button
                    type="button"
                    onClick={() => {
                      setExportMenuOpen(false);
                      onExport("json");
                    }}
                    className="flex cursor-pointer items-center gap-2 rounded-[var(--radius-control)] px-2.5 py-1.5 text-left text-xs text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]"
                  >
                    <FileJson
                      className="h-3.5 w-3.5 text-[var(--text-secondary)]"
                      strokeWidth={1.6}
                    />
                    <span>导出 JSON 数据</span>
                  </button>
                </div>
              </Popover>
            </div>
          </div>

          {/* Reading & Filter Toolbar (wraps cleanly on narrow windows) */}
          <div className="flex flex-wrap items-center justify-between gap-2">
            <div className="min-w-[160px] flex-1">
              <Input
                value={searchQuery}
                onChange={(e) => setSearchQuery(e.target.value)}
                placeholder="搜索当前字幕原文或译文…"
                leading={<Search className="h-3.5 w-3.5" strokeWidth={1.6} />}
                trailing={
                  searchQuery ? (
                    <button
                      type="button"
                      aria-label="清空搜索"
                      onClick={() => setSearchQuery("")}
                      className="cursor-pointer text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                    >
                      <X className="h-3.5 w-3.5" strokeWidth={1.6} />
                    </button>
                  ) : null
                }
                className="!h-7 !text-xs"
              />
            </div>

            <div className="flex flex-wrap items-center gap-1.5">
              <SegmentedTabs<SubtitleDisplayMode>
                aria-label="列表字幕显示模式"
                variant="control"
                value={displayMode}
                onChange={setDisplayMode}
                items={[
                  { value: "bilingual", label: "双语" },
                  { value: "original_only", label: "原文" },
                  { value: "translated_only", label: "译文" },
                ]}
              />

              <Button
                size="sm"
                variant="secondary"
                active={showFurigana}
                onClick={onToggleFurigana}
                title="切换日语假名注音显示"
                className="!h-7 !px-2 !text-[11.5px]"
              >
                注音
              </Button>

              <Button
                size="sm"
                variant="secondary"
                active={autoFollow}
                leftIcon={<Navigation className="h-3 w-3" strokeWidth={1.6} />}
                onClick={() => setAutoFollow((v) => !v)}
                title="播放时自动滚动到当前字幕句"
                className="!h-7 !px-2 !text-[11.5px]"
              >
                跟随
              </Button>
            </div>
          </div>
        </div>

        {/* Contextual Status / Error Strip */}
        {job.status === "blocked" && (
          <div className="flex shrink-0 items-center justify-between gap-2 border-b border-[color-mix(in_srgb,var(--status-warn)_28%,transparent)] bg-[color-mix(in_srgb,var(--status-warn)_10%,transparent)] px-3 py-1.5 text-xs text-[var(--status-warn-text)]">
            <span>
              实时语音识别正在占用本地模型，本地媒体任务已自动让路，实时停止后将自动继续。
            </span>
          </div>
        )}

        {job.status === "waiting" && (
          <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-3 py-1.5 text-xs text-[var(--text-secondary)]">
            <span>
              {isPlaybackForSelectedMedia
                ? "当前播放位置附近的预读已完成，继续播放或跳转将自动触发后续识别。"
                : "边看边识别模式正在等待打开播放器；也可切换为全片模式在后台补齐。"}
            </span>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => onControlJob(job.id, "full")}
              className="!h-6 !px-2 !text-[11px]"
            >
              切全片补齐
            </Button>
          </div>
        )}

        {job.status === "failed" && job.error && errorAdvice && (
          <div
            role="alert"
            className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-[color-mix(in_srgb,var(--status-danger)_28%,transparent)] bg-[color-mix(in_srgb,var(--status-danger)_10%,transparent)] px-3 py-2 text-xs"
          >
            <div className="flex min-w-0 items-start gap-2">
              <AlertCircle
                className="mt-0.5 h-4 w-4 shrink-0 text-[var(--status-danger)]"
                strokeWidth={1.7}
              />
              <div className="min-w-0">
                <p className="font-medium text-[var(--status-danger-text)]">
                  {errorAdvice.title}（
                  <span className="kl-font-mono">{job.error.code}</span>）
                </p>
                <p className="mt-0.5 text-[var(--text-primary)]">
                  {job.error.message}
                </p>
                <p className="mt-0.5 text-[var(--text-secondary)]">
                  {errorAdvice.suggestion}
                </p>
              </div>
            </div>
            <div className="flex shrink-0 flex-wrap items-center gap-1.5">
              {errorAdvice.action === "settings_asr" && (
                <Button
                  size="sm"
                  variant="secondary"
                  leftIcon={<Settings className="h-3.5 w-3.5" strokeWidth={1.6} />}
                  onClick={onNavigateAsrSettings}
                >
                  语音识别设置
                </Button>
              )}
              {errorAdvice.action === "settings_translation" && (
                <>
                  <Button
                    size="sm"
                    variant="secondary"
                    leftIcon={<Settings className="h-3.5 w-3.5" strokeWidth={1.6} />}
                    onClick={onNavigateTranslationSettings}
                  >
                    翻译设置
                  </Button>
                  {job.translate && (
                    <Button
                      size="sm"
                      variant="secondary"
                      onClick={() => onRestartWithOptions({ translate: false })}
                    >
                      仅识别原文
                    </Button>
                  )}
                </>
              )}
              <Button
                size="sm"
                variant="primary"
                onClick={() => onControlJob(job.id, "resume")}
              >
                继续重试
              </Button>
            </div>
          </div>
        )}
      </div>

      {/* Windowed Subtitle Timeline List */}
      <div className="relative min-h-0 flex-1">
        <div
          ref={listRef}
          onScroll={handleContainerScroll}
          onWheel={handleUserInteractionScroll}
          onTouchMove={handleUserInteractionScroll}
          onPointerDown={(event) => {
            if (event.target === event.currentTarget) {
              handleUserInteractionScroll();
            }
          }}
          className="h-full overflow-y-auto px-3 py-2.5"
        >
          {cuesLoading ? (
            <div className="flex h-44 items-center justify-center gap-2 text-xs text-[var(--text-muted)]">
              <Loader2 className="h-4 w-4 animate-spin" strokeWidth={1.7} />
              <span>正在加载字幕快照…</span>
            </div>
          ) : filteredCues.length === 0 ? (
            <div className="mx-auto max-w-md pt-8">
              <EmptyState
                icon={<FileText className="h-4 w-4" strokeWidth={1.5} />}
                title={
                  searchQuery.trim()
                    ? "没有匹配的字幕"
                    : job.status === "running" || job.status === "queued"
                      ? "正在识别首批字幕…"
                      : "暂无字幕内容"
                }
                description={
                  searchQuery.trim()
                    ? "尝试更换关键词或清空搜索条件。"
                    : "已识别的字幕会按块实时落盘并显示在这里，点击时间戳可定位播放，点击单词可查词收藏。"
                }
              />
            </div>
          ) : (
            <div className="mx-auto max-w-4xl pb-6">
              {topSpacerHeight > 0 && (
                <div style={{ height: topSpacerHeight }} aria-hidden />
              )}
              <div className="flex flex-col gap-1.5">
                {visibleCues.map((cue) => {
                  const trimmedText = cue.text.trim();
                  return (
                    <SubtitleRow
                      key={cue.id}
                      cue={cue}
                      isActive={cue.id === activeCueId}
                      isPlayingClip={playingClipCueId === cue.id}
                      displayMode={displayMode}
                      jobTranslate={job.translate}
                      showFurigana={showFurigana}
                      tokens={tokensByText[trimmedText]}
                      selectedTokenIndex={
                        selectedToken?.cueId === cue.id
                          ? selectedToken.tokenIndex
                          : null
                      }
                      onSeekToCue={onSeekToCue}
                      onPlayCueClip={onPlayCueClip}
                      onEnsureTokens={onEnsureTokens}
                      onTokenClick={onTokenClick}
                      onMeasureHeight={handleMeasureHeight}
                    />
                  );
                })}
              </div>
              {bottomSpacerHeight > 0 && (
                <div style={{ height: bottomSpacerHeight }} aria-hidden />
              )}
            </div>
          )}
        </div>

        {/* Floating Jump-to-Active-Cue Pill */}
        {activeCueId && !autoFollow && !searchQuery.trim() && (
          <div className="pointer-events-none absolute inset-x-0 bottom-3 flex justify-center">
            <Button
              size="sm"
              variant="secondary"
              leftIcon={
                <ArrowDownToLine className="h-3.5 w-3.5" strokeWidth={1.6} />
              }
              onClick={handleJumpToActive}
              className="pointer-events-auto shadow-[var(--shadow-dock)]"
            >
              回到当前播放句
            </Button>
          </div>
        )}
      </div>
    </section>
  );
}
