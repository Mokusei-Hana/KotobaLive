import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  BookMarked,
  MonitorPlay,
  Play,
  Radio,
  Settings,
  Sparkles,
  Trash2,
} from "lucide-react";
import {
  type AnchorRectLike,
  WordLookupPopover,
  type WordLookupSavePayload,
  type WordLookupSentenceContext,
} from "@/components";
import { Badge, Button, EmptyState, IconButton } from "@/design-system";
import type {
  AppConfig,
  GlossaryProfile,
  SubtitleDisplayMode,
  SubtitleEvent,
  SubtitleToken,
} from "@/lib/ipc";
import {
  type WorkbenchRuntime,
  getProcessOptionKey,
  getScenePresetIcon,
  parseProcessOptionKey,
} from "../layout";
import {
  LiveControlDock,
  type WorkbenchDisplayModeOverride,
} from "./LiveControlDock";
import {
  type ActiveWorkbenchTokenSelection,
  VirtualizedSubtitleList,
} from "./VirtualizedSubtitleList";
import { TargetWindowPreview } from "./TargetWindowPreview";

interface ActiveLookupState {
  utterance: SubtitleEvent;
  token: SubtitleToken;
  tokenIndex: number;
  anchorRect: AnchorRectLike;
}

export interface LiveSessionViewProps {
  config: AppConfig;
  glossaryProfiles: GlossaryProfile[];
  runtime: WorkbenchRuntime;
  overlayVisible: boolean;
  overlayLocked: boolean;
  onToggleOverlayVisible: () => void;
  onToggleOverlayLocked: () => void;
  onToggleFurigana: () => void;
  onNavigatePresets: () => void;
  onNavigateSettings: () => void;
  onNavigateDictionarySettings?: () => void;
  /** Optional T12 vocabulary save handler forwarded to WordLookupPopover. */
  onSaveVocab?: (
    payload: WordLookupSavePayload,
  ) => void | boolean | Promise<void | boolean>;
  /** Optional T12 predicate or flag indicating whether the inspected token is saved. */
  isSavedVocab?:
    | boolean
    | ((
        token: SubtitleToken,
        sentenceContext: WordLookupSentenceContext,
      ) => boolean);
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

function anchorRectsEqual(a: AnchorRectLike, b: AnchorRectLike): boolean {
  return (
    Math.abs(a.top - b.top) < 0.5 &&
    Math.abs(a.bottom - b.bottom) < 0.5 &&
    Math.abs(a.left - b.left) < 0.5 &&
    Math.abs(a.right - b.right) < 0.5
  );
}

export function LiveSessionView({
  config,
  glossaryProfiles,
  runtime,
  overlayVisible,
  overlayLocked,
  onToggleOverlayVisible,
  onToggleOverlayLocked,
  onToggleFurigana,
  onNavigatePresets,
  onNavigateSettings,
  onNavigateDictionarySettings,
  onSaveVocab,
  isSavedVocab,
}: LiveSessionViewProps) {
  const [localDisplayMode, setLocalDisplayMode] =
    useState<WorkbenchDisplayModeOverride>("follow");
  const [activeLookup, setActiveLookup] = useState<ActiveLookupState | null>(
    null,
  );
  const selectedAnchorElRef = useRef<HTMLElement | null>(null);
  const [previewOpen, setPreviewOpen] = useState(false);

  const isProcessPreviewEligible =
    (runtime.audioStatus.running && runtime.audioStatus.active_mode
      ? runtime.audioStatus.active_mode.mode === "process_loopback"
      : runtime.sourceKind === "process_loopback") &&
    !runtime.audioStatus.degraded_from_process;

  // Stop any audio clip playback started from the Live view when navigating away.
  const stopAudioPlaybackRef = useRef(runtime.stopAudioPlayback);
  stopAudioPlaybackRef.current = runtime.stopAudioPlayback;
  useEffect(() => {
    return () => {
      stopAudioPlaybackRef.current();
    };
  }, []);

  // Auto-collapse preview cleanly when user switches away from ProcessLoopback mode.
  const prevEligibleRef = useRef(isProcessPreviewEligible);
  useEffect(() => {
    if (prevEligibleRef.current && !isProcessPreviewEligible && previewOpen) {
      setPreviewOpen(false);
    }
    prevEligibleRef.current = isProcessPreviewEligible;
  }, [isProcessPreviewEligible, previewOpen]);

  const previewTarget = useMemo(() => {
    if (!isProcessPreviewEligible) {
      return { pid: null, hwnd: null, name: null };
    }
    if (
      runtime.audioStatus.running &&
      runtime.audioStatus.active_mode?.mode === "process_loopback"
    ) {
      const activePid = runtime.audioStatus.active_mode.pid;
      const activeHwnd = runtime.audioStatus.active_mode.window_hwnd ?? null;
      const matched =
        runtime.processes.find(
          (p) =>
            p.pid === activePid &&
            (activeHwnd === null || (p.window_hwnd ?? null) === activeHwnd),
        ) ?? runtime.processes.find((p) => p.pid === activePid);
      return {
        pid: activePid,
        hwnd: activeHwnd ?? matched?.window_hwnd ?? null,
        name:
          runtime.audioStatus.target_label ??
          matched?.display_name ??
          matched?.process_name ??
          null,
      };
    }
    const parsedSelected = parseProcessOptionKey(runtime.selectedPid);
    if (parsedSelected) {
      const matched =
        runtime.processes.find(
          (p) => getProcessOptionKey(p) === runtime.selectedPid,
        ) ?? runtime.processes.find((p) => p.pid === parsedSelected.pid);
      return {
        pid: parsedSelected.pid,
        hwnd: parsedSelected.windowHwnd ?? matched?.window_hwnd ?? null,
        name: matched?.display_name ?? matched?.process_name ?? null,
      };
    }
    return { pid: null, hwnd: null, name: null };
  }, [
    isProcessPreviewEligible,
    runtime.audioStatus.active_mode,
    runtime.audioStatus.running,
    runtime.audioStatus.target_label,
    runtime.processes,
    runtime.selectedPid,
  ]);

  const effectiveDisplayMode: SubtitleDisplayMode =
    localDisplayMode === "follow"
      ? config.overlay.display_mode
      : localDisplayMode;

  const activePreset = useMemo(
    () =>
      config.scene_presets.find(
        (p) => p.id === config.active_scene_preset_id,
      ) ?? config.scene_presets[0],
    [config.active_scene_preset_id, config.scene_presets],
  );

  const activeGlossary = useMemo(
    () => glossaryProfiles.find((g) => g.is_active) ?? null,
    [glossaryProfiles],
  );

  const handleTokenClick = useCallback(
    ({
      utterance,
      token,
      tokenIndex,
      anchorRect,
      anchorEl,
    }: {
      utterance: SubtitleEvent;
      token: SubtitleToken;
      tokenIndex: number;
      anchorRect: DOMRect;
      anchorEl: HTMLElement;
    }) => {
      selectedAnchorElRef.current = anchorEl;
      setActiveLookup({
        utterance,
        token,
        tokenIndex,
        anchorRect: toAnchorRectLike(anchorRect),
      });
    },
    [],
  );

  const closeLookup = useCallback(() => {
    selectedAnchorElRef.current = null;
    setActiveLookup(null);
  }, []);

  // Keep popover anchored to its live token element across auto-scroll, translation wrapping,
  // preview toggle, resize, and virtualization unmount.
  const activeLookupUtteranceId = activeLookup?.utterance.utterance_id ?? null;
  useEffect(() => {
    if (!activeLookupUtteranceId) return;
    const anchorEl = selectedAnchorElRef.current;
    if (!anchorEl || !anchorEl.isConnected) {
      closeLookup();
      return;
    }

    const scrollContainer = anchorEl.closest(
      "[data-subtitle-scroll-container]",
    ) as HTMLElement | null;

    let rafId: number | null = null;
    const syncOrClose = () => {
      rafId = null;
      const el = selectedAnchorElRef.current;
      if (!el || !el.isConnected) {
        closeLookup();
        return;
      }
      const rowId = el
        .closest("[data-utterance-id]")
        ?.getAttribute("data-utterance-id");
      if (rowId && rowId !== activeLookupUtteranceId) {
        closeLookup();
        return;
      }

      const domRect = el.getBoundingClientRect();
      if (domRect.width <= 0 || domRect.height <= 0) {
        closeLookup();
        return;
      }
      if (scrollContainer && scrollContainer.isConnected) {
        const containerRect = scrollContainer.getBoundingClientRect();
        if (
          domRect.bottom <= containerRect.top + 2 ||
          domRect.top >= containerRect.bottom - 2
        ) {
          closeLookup();
          return;
        }
      }

      const nextRect = toAnchorRectLike(domRect);
      setActiveLookup((prev) => {
        if (!prev || anchorRectsEqual(prev.anchorRect, nextRect)) {
          return prev;
        }
        return { ...prev, anchorRect: nextRect };
      });
    };

    const scheduleSync = () => {
      if (rafId !== null) return;
      rafId = window.requestAnimationFrame(syncOrClose);
    };

    scheduleSync();
    scrollContainer?.addEventListener("scroll", scheduleSync, { passive: true });
    window.addEventListener("resize", scheduleSync);

    const observer =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(scheduleSync)
        : null;
    observer?.observe(anchorEl);
    if (scrollContainer) {
      observer?.observe(scrollContainer);
    }

    return () => {
      if (rafId !== null) {
        window.cancelAnimationFrame(rafId);
      }
      scrollContainer?.removeEventListener("scroll", scheduleSync);
      window.removeEventListener("resize", scheduleSync);
      observer?.disconnect();
    };
  }, [
    activeLookupUtteranceId,
    closeLookup,
    previewOpen,
    runtime.subtitles,
    effectiveDisplayMode,
    config.overlay.show_furigana,
  ]);

  const selectedToken: ActiveWorkbenchTokenSelection | null = activeLookup
    ? {
        utteranceId: activeLookup.utterance.utterance_id,
        tokenIndex: activeLookup.tokenIndex,
      }
    : null;

  const sentenceContext: WordLookupSentenceContext | null = useMemo(() => {
    if (!activeLookup) return null;
    // Always pull freshest utterance text/translation in case streaming translation completed.
    const latest =
      runtime.subtitles.find(
        (u) => u.utterance_id === activeLookup.utterance.utterance_id,
      ) ?? activeLookup.utterance;
    return {
      utteranceId: latest.utterance_id,
      textJa: latest.text_ja,
      translation: latest.translation,
      sessionId: latest.session_id,
      timestampMs: latest.timestamp_ms,
      hasAudioClip: latest.has_audio_clip,
      tokenIndex: activeLookup.tokenIndex,
    };
  }, [activeLookup, runtime.subtitles]);

  const resolvedIsSavedVocab = useMemo(() => {
    if (typeof isSavedVocab === "boolean") return isSavedVocab;
    if (
      typeof isSavedVocab === "function" &&
      activeLookup &&
      sentenceContext
    ) {
      return isSavedVocab(activeLookup.token, sentenceContext);
    }
    return undefined;
  }, [activeLookup, isSavedVocab, sentenceContext]);

  const shouldIgnoreOutsideClick = useCallback((target: EventTarget | null) => {
    if (!(target instanceof Element)) return false;
    return Boolean(
      target.closest("[data-workbench-subtitle-tokens] [role='button']"),
    );
  }, []);

  const ActivePresetIcon = getScenePresetIcon(activePreset?.icon ?? "sparkles");

  return (
    <section className="flex min-h-0 flex-1 flex-col overflow-hidden">
      {/* Subtle Session Context Strip */}
      <div className="mx-auto flex w-full max-w-4xl shrink-0 items-center justify-between gap-2 px-5 pt-3 text-xs">
        <div className="flex min-w-0 flex-wrap items-center gap-2">
          <Badge
            tone="accent"
            icon={<ActivePresetIcon className="h-3 w-3" strokeWidth={1.6} />}
          >
            {activePreset?.name ?? "偶像直播"}
          </Badge>

          {activeGlossary ? (
            <button
              type="button"
              onClick={onNavigatePresets}
              className="inline-flex items-center gap-1 rounded-full border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-0.5 text-[11.5px] text-[var(--text-secondary)] transition-colors duration-[130ms] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)] cursor-pointer"
              title="查看或编辑当前关联术语库"
            >
              <BookMarked className="h-3 w-3 text-[var(--accent-text)]" strokeWidth={1.5} />
              <span className="max-w-[160px] truncate">{activeGlossary.name}</span>
            </button>
          ) : (
            <button
              type="button"
              onClick={onNavigatePresets}
              className="text-[11.5px] text-[var(--text-muted)] transition-colors duration-[130ms] hover:text-[var(--text-primary)] cursor-pointer"
            >
              未绑定术语库
            </button>
          )}

          {runtime.audioStatus.running && runtime.audioStatus.target_label && (
            <span className="truncate text-[11.5px] text-[var(--text-muted)]">
              · {runtime.audioStatus.target_label}
            </span>
          )}
        </div>

        <div className="flex shrink-0 items-center gap-2">
          <button
            type="button"
            aria-expanded={previewOpen}
            onClick={() => setPreviewOpen((v) => !v)}
            title={
              isProcessPreviewEligible
                ? previewOpen
                  ? "收起目标窗口画面预览"
                  : "展开目标窗口画面预览（低开销）"
                : "目标窗口画面预览（仅单应用捕获模式可用）"
            }
            className={`inline-flex h-6 items-center gap-1.5 rounded-full border px-2.5 text-[11.5px] transition-[background-color,border-color,color] duration-[130ms] cursor-pointer ${
              previewOpen
                ? "border-[var(--accent-border)] bg-[var(--accent-soft)] font-medium text-[var(--accent-text)]"
                : isProcessPreviewEligible
                  ? "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                  : "border-[var(--border-subtle)] bg-transparent text-[var(--text-muted)] hover:text-[var(--text-secondary)]"
            }`}
          >
            <MonitorPlay className="h-3 w-3 shrink-0" strokeWidth={1.5} />
            <span>{previewOpen ? "收起预览" : "画面预览"}</span>
          </button>

          <span className="kl-tabular text-[11.5px] text-[var(--text-muted)]">
            {runtime.sessionUtteranceCount > 0
              ? `本次会话 ${runtime.sessionUtteranceCount} 句`
              : "点击任意日语词可查词"}
          </span>

          {runtime.subtitles.length > 0 && (
            <IconButton
              size="sm"
              aria-label="清空当前实时字幕列表"
              title="清空当前列表（不影响已入库历史）"
              onClick={() => {
                setActiveLookup(null);
                runtime.clearSubtitles();
              }}
            >
              <Trash2 className="h-3.5 w-3.5" strokeWidth={1.5} />
            </IconButton>
          )}
        </div>
      </div>

      {/* Collapsible Low-Overhead Target Window Preview (Default Collapsed) */}
      <TargetWindowPreview
        open={previewOpen}
        isProcessMode={isProcessPreviewEligible}
        targetPid={previewTarget.pid}
        targetHwnd={previewTarget.hwnd}
        targetName={previewTarget.name}
        onClose={() => setPreviewOpen(false)}
        onSwitchToProcessMode={() => runtime.setSourceKind("process_loopback")}
      />

      {/* Main Live Subtitle Stream or Restrained Idle Empty State */}
      {runtime.subtitles.length > 0 ? (
        <VirtualizedSubtitleList
          items={runtime.subtitles}
          displayMode={effectiveDisplayMode}
          showFurigana={config.overlay.show_furigana}
          selectedToken={selectedToken}
          playingUtteranceId={runtime.playingUtteranceId}
          onTokenClick={handleTokenClick}
          onTogglePlayClip={(id) => void runtime.togglePlayAudioClip(id)}
        />
      ) : (
        <div className="mx-auto flex min-h-0 w-full max-w-4xl flex-1 items-center justify-center px-5 py-6">
          <EmptyState
            className="w-full max-w-lg"
            icon={<Radio className="h-4 w-4" strokeWidth={1.5} />}
            title={
              runtime.audioStatus.running
                ? "正在监听音频，等待语音输入…"
                : "准备就绪，随时开始实时字幕"
            }
            description={
              runtime.audioStatus.running
                ? "检测到语音后将自动呈现带假名标注的日语原文与实时中文译文，点击任意词语即可离线查词或 AI 语境解析。"
                : "在下方选择音源（指定应用 / 整机系统音频 / 麦克风）与场景预设，点击「开始实时字幕」即可启动。"
            }
            action={
              <div className="flex flex-wrap items-center justify-center gap-2">
                {!runtime.audioStatus.running && (
                  <Button
                    size="sm"
                    variant="primary"
                    loading={runtime.captureBusy}
                    leftIcon={<Play className="h-3.5 w-3.5" strokeWidth={1.6} />}
                    onClick={() => void runtime.startCapture()}
                  >
                    立即开始
                  </Button>
                )}
                {!config.appearance.onboarding_completed && (
                  <Button
                    size="sm"
                    variant="secondary"
                    leftIcon={
                      <Settings className="h-3.5 w-3.5" strokeWidth={1.5} />
                    }
                    onClick={onNavigateSettings}
                  >
                    前往首次配置 / 设置
                  </Button>
                )}
                <Button
                  size="sm"
                  variant="ghost"
                  leftIcon={
                    <Sparkles className="h-3.5 w-3.5" strokeWidth={1.5} />
                  }
                  onClick={onNavigatePresets}
                >
                  配置预设与术语
                </Button>
              </div>
            }
          />
        </div>
      )}

      {/* Bottom Floating Control Dock */}
      <LiveControlDock
        config={config}
        runtime={runtime}
        overlayVisible={overlayVisible}
        overlayLocked={overlayLocked}
        onToggleOverlayVisible={onToggleOverlayVisible}
        onToggleOverlayLocked={onToggleOverlayLocked}
        onToggleFurigana={onToggleFurigana}
        localDisplayMode={localDisplayMode}
        onLocalDisplayModeChange={setLocalDisplayMode}
        onOpenPresetsTab={onNavigatePresets}
      />

      {/* Cross-Window Unified Word Lookup Popover (Workbench Mode) */}
      <WordLookupPopover
        open={activeLookup !== null}
        anchorRect={activeLookup?.anchorRect ?? null}
        token={activeLookup?.token ?? null}
        sentenceContext={sentenceContext}
        mode="workbench"
        onClose={closeLookup}
        onSaveVocab={onSaveVocab}
        isSavedVocab={resolvedIsSavedVocab}
        shouldIgnoreOutsideClick={shouldIgnoreOutsideClick}
        onOpenDictionarySettings={() => {
          closeLookup();
          (onNavigateDictionarySettings ?? onNavigateSettings)();
        }}
      />
    </section>
  );
}
