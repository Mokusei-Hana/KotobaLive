import {
  type MouseEvent as ReactMouseEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  AlertCircle,
  ArrowDownToLine,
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
  activeCueIndex: number;
  isPlaybackForSelectedMedia: boolean;
  startingJob: boolean;
  exporting: boolean;
  playingClipCueId: string | null;
  tokensByText: Record<string, SubtitleToken[]>;
  showFurigana: boolean;
  selectedToken: ActiveMediaTokenSelection | null;
  onToggleFurigana: () => void;
  onSwitchTrack: (trackIndex: number) => void;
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

export function MediaSubtitleTimeline({
  job,
  media,
  cues,
  cuesLoading,
  activeCueIndex,
  isPlaybackForSelectedMedia,
  startingJob,
  exporting,
  playingClipCueId,
  tokensByText,
  showFurigana,
  selectedToken,
  onToggleFurigana,
  onSwitchTrack,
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

  const listRef = useRef<HTMLDivElement | null>(null);
  const activeRowRef = useRef<HTMLDivElement | null>(null);
  const userScrollingRef = useRef(false);
  const scrollTimerRef = useRef<number | null>(null);

  // Reset search when switching jobs.
  useEffect(() => {
    setSearchQuery("");
  }, [job?.id]);

  // Lazily tokenize visible/recent cues when furigana is enabled or active cue moves.
  useEffect(() => {
    if (!job || cues.length === 0) return;
    if (!showFurigana && activeCueIndex < 0) return;

    const start = activeCueIndex >= 0 ? Math.max(0, activeCueIndex - 2) : 0;
    const end = Math.min(cues.length, start + 18);
    const slice = cues.slice(start, end);
    for (const cue of slice) {
      const text = cue.text.trim();
      if (text && !tokensByText[text]) {
        void onEnsureTokens(text);
      }
    }
  }, [activeCueIndex, cues, job, onEnsureTokens, showFurigana, tokensByText]);

  const filteredCues = useMemo(() => {
    const q = searchQuery.trim().toLowerCase();
    if (!q) return cues;
    return cues.filter(
      (cue) =>
        cue.text.toLowerCase().includes(q) ||
        (cue.translation?.toLowerCase().includes(q) ?? false),
    );
  }, [cues, searchQuery]);

  const activeCueId =
    activeCueIndex >= 0 && cues[activeCueIndex]
      ? cues[activeCueIndex]!.id
      : null;

  // Smooth auto-follow active cue during playback.
  useEffect(() => {
    if (!autoFollow || !activeCueId || searchQuery.trim()) return;
    if (userScrollingRef.current) return;
    activeRowRef.current?.scrollIntoView({
      block: "center",
      behavior: "smooth",
    });
  }, [activeCueId, autoFollow, searchQuery]);

  const handleScroll = useCallback(() => {
    if (!autoFollow) return;
    userScrollingRef.current = true;
    if (scrollTimerRef.current !== null) {
      window.clearTimeout(scrollTimerRef.current);
    }
    scrollTimerRef.current = window.setTimeout(() => {
      userScrollingRef.current = false;
    }, 3500);
  }, [autoFollow]);

  useEffect(() => {
    return () => {
      if (scrollTimerRef.current !== null) {
        window.clearTimeout(scrollTimerRef.current);
      }
    };
  }, []);

  const handleJumpToActive = useCallback(() => {
    userScrollingRef.current = false;
    setAutoFollow(true);
    activeRowRef.current?.scrollIntoView({
      block: "center",
      behavior: "smooth",
    });
  }, []);

  if (!job) {
    return (
      <div className="flex flex-1 items-center justify-center p-8">
        <EmptyState
          icon={<Sparkles className="h-4 w-4" strokeWidth={1.5} />}
          title="选择或导入本地音视频"
          description="导入本地视频或音频后，可通过 libmpv 独立窗口同步播放，或在后台全片生成可检索、可点词查词与可导出的双语字幕。"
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

  return (
    <section className="flex min-w-0 flex-1 flex-col overflow-hidden bg-[var(--bg-window)]">
      {/* Top Job Header Bar */}
      <div className="flex shrink-0 flex-col gap-2.5 border-b border-[var(--border-subtle)] bg-[var(--bg-surface)] px-4 py-3">
        <div className="flex flex-wrap items-start justify-between gap-3">
          <div className="min-w-0 flex-1">
            <div className="flex flex-wrap items-center gap-2">
              <h2
                className="truncate text-[15px] font-semibold tracking-[-0.01em] text-[var(--text-primary)]"
                title={media?.path ?? fileName}
              >
                {fileName}
              </h2>
              <Badge tone={statusMeta.tone}>{statusMeta.label}</Badge>
              <span className="kl-tabular text-xs text-[var(--text-muted)]">
                {job.completed}/{job.total} 块 ({progressPct}%)
              </span>
            </div>
            <div className="mt-1 flex flex-wrap items-center gap-2 text-xs text-[var(--text-secondary)]">
              {media && <span>{formatMediaSpecs(media)}</span>}
              <span>·</span>
              <span>语言：{job.language || "auto"}</span>
              <span>·</span>
              <span>{job.mode === "full" ? "全片后台模式" : "边看边识别模式"}</span>
            </div>
          </div>

          {/* Primary Job & Export Actions */}
          <div className="flex shrink-0 flex-wrap items-center gap-1.5">
            {trackOptions.length > 1 && (
              <div className="w-[180px]">
                <Select
                  aria-label="切换音轨"
                  value={String(job.track)}
                  options={trackOptions}
                  disabled={startingJob}
                  onChange={(e) => onSwitchTrack(Number(e.target.value))}
                  className="!h-7 !text-xs"
                />
              </div>
            )}

            {statusMeta.canPause && (
              <Button
                size="sm"
                variant="secondary"
                leftIcon={<Pause className="h-3.5 w-3.5" strokeWidth={1.6} />}
                onClick={() => onControlJob(job.id, "pause")}
              >
                暂停识别
              </Button>
            )}

            {statusMeta.canResume && (
              <Button
                size="sm"
                variant="primary"
                leftIcon={<Play className="h-3.5 w-3.5" strokeWidth={1.6} />}
                onClick={() => onControlJob(job.id, "resume")}
              >
                继续识别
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
            >
              {job.translate ? "已开翻译" : "开启翻译"}
            </Button>

            <Popover
              open={exportMenuOpen}
              onClose={() => setExportMenuOpen(false)}
              align="right"
              className="!min-w-[180px] !p-1.5"
              trigger={
                <Button
                  size="sm"
                  variant="secondary"
                  loading={exporting}
                  disabled={cues.length === 0}
                  leftIcon={
                    <Download className="h-3.5 w-3.5" strokeWidth={1.6} />
                  }
                  onClick={() => setExportMenuOpen((v) => !v)}
                >
                  导出
                </Button>
              }
            >
              <div className="flex flex-col gap-0.5">
                <button
                  type="button"
                  onClick={() => {
                    setExportMenuOpen(false);
                    onExport("srt");
                  }}
                  className="flex cursor-pointer items-center gap-2 rounded-[var(--radius-control)] px-2.5 py-1.5 text-left text-xs text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]"
                >
                  <FileText className="h-3.5 w-3.5 text-[var(--text-secondary)]" strokeWidth={1.6} />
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
                  <FileJson className="h-3.5 w-3.5 text-[var(--text-secondary)]" strokeWidth={1.6} />
                  <span>导出 JSON 数据</span>
                </button>
              </div>
            </Popover>
          </div>
        </div>

        {/* Reading & Filter Toolbar */}
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="min-w-[200px] max-w-xs flex-1">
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
              className="!text-xs"
            />
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            <SegmentedTabs<SubtitleDisplayMode>
              aria-label="字幕显示模式"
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
            >
              跟随
            </Button>
          </div>
        </div>
      </div>

      {/* Contextual Status / Error Strip */}
      {job.status === "blocked" && (
        <div className="flex shrink-0 items-center justify-between gap-2 border-b border-[color-mix(in_srgb,var(--status-warn)_28%,transparent)] bg-[color-mix(in_srgb,var(--status-warn)_10%,transparent)] px-4 py-2 text-xs text-[var(--status-warn-text)]">
          <span>
            实时语音识别正在占用本地模型，本地媒体任务已自动让路，实时停止后将自动继续。
          </span>
        </div>
      )}

      {job.status === "waiting" && (
        <div className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-4 py-2 text-xs text-[var(--text-secondary)]">
          <span>
            {isPlaybackForSelectedMedia
              ? "当前播放位置附近的预读已完成，继续播放或跳转将自动触发后续识别。"
              : "边看边识别模式正在等待打开播放器；也可切换为全片模式在后台补齐。"}
          </span>
          <Button
            size="sm"
            variant="secondary"
            onClick={() => onControlJob(job.id, "full")}
          >
            切全片补齐
          </Button>
        </div>
      )}

      {job.status === "failed" && job.error && errorAdvice && (
        <div
          role="alert"
          className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-[color-mix(in_srgb,var(--status-danger)_28%,transparent)] bg-[color-mix(in_srgb,var(--status-danger)_10%,transparent)] px-4 py-2.5 text-xs"
        >
          <div className="flex min-w-0 items-start gap-2">
            <AlertCircle
              className="mt-0.5 h-4 w-4 shrink-0 text-[var(--status-danger)]"
              strokeWidth={1.7}
            />
            <div className="min-w-0">
              <p className="font-medium text-[var(--status-danger-text)]">
                {errorAdvice.title}（<span className="kl-font-mono">{job.error.code}</span>）
              </p>
              <p className="mt-0.5 text-[var(--text-primary)]">
                {job.error.message}
              </p>
              <p className="mt-0.5 text-[var(--text-secondary)]">
                {errorAdvice.suggestion}
              </p>
            </div>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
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

      {/* Subtitle Timeline List */}
      <div className="relative min-h-0 flex-1">
        <div
          ref={listRef}
          onWheel={handleScroll}
          onTouchMove={handleScroll}
          onPointerDown={(event) => {
            if (event.target === event.currentTarget) handleScroll();
          }}
          className="h-full overflow-y-auto px-4 py-3"
        >
          {cuesLoading ? (
            <div className="flex h-48 items-center justify-center gap-2 text-xs text-[var(--text-muted)]">
              <Loader2 className="h-4 w-4 animate-spin" strokeWidth={1.7} />
              <span>正在加载字幕…</span>
            </div>
          ) : filteredCues.length === 0 ? (
            <div className="mx-auto max-w-md pt-10">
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
            <div className="mx-auto flex max-w-4xl flex-col gap-1.5 pb-6">
              {filteredCues.map((cue) => {
                const isActive = cue.id === activeCueId;
                const isPlayingClip = playingClipCueId === cue.id;
                const trimmedText = cue.text.trim();
                const tokens = tokensByText[trimmedText];

                const handleRowTokenClick = (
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
                };

                return (
                  <div
                    key={cue.id}
                    ref={isActive ? activeRowRef : undefined}
                    onMouseEnter={() => {
                      if (trimmedText && !tokens) {
                        void onEnsureTokens(trimmedText);
                      }
                    }}
                    className={`group flex items-start gap-3 rounded-[var(--radius-panel)] border px-3.5 py-2.5 transition-[background-color,border-color] duration-[130ms] ${
                      isActive
                        ? "border-[var(--accent-border)] bg-[var(--accent-soft)]"
                        : cue.isPreview
                          ? "border-dashed border-[var(--border-strong)] bg-[var(--bg-surface)]/75"
                          : "border-transparent bg-[var(--bg-surface)] hover:border-[var(--border-subtle)]"
                    }`}
                  >
                    {/* Clickable Timestamp -> Seek */}
                    <button
                      type="button"
                      onClick={() => onSeekToCue(cue.start_ms)}
                      title={`点击跳转到 ${formatMediaTime(cue.start_ms)}`}
                      className={`kl-tabular kl-font-mono mt-0.5 shrink-0 cursor-pointer rounded-[6px] px-2 py-0.5 text-[11.5px] transition-colors ${
                        isActive
                          ? "bg-[var(--accent-solid)] font-semibold text-[var(--accent-on-solid)]"
                          : "bg-[var(--bg-subtle)] text-[var(--text-secondary)] hover:bg-[var(--accent-soft)] hover:text-[var(--accent-text)]"
                      }`}
                    >
                      {formatMediaTime(cue.start_ms)}
                    </button>

                    {/* Subtitle Content */}
                    <div className="min-w-0 flex-1">
                      {displayMode !== "translated_only" && (
                        <div className="text-[15px] leading-[1.85] text-[var(--text-primary)]">
                          {tokens && tokens.length > 0 ? (
                            <RubyText
                              tokens={tokens}
                              showFurigana={showFurigana}
                              selectedTokenIndex={
                                selectedToken?.cueId === cue.id
                                  ? selectedToken.tokenIndex
                                  : null
                              }
                              onTokenClick={handleRowTokenClick}
                            />
                          ) : (
                            <span className="kl-font-jp">{cue.text}</span>
                          )}
                          {cue.isPreview && (
                            <Badge
                              tone="neutral"
                              className="ml-2 align-middle !px-1.5 !py-0 !text-[10px]"
                            >
                              识别中
                            </Badge>
                          )}
                        </div>
                      )}

                      {displayMode !== "original_only" && cue.translation && (
                        <p
                          className={`mt-1 text-[13.5px] leading-relaxed ${
                            displayMode === "translated_only"
                              ? "text-[var(--text-primary)]"
                              : "text-[var(--text-secondary)]"
                          }`}
                        >
                          {cue.translation}
                        </p>
                      )}

                      {displayMode === "translated_only" && !cue.translation && (
                        <p className="text-xs italic text-[var(--text-muted)]">
                          {job.translate ? "译文生成中…" : "当前任务未开启翻译"}
                        </p>
                      )}
                    </div>

                    {/* Right Actions: Replay Audio Clip */}
                    <div className="flex shrink-0 items-center gap-1 pt-0.5">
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
              })}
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
