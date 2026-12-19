import {
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  ExternalLink,
  Maximize2,
  Minimize2,
  PanelLeftClose,
  PanelLeftOpen,
  PanelRightClose,
  PanelRightOpen,
  PictureInPicture2,
  Play,
  Video,
} from "lucide-react";
import {
  type AnchorRectLike,
  WordLookupPopover,
  type WordLookupSavePayload,
  type WordLookupSentenceContext,
} from "@/components";
import { Badge, Button } from "@/design-system";
import {
  type AppConfig,
  type MediaLayout,
  type SubtitleToken,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { isTauriRuntime } from "../layout";
import { MediaCapabilityBanner } from "./MediaCapabilityBanner";
import { MediaJobSidebar } from "./MediaJobSidebar";
import { MediaPlaybackDock } from "./MediaPlaybackDock";
import {
  type ActiveMediaTokenSelection,
  MediaSubtitleTimeline,
} from "./MediaSubtitleTimeline";
import {
  type DisplayMediaCue,
  extractFileName,
  measureViewportRect,
} from "./mediaUtils";
import { useLocalMediaController } from "./useLocalMediaController";

export interface LocalMediaViewProps {
  config: AppConfig;
  /** True when a top-level modal (e.g. Onboarding / FallbackDialog) covers the main window. */
  occluded?: boolean;
  onToggleFurigana: () => void;
  onNavigateAsrSettings: () => void;
  onNavigateTranslationSettings: () => void;
  onNavigateDictionarySettings: () => void;
  onVocabMutated?: () => Promise<void>;
  onNotice: (status: string | null, error?: string | null) => void;
}

interface ActiveMediaLookupState {
  cue: DisplayMediaCue;
  token: SubtitleToken;
  tokenIndex: number;
  anchorRect: AnchorRectLike;
}

function toAnchorRectLike(rect: DOMRect): AnchorRectLike {
  return {
    top: Math.round(rect.top * 10) / 10,
    bottom: Math.round(rect.bottom * 10) / 10,
    left: Math.round(rect.left * 10) / 10,
    right: Math.round(rect.right * 10) / 10,
    width: Math.round(rect.width * 10) / 10,
    height: Math.round(rect.height * 10) / 10,
  };
}

function isEditableElement(target: EventTarget | null): boolean {
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  return (
    tag === "INPUT" ||
    tag === "TEXTAREA" ||
    tag === "SELECT" ||
    target.isContentEditable
  );
}

export function LocalMediaView({
  config,
  occluded = false,
  onToggleFurigana,
  onNavigateAsrSettings,
  onNavigateTranslationSettings,
  onNavigateDictionarySettings,
  onVocabMutated,
  onNotice,
}: LocalMediaViewProps) {
  const rootRef = useRef<HTMLDivElement | null>(null);
  const videoStageRef = useRef<HTMLDivElement | null>(null);

  const [leftOpen, setLeftOpen] = useState(() => window.innerWidth >= 1020);
  const [rightOpen, setRightOpen] = useState(true);
  const [workspaceWidth, setWorkspaceWidth] = useState(window.innerWidth);
  const [leftWidth, setLeftWidth] = useState(252);
  const [rightWidth, setRightWidth] = useState(() =>
    window.innerWidth < 960 ? 320 : 376,
  );
  const [draggingSplit, setDraggingSplit] = useState<{
    side: "left" | "right";
    startX: number;
    width: number;
  } | null>(null);
  const [documentHidden, setDocumentHidden] = useState(
    () => document.visibilityState === "hidden",
  );
  const [lookup, setLookup] = useState<ActiveMediaLookupState | null>(null);

  const isViewportOccluded = occluded || Boolean(lookup) || documentHidden;
  const getViewportRect = useCallback(
    () => (isViewportOccluded ? null : measureViewportRect(videoStageRef.current)),
    [isViewportOccluded],
  );

  const controller = useLocalMediaController({
    onNotice,
    getViewportRect,
  });

  const { playback, reportViewport } = controller;
  const activeSessionId = playback?.session_id;
  const showVideoStage = Boolean(playback) || controller.openingPlayer || !rightOpen;

  // Reserve room for the stage and each visible splitter, even after a window resize.
  const splitWidth = 6;
  const minRight = 280;
  const minLeft = 224;
  const sidebarSpace =
    workspaceWidth - (showVideoStage ? 280 : 0) -
    (leftOpen ? splitWidth : 0) -
    (rightOpen && showVideoStage ? splitWidth : 0);
  const actualLeft = leftOpen
    ? Math.min(leftWidth, Math.max(minLeft, sidebarSpace - (rightOpen ? minRight : 0)))
    : 0;
  const actualRight = rightOpen && showVideoStage
    ? Math.min(rightWidth, Math.max(minRight, sidebarSpace - actualLeft))
    : 0;

  const syncViewport = useCallback(() => {
    if (activeSessionId === undefined) return;
    reportViewport(getViewportRect());
  }, [activeSessionId, getViewportRect, reportViewport]);

  // Re-measure whenever session, layout, panes, width, or occlusion changes
  useLayoutEffect(() => {
    syncViewport();
  }, [
    activeSessionId,
    controller.playback?.layout,
    controller.playback?.fullscreen,
    isViewportOccluded,
    leftOpen,
    rightOpen,
    actualLeft,
    actualRight,
    syncViewport,
  ]);

  // Observe video stage size, container size, window resize, scroll, visibility, and DPI changes
  useEffect(() => {
    const stageEl = videoStageRef.current;
    const rootEl = rootRef.current;

    const ro = new ResizeObserver(() => {
      if (rootEl) setWorkspaceWidth(rootEl.clientWidth);
      syncViewport();
    });
    if (stageEl) ro.observe(stageEl);
    if (rootEl) ro.observe(rootEl);

    const handleResizeOrScroll = () => syncViewport();
    const handleVisibility = () => {
      const hidden = document.visibilityState === "hidden";
      setDocumentHidden(hidden);
      if (hidden) reportViewport(null);
    };

    window.addEventListener("resize", handleResizeOrScroll);
    window.addEventListener("scroll", handleResizeOrScroll, true);
    document.addEventListener("visibilitychange", handleVisibility);

    // Watch cross-monitor DPI changes via matchMedia
    let dprMql: MediaQueryList | null = null;
    const bindDprListener = () => {
      dprMql?.removeEventListener("change", handleDprChange);
      dprMql = window.matchMedia(
        `(resolution: ${window.devicePixelRatio}dppx)`,
      );
      dprMql.addEventListener("change", handleDprChange);
    };
    const handleDprChange = () => {
      syncViewport();
      bindDprListener();
    };
    bindDprListener();

    return () => {
      ro.disconnect();
      window.removeEventListener("resize", handleResizeOrScroll);
      window.removeEventListener("scroll", handleResizeOrScroll, true);
      document.removeEventListener("visibilitychange", handleVisibility);
      dprMql?.removeEventListener("change", handleDprChange);
    };
  }, [activeSessionId, reportViewport, showVideoStage, syncViewport]);

  // Main-window keyboard shortcuts for embedded playback (Space, F, ArrowLeft/Right)
  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (!controller.playback || isViewportOccluded || event.defaultPrevented) return;
      if (event.isComposing || (event.repeat && !event.key.startsWith("Arrow"))) return;
      if (event.ctrlKey || event.metaKey || event.altKey) return;
      if (isEditableElement(event.target)) return;

      if (event.code === "Space") {
        event.preventDefault();
        const paused =
          controller.playback.paused || controller.playback.ended;
        void controller.sendPlaybackControl({
          type: paused ? "play" : "pause",
        });
      } else if (event.key === "f" || event.key === "F") {
        event.preventDefault();
        void controller.sendPlaybackControl({
          type: "fullscreen",
          value: !controller.playback.fullscreen,
        });
      } else if (event.key === "ArrowLeft") {
        event.preventDefault();
        const cur = controller.getPlaybackPositionMs();
        void controller.sendPlaybackControl({
          type: "seek",
          value: Math.max(0, cur - 5_000),
        });
      } else if (event.key === "ArrowRight") {
        event.preventDefault();
        const cur = controller.getPlaybackPositionMs();
        const max = controller.playback.duration_ms || cur + 5_000;
        void controller.sendPlaybackControl({
          type: "seek",
          value: Math.min(max, cur + 5_000),
        });
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [controller, isViewportOccluded]);

  const renderSplitter = (side: "left" | "right") => (
    <div
      role="separator"
      aria-orientation="vertical"
      aria-label={side === "left" ? "调整任务栏宽度" : "调整视频与字幕列表宽度"}
      className="w-1.5 shrink-0 cursor-col-resize touch-none bg-[var(--border-subtle)] transition-colors hover:bg-[var(--accent-solid)]"
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        event.preventDefault();
        event.currentTarget.setPointerCapture(event.pointerId);
        setDraggingSplit({
          side,
          startX: event.clientX,
          width: side === "left" ? actualLeft : actualRight,
        });
      }}
      onPointerMove={(event) => {
        if (draggingSplit?.side !== side) return;
        const delta = Math.round(event.clientX - draggingSplit.startX);
        if (side === "left") {
          const max = Math.min(420, sidebarSpace - (actualRight || (rightOpen ? minRight : 0)));
          setLeftWidth(Math.max(minLeft, Math.min(max, draggingSplit.width + delta)));
        } else {
          const max = Math.min(580, sidebarSpace - actualLeft);
          setRightWidth(Math.max(minRight, Math.min(max, draggingSplit.width - delta)));
        }
      }}
      onLostPointerCapture={() => setDraggingSplit(null)}
    />
  );

  const selectedToken: ActiveMediaTokenSelection | null = useMemo(
    () =>
      lookup
        ? { cueId: lookup.cue.id, tokenIndex: lookup.tokenIndex }
        : null,
    [lookup],
  );

  const sentenceContext: WordLookupSentenceContext | null = useMemo(() => {
    if (!lookup) return null;
    return {
      utteranceId: lookup.cue.id,
      textJa: lookup.cue.text,
      translation: lookup.cue.translation,
      timestampMs: lookup.cue.start_ms,
      hasAudioClip: false,
      tokenIndex: lookup.tokenIndex,
    };
  }, [lookup]);

  const playbackJob = useMemo(() => {
    const pb = controller.playback;
    if (!pb) return null;
    if (pb.subtitle_job_id) {
      const bySub = controller.jobs.find((j) => j.id === pb.subtitle_job_id);
      if (bySub) return bySub;
    }
    return (
      controller.jobs.find(
        (j) => j.media_id === pb.media_id && j.track === pb.track,
      ) ?? null
    );
  }, [controller.jobs, controller.playback]);

  // Per docs/LOCAL_MEDIA.md section 5: cue.id is NOT a history utterance_id; never pass it to source_utterance_id.
  const handleSaveMediaVocab = useCallback(
    async (payload: WordLookupSavePayload): Promise<boolean> => {
      const lemma = payload.token.lemma || payload.token.surface;
      if (!isTauriRuntime()) {
        onNotice(`已收藏生词「${lemma}」`, null);
        return true;
      }
      try {
        await ipc.vocabAdd({
          lemma,
          surface: payload.token.surface,
          reading: payload.token.reading,
          pos: payload.token.pos,
          meaning_summary: payload.primaryMeaning,
          ai_note: payload.aiExplanation ?? null,
          example_sentence_ja: payload.sentenceContext.textJa,
          example_translation: payload.sentenceContext.translation ?? null,
          source_utterance_id: null,
          duplicate_strategy: "update_existing",
        });
        onNotice(`已收藏生词「${lemma}」`, null);
        await onVocabMutated?.();
        return true;
      } catch (err) {
        onNotice(null, `收藏生词失败：${parseAppError(err).message}`);
        throw err;
      }
    },
    [onNotice, onVocabMutated],
  );

  const handleOpenPlayer = useCallback(
    async (layout: MediaLayout) => {
      // On narrow windows, auto-collapse left sidebar when opening embedded video so video + subtitles fit cleanly
      if (layout === "embedded" && window.innerWidth < 1020 && leftOpen) {
        setLeftOpen(false);
      }
      await controller.openPlayerForSelected({ layout });
    },
    [controller, leftOpen],
  );

  const handleSeekToCue = useCallback(
    async (startMs: number) => {
      if (!controller.selectedJob) return;
      if (!controller.isPlaybackForSelectedMedia) {
        if (controller.capabilities && !controller.capabilities.libmpv) {
          onNotice(null, "缺少 libmpv-2.dll，无法打开播放器定位。");
          return;
        }
        if (
          !(await controller.openPlayerForSelected({ layout: "embedded" }))
        ) {
          return;
        }
      }
      await controller.sendPlaybackControl({ type: "seek", value: startMs });
    },
    [controller, onNotice],
  );

  const handleTokenClick = useCallback(
    (payload: {
      cue: DisplayMediaCue;
      token: SubtitleToken;
      tokenIndex: number;
      anchorRect: DOMRect;
    }) => {
      setLookup({
        cue: payload.cue,
        token: payload.token,
        tokenIndex: payload.tokenIndex,
        anchorRect: toAnchorRectLike(payload.anchorRect),
      });
    },
    [],
  );

  const isEmbeddedActive = Boolean(
    playback && playback.layout === "embedded" && !playback.fullscreen,
  );
  const playbackFileName = controller.playbackMedia
    ? extractFileName(controller.playbackMedia.path)
    : playback
      ? `媒体 ${playback.media_id.slice(0, 8)}`
      : null;

  return (
    <div
      ref={rootRef}
      className={`flex min-h-0 flex-1 flex-col overflow-hidden bg-[var(--bg-window)] ${
        draggingSplit ? "select-none cursor-col-resize" : ""
      }`}
    >
      <MediaCapabilityBanner
        capabilities={controller.capabilities}
        loading={controller.capabilitiesLoading}
        isCloudAsrSelected={config.asr.provider !== "local_whisper"}
        onRefresh={() => void controller.refreshSnapshot()}
        onNavigateAsrSettings={onNavigateAsrSettings}
      />

      {/* Compact Stage & Pane Control Bar (always outside the native video rect) */}
      <div className="flex h-9 shrink-0 items-center justify-between gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5">
        <div className="flex min-w-0 items-center gap-1.5">
          <Button
            size="sm"
            variant="ghost"
            active={leftOpen}
            leftIcon={
              leftOpen ? (
                <PanelLeftClose className="h-3.5 w-3.5" strokeWidth={1.6} />
              ) : (
                <PanelLeftOpen className="h-3.5 w-3.5" strokeWidth={1.6} />
              )
            }
            onClick={() => setLeftOpen((v) => !v)}
            title={leftOpen ? "收起左侧任务栏" : "展开左侧任务栏"}
            className="!h-7 !px-2 !text-[11.5px]"
          >
            任务栏
          </Button>

          {playback && (
            <div className="hidden min-w-0 items-center gap-1.5 sm:flex">
              <span className="text-[var(--border-strong)]">|</span>
              <Badge
                tone={playback.paused ? "neutral" : "live"}
                className="!px-1.5 !py-0 !text-[10px]"
              >
                {playback.fullscreen
                  ? "全屏"
                  : playback.layout === "detached"
                    ? "独立窗"
                    : "内嵌"}
              </Badge>
              <span
                className="max-w-[260px] truncate text-xs font-medium text-[var(--text-primary)]"
                title={controller.playbackMedia?.path ?? playbackFileName ?? ""}
              >
                {playbackFileName}
              </span>
              <span className="kl-tabular shrink-0 text-[11px] text-[var(--text-muted)]">
                音轨 #{playback.track}
              </span>
            </div>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          {!playback && controller.selectedJob && (
            <>
              <Button
                size="sm"
                variant="primary"
                loading={controller.openingPlayer}
                disabled={Boolean(
                  controller.capabilities && !controller.capabilities.libmpv,
                )}
                leftIcon={<Play className="h-3 w-3" strokeWidth={1.8} />}
                onClick={() => void handleOpenPlayer("embedded")}
                title={
                  controller.capabilities && !controller.capabilities.libmpv
                    ? "缺少 libmpv-2.dll，无法播放；仍可浏览与导出已识别字幕"
                    : "在主窗口内嵌打开播放器"
                }
                className="!h-7 !px-2.5 !text-[11.5px]"
              >
                内嵌播放
              </Button>
              <Button
                size="sm"
                variant="secondary"
                loading={controller.openingPlayer}
                disabled={Boolean(
                  controller.capabilities && !controller.capabilities.libmpv,
                )}
                leftIcon={<ExternalLink className="h-3 w-3" strokeWidth={1.6} />}
                onClick={() => void handleOpenPlayer("detached")}
                title="以独立原生窗口打开播放器"
                className="!h-7 !px-2 !text-[11.5px]"
              >
                独立窗口
              </Button>
            </>
          )}
          <Button
            size="sm"
            variant="ghost"
            active={rightOpen}
            leftIcon={
              rightOpen ? (
                <PanelRightClose className="h-3.5 w-3.5" strokeWidth={1.6} />
              ) : (
                <PanelRightOpen className="h-3.5 w-3.5" strokeWidth={1.6} />
              )
            }
            onClick={() => setRightOpen((v) => !v)}
            title={rightOpen ? "收起右侧字幕列表（放大视频）" : "展开右侧字幕列表"}
            className="!h-7 !px-2 !text-[11.5px]"
          >
            字幕列表
          </Button>
        </div>
      </div>

      {/* Main 3-Pane Workspace: Left Job Sidebar | Center Video Stage + Dock | Right Subtitle Timeline */}
      <div className="flex min-h-0 flex-1 overflow-hidden">
        {leftOpen && (
          <MediaJobSidebar
            width={actualLeft}
            capabilities={controller.capabilities}
            jobs={controller.jobs}
            mediaMap={controller.mediaMap}
            selectedJobId={controller.selectedJobId}
            playback={controller.playback}
            importMode={controller.importMode}
            onImportModeChange={controller.setImportMode}
            importTranslate={controller.importTranslate}
            onImportTranslateChange={controller.setImportTranslate}
            importing={controller.importing}
            onImport={() => void controller.importAndStart()}
            onRefresh={() => void controller.refreshSnapshot()}
            onSelectJob={(id) => {
              setLookup(null);
              controller.selectJob(id);
            }}
            onControlJob={(jobId, action) =>
              void controller.controlJob(jobId, action)
            }
            onBindSubtitleJob={(jobId) =>
              void controller.bindSubtitleJob(jobId)
            }
          />
        )}

        {leftOpen && renderSplitter("left")}

        {/* Center + Right Area */}
        <div className="flex min-w-0 flex-1 flex-col overflow-hidden">
          <div className="flex min-h-0 flex-1 overflow-hidden">
            {/* Center Embedded Video Stage (borderless, zero-padding placeholder for Win32 libmpv host) */}
            {showVideoStage && (
              <div className="flex min-w-0 flex-1 flex-col overflow-hidden bg-[#0b0c0f]">
                <div
                  ref={videoStageRef}
                  data-testid="media-video-viewport"
                  className="relative m-0 min-h-0 flex-1 border-0 p-0"
                >
                  {/* Only show DOM content inside the stage when native Win32 child is NOT occupying it */}
                  {!isEmbeddedActive && (
                    <div className="flex h-full w-full flex-col items-center justify-center gap-3 p-6 text-center text-[var(--text-secondary)] bg-[var(--bg-window)]">
                      {playback?.fullscreen ? (
                        <>
                          <Maximize2
                            className="h-6 w-6 text-[var(--accent-text)]"
                            strokeWidth={1.5}
                          />
                          <div>
                            <p className="text-sm font-medium text-[var(--text-primary)]">
                              全屏播放中
                            </p>
                            <p className="mt-1 text-xs text-[var(--text-secondary)]">
                              按 Esc 或点击下方按钮退出全屏并返回此前布局。
                            </p>
                          </div>
                          <Button
                            size="sm"
                            variant="secondary"
                            leftIcon={
                              <Minimize2 className="h-3.5 w-3.5" strokeWidth={1.6} />
                            }
                            onClick={() =>
                              void controller.sendPlaybackControl({
                                type: "fullscreen",
                                value: false,
                              })
                            }
                          >
                            退出全屏
                          </Button>
                        </>
                      ) : playback?.layout === "detached" ? (
                        <>
                          <ExternalLink
                            className="h-6 w-6 text-[var(--accent-text)]"
                            strokeWidth={1.5}
                          />
                          <div>
                            <p className="text-sm font-medium text-[var(--text-primary)]">
                              独立窗口播放中
                            </p>
                            <p className="mt-1 text-xs text-[var(--text-secondary)]">
                              独立窗口支持空格播放/暂停、F 或双击全屏、Esc 退出全屏。
                            </p>
                          </div>
                          <div className="flex flex-wrap items-center justify-center gap-2">
                            <Button
                              size="sm"
                              variant="primary"
                              leftIcon={
                                <PictureInPicture2
                                  className="h-3.5 w-3.5"
                                  strokeWidth={1.6}
                                />
                              }
                              onClick={() =>
                                void controller.sendPlaybackControl({
                                  type: "layout",
                                  value: "embedded",
                                })
                              }
                            >
                              重新嵌入主窗口
                            </Button>
                            <Button
                              size="sm"
                              variant="secondary"
                              leftIcon={
                                <Maximize2 className="h-3.5 w-3.5" strokeWidth={1.6} />
                              }
                              onClick={() =>
                                void controller.sendPlaybackControl({
                                  type: "fullscreen",
                                  value: true,
                                })
                              }
                            >
                              全屏播放
                            </Button>
                          </div>
                        </>
                      ) : (
                        <>
                          <Video
                            className="h-6 w-6 text-[var(--text-muted)]"
                            strokeWidth={1.5}
                          />
                          <div>
                            <p className="text-sm font-medium text-[var(--text-primary)]">
                              {controller.selectedJob
                                ? "点击内嵌播放以显示画面"
                                : "尚未打开本地媒体"}
                            </p>
                            <p className="mt-1 text-xs text-[var(--text-secondary)]">
                              可随时收起或展开左右栏，获得更大观影与查词空间。
                            </p>
                          </div>
                          {controller.selectedJob ? (
                            <div className="flex items-center gap-2">
                              <Button
                                size="sm"
                                variant="primary"
                                loading={controller.openingPlayer}
                                onClick={() => void handleOpenPlayer("embedded")}
                              >
                                内嵌播放
                              </Button>
                              <Button
                                size="sm"
                                variant="secondary"
                                loading={controller.openingPlayer}
                                onClick={() => void handleOpenPlayer("detached")}
                              >
                                独立窗口
                              </Button>
                            </div>
                          ) : (
                            <Button
                              size="sm"
                              variant="primary"
                              onClick={() => void controller.importAndStart()}
                            >
                              打开本地媒体
                            </Button>
                          )}
                        </>
                      )}
                    </div>
                  )}

                  {/* Subtle hint if embedded session is temporarily hidden due to modal/lookup occlusion */}
                  {isEmbeddedActive && isViewportOccluded && (
                    <div className="flex h-full w-full items-center justify-center bg-[#0b0c0f] text-xs text-white/60">
                      弹层显示中，已临时隐藏原生视频画面
                    </div>
                  )}
                </div>
              </div>
            )}

            {showVideoStage && rightOpen && renderSplitter("right")}

            {/* Right Subtitle Timeline Pane */}
            {rightOpen && (
              <div
                style={showVideoStage ? { width: actualRight } : undefined}
                className={
                  showVideoStage
                    ? "flex min-h-0 shrink-0 flex-col overflow-hidden"
                    : "flex min-h-0 min-w-0 flex-1 flex-col overflow-hidden"
                }
              >
                <MediaSubtitleTimeline
                  job={controller.selectedJob}
                  media={controller.selectedMedia}
                  cues={controller.cues}
                  cuesLoading={controller.cuesLoading}
                  committedCount={controller.committedCount}
                  previewCount={controller.previewCount}
                  activeCueId={controller.activeCueId}
                  isPlaybackForSelectedMedia={
                    controller.isPlaybackForSelectedMedia
                  }
                  isSelectedJobSubtitleSource={
                    controller.isSelectedJobSubtitleSource
                  }
                  startingJob={controller.startingJob}
                  exporting={controller.exporting}
                  playingClipCueId={controller.playingClipCueId}
                  tokensByText={controller.tokensByText}
                  showFurigana={config.overlay.show_furigana}
                  selectedToken={selectedToken}
                  onToggleFurigana={onToggleFurigana}
                  onSwitchTrack={(track) => void controller.switchTrack(track)}
                  onBindSubtitleJob={(jobId) =>
                    void controller.bindSubtitleJob(jobId)
                  }
                  onControlJob={(jobId, action) =>
                    void controller.controlJob(jobId, action)
                  }
                  onRestartWithOptions={(opts) =>
                    void controller.restartSelectedWithOptions(opts)
                  }
                  onSeekToCue={(startMs) => void handleSeekToCue(startMs)}
                  onPlayCueClip={(cue) => void controller.playCueClip(cue)}
                  onExport={(fmt) => void controller.exportSubtitles(fmt)}
                  onEnsureTokens={controller.ensureTokensForText}
                  onTokenClick={handleTokenClick}
                  onNavigateAsrSettings={onNavigateAsrSettings}
                  onNavigateTranslationSettings={onNavigateTranslationSettings}
                  onImport={() => void controller.importAndStart()}
                />
              </div>
            )}
          </div>

          {/* Bottom Playback Dock (always outside the native video rect) */}
          <MediaPlaybackDock
            capabilities={controller.capabilities}
            selectedJob={controller.selectedJob}
            selectedMedia={controller.selectedMedia}
            playback={controller.playback}
            playbackMedia={controller.playbackMedia}
            playbackJob={playbackJob}
            isPlaybackForSelectedMedia={controller.isPlaybackForSelectedMedia}
            videoSubtitles={controller.playerPrefs.subtitles}
            subscribePosition={controller.subscribePosition}
            openingPlayer={controller.openingPlayer}
            onOpenPlayer={(layout) => void handleOpenPlayer(layout)}
            onSelectPlayingJob={controller.selectPlayingJob}
            onControl={(action) => void controller.sendPlaybackControl(action)}
            onUpdateVideoSubtitles={(next) =>
              void controller.updateVideoSubtitles(next)
            }
            onLayoutChange={syncViewport}
          />
        </div>
      </div>

      <WordLookupPopover
        open={Boolean(lookup)}
        anchorRect={lookup?.anchorRect ?? null}
        token={lookup?.token ?? null}
        sentenceContext={sentenceContext}
        mode="workbench"
        onClose={() => setLookup(null)}
        onSaveVocab={handleSaveMediaVocab}
        onOpenDictionarySettings={onNavigateDictionarySettings}
      />
    </div>
  );
}
