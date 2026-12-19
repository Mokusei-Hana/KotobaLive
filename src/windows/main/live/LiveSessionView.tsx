import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { Banner as AstryxBanner } from "@astryxdesign/core/Banner";
import {
  Check,
  ChevronDown,
  KeyRound,
  MonitorPlay,
  Radio,
  Settings,
  SlidersHorizontal,
  Trash2,
} from "lucide-react";
import {
  type AnchorRectLike,
  WordLookupPopover,
  type WordLookupSavePayload,
  type WordLookupSentenceContext,
} from "@/components";
import { Badge, Button, EmptyState, IconButton, Popover } from "@/design-system";
import type {
  AppConfig,
  ScenePreset,
  SubtitleDisplayMode,
  SubtitleEvent,
  SubtitleToken,
} from "@/lib/ipc";
import {
  needsTranslationApiKey,
  resolveEffectiveTranslationEndpoint,
} from "@/lib/translationEndpoint";
import {
  type WorkbenchRuntime,
  getProcessOptionKey,
  getScenePresetIcon,
  parseProcessOptionKey,
} from "../layout";
import { LiveControlDock } from "./LiveControlDock";
import { OverlayAnchorPopover } from "./OverlayAnchorPopover";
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
  runtime: WorkbenchRuntime;
  onToggleFurigana: () => void;
  onDisplayModeChange: (mode: SubtitleDisplayMode) => void;
  onNavigatePresets: () => void;
  onNavigateSettings: () => void;
  onNavigateTranslationSettings: () => void;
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
  runtime,
  onToggleFurigana,
  onDisplayModeChange,
  onNavigatePresets,
  onNavigateSettings,
  onNavigateTranslationSettings,
  onNavigateDictionarySettings,
  onSaveVocab,
  isSavedVocab,
}: LiveSessionViewProps) {
  const [activeLookup, setActiveLookup] = useState<ActiveLookupState | null>(
    null,
  );
  const selectedAnchorElRef = useRef<HTMLElement | null>(null);
  const [previewOpen, setPreviewOpen] = useState(false);
  const [sceneMenuOpen, setSceneMenuOpen] = useState(false);
  const [keyNoticeDismissed, setKeyNoticeDismissed] = useState(false);

  // Dismiss any open word lookup popover whenever live subtitles are cleared or session resets.
  useEffect(() => {
    selectedAnchorElRef.current = null;
    setActiveLookup(null);
  }, [runtime.clearEpoch]);

  const missingApiKey = useMemo(() => needsTranslationApiKey(config), [config]);
  const effectiveEndpoint = useMemo(
    () => resolveEffectiveTranslationEndpoint(config),
    [config],
  );

  // Re-show gentle API key guidance if user explicitly turns translation back on or switches endpoint.
  useEffect(() => {
    if (!missingApiKey) {
      setKeyNoticeDismissed(false);
    }
  }, [missingApiKey, effectiveEndpoint.baseUrl]);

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

  const hasPreviewTarget =
    isProcessPreviewEligible && previewTarget.pid !== null;

  const effectiveDisplayMode: SubtitleDisplayMode = config.overlay.display_mode;

  const activePreset = useMemo(
    () =>
      config.scene_presets.find(
        (p) => p.id === config.active_scene_preset_id,
      ) ?? config.scene_presets[0],
    [config.active_scene_preset_id, config.scene_presets],
  );

  const handleApplyScene = useCallback(
    (preset: ScenePreset) => {
      setSceneMenuOpen(false);
      void runtime.applyScenePreset(preset).catch(() => {});
    },
    [runtime],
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
      {/* Minimal Subtle Subtitle Micro-Bar: Scene Selector + Furigana | Conditional Preview + Clear */}
      <div className="mx-auto w-full max-w-4xl shrink-0 px-5 pt-3 text-xs">
        <div className="kl-microbar-surface flex items-center justify-between gap-2 rounded-[var(--radius-panel)] px-2.5 py-1.5">
        <div className="flex min-w-0 items-center gap-2">
          <Popover
            open={sceneMenuOpen}
            onClose={() => setSceneMenuOpen(false)}
            align="left"
            className="!min-w-[210px] !p-1.5"
            trigger={
              <button
                type="button"
                onClick={() => setSceneMenuOpen((v) => !v)}
                title="切换使用场景（自动匹配对应样式与术语）"
                className="inline-flex h-7 items-center gap-1.5 rounded-full border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 text-xs font-medium text-[var(--text-primary)] transition-[background-color,border-color] duration-[130ms] hover:border-[var(--border-strong)] cursor-pointer"
              >
                <ActivePresetIcon
                  className="h-3.5 w-3.5 shrink-0 text-amber-500 dark:text-amber-400"
                  strokeWidth={1.7}
                />
                <span className="max-w-[120px] truncate">
                  {activePreset?.name ?? "偶像直播"}
                </span>
                <ChevronDown
                  className="h-3 w-3 shrink-0 text-[var(--text-muted)]"
                  strokeWidth={1.6}
                />
              </button>
            }
          >
            <div className="flex flex-col gap-0.5">
              <p className="px-2 py-1 text-[11px] font-medium text-[var(--text-muted)]">
                使用场景
              </p>
              {config.scene_presets.map((preset) => {
                const Icon = getScenePresetIcon(preset.icon);
                const isActive = preset.id === activePreset?.id;
                return (
                  <button
                    key={preset.id}
                    type="button"
                    onClick={() => handleApplyScene(preset)}
                    className={`flex items-center justify-between gap-2 rounded-[var(--radius-control)] px-2.5 py-1.5 text-left text-xs transition-colors duration-[130ms] cursor-pointer ${
                      isActive
                        ? "bg-[var(--accent-soft)] font-medium text-[var(--accent-text)]"
                        : "text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]"
                    }`}
                  >
                    <span className="inline-flex min-w-0 items-center gap-2">
                      <Icon className="h-3.5 w-3.5 shrink-0" strokeWidth={1.5} />
                      <span className="truncate">{preset.name}</span>
                    </span>
                    {isActive && (
                      <Check
                        className="h-3.5 w-3.5 shrink-0"
                        strokeWidth={1.8}
                      />
                    )}
                  </button>
                );
              })}
              <div className="my-1 h-px bg-[var(--border-subtle)]" />
              <button
                type="button"
                onClick={() => {
                  setSceneMenuOpen(false);
                  onNavigatePresets();
                }}
                className="flex items-center gap-2 rounded-[var(--radius-control)] px-2.5 py-1.5 text-left text-xs text-[var(--text-secondary)] transition-colors duration-[130ms] hover:bg-[var(--bg-subtle)] hover:text-[var(--text-primary)] cursor-pointer"
              >
                <SlidersHorizontal className="h-3.5 w-3.5" strokeWidth={1.5} />
                <span>管理场景与术语库…</span>
              </button>
            </div>
          </Popover>

          <button
            type="button"
            aria-pressed={config.overlay.show_furigana}
            onClick={onToggleFurigana}
            title={
              config.overlay.show_furigana
                ? "当前已开启日语汉字读音标注（点击关闭，同步至悬浮窗）"
                : "点击在日语汉字上方显示平假名读音（同步至悬浮窗）"
            }
            className={`inline-flex h-7 items-center gap-1 rounded-full border px-2.5 text-xs font-medium transition-[background-color,border-color,color] duration-[130ms] cursor-pointer ${
              config.overlay.show_furigana
                ? "border-[var(--accent-border)] bg-[var(--accent-soft)] text-[var(--accent-text)]"
                : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
            }`}
          >
            <span>假名注音</span>
          </button>
        </div>

        <div className="flex shrink-0 items-center gap-1.5">
          <OverlayAnchorPopover
            audioTargetHwnd={previewTarget.hwnd}
            audioTargetPid={previewTarget.pid}
            audioTargetName={previewTarget.name}
          />

          {hasPreviewTarget && (
            <button
              type="button"
              aria-expanded={previewOpen}
              onClick={() => setPreviewOpen((v) => !v)}
              title={previewOpen ? "收起目标窗口画面预览" : "展开目标窗口画面预览"}
              className={`inline-flex h-7 items-center gap-1.5 rounded-full border px-2.5 text-xs transition-[background-color,border-color,color] duration-[130ms] cursor-pointer ${
                previewOpen
                  ? "border-[var(--accent-border)] bg-[var(--accent-soft)] font-medium text-[var(--accent-text)]"
                  : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
              }`}
            >
              <MonitorPlay className="h-3.5 w-3.5 shrink-0 text-sky-500 dark:text-sky-400" strokeWidth={1.7} />
              <span>{previewOpen ? "收起预览" : "窗口预览"}</span>
            </button>
          )}

          {runtime.subtitles.length > 0 && (
            <IconButton
              size="sm"
              aria-label="清空当前字幕列表"
              title="清空当前列表（不影响已保存的历史记录）"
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
            icon={<Radio className="h-5 w-5" strokeWidth={1.6} />}
            title={
              runtime.audioStatus.running
                ? "正在监听声音，等待说话…"
                : "实时字幕已就绪"
            }
            description={
              runtime.audioStatus.running
                ? "检测到人声后会自动显示双语字幕；点击任意日语词可查看词典与 AI 语境解析。"
                : "在下方选好声音来源与翻译模式，点击「开始字幕」即可启动实时识别。"
            }
            action={
              <div className="flex flex-col items-center gap-3">
                <div className="flex flex-wrap items-center justify-center gap-1.5">
                  <Badge tone="accent">
                    场景 · {activePreset?.name ?? "偶像直播"}
                  </Badge>
                  <Badge tone="neutral">
                    {config.asr.provider === "local_whisper"
                      ? "本地 Whisper"
                      : config.asr.provider === "deepgram"
                        ? "Deepgram 流式"
                        : "云端转录"}
                  </Badge>
                  <Badge tone={config.translation.enabled ? "live" : "neutral"}>
                    {config.translation.enabled ? "实时翻译已开启" : "仅显示原文"}
                  </Badge>
                </div>
                {!config.appearance.onboarding_completed && (
                  <Button
                    size="sm"
                    variant="secondary"
                    leftIcon={
                      <Settings className="h-3.5 w-3.5" strokeWidth={1.5} />
                    }
                    onClick={onNavigateSettings}
                  >
                    前往初始配置
                  </Button>
                )}
              </div>
            }
          />
        </div>
      )}

      {/* Gentle non-blocking guidance when bilingual translation is enabled without an API key */}
      {missingApiKey && !keyNoticeDismissed && (
        <div className="shrink-0 px-4 pt-1">
          <div className="mx-auto w-full max-w-4xl">
            <AstryxBanner
              status="warning"
              container="card"
              icon={<KeyRound className="h-4 w-4" strokeWidth={1.6} />}
              title={`已开启字幕翻译，填写「${effectiveEndpoint.name}」的 API 密钥后即可自动显示译文（本地模型无需密钥）`}
              isDismissable
              dismissLabel="关闭提示"
              onDismiss={() => setKeyNoticeDismissed(true)}
              endContent={
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={onNavigateTranslationSettings}
                >
                  去设置翻译
                </Button>
              }
            />
          </div>
        </div>
      )}

      {/* Single-Row Consumer Control Dock */}
      <LiveControlDock
        config={config}
        runtime={runtime}
        onDisplayModeChange={onDisplayModeChange}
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
