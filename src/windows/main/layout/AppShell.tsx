import {
  type ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Banner as AstryxBanner } from "@astryxdesign/core/Banner";
import { LogicalSize, getCurrentWindow } from "@tauri-apps/api/window";
import {
  AlertTriangle,
  AppWindow,
  ArrowDownToLine,
  AudioLines,
  BookOpen,
  Check,
  Eye,
  EyeOff,
  Film,
  History,
  Languages,
  Loader2,
  Lock,
  Maximize2,
  Mic,
  Minimize2,
  Monitor,
  MonitorSpeaker,
  Moon,
  Play,
  Radio,
  RotateCw,
  Settings,
  SlidersHorizontal,
  Sparkles,
  Square,
  Sun,
  Unlock,
} from "lucide-react";
import {
  Badge,
  Button,
  EmptyState,
  IconButton,
  Kbd,
  LiveDot,
  Popover,
  RubyText,
  SegmentedTabs,
  type SegmentedTabItem,
} from "@/design-system";
import type { ResolvedThemeMode } from "@/design-system";
import type {
  AppConfig,
  SubtitleDisplayMode,
  ThemeMode,
} from "@/lib/ipc";
import { getUpdateBannerKey, isUpdateDowngrade } from "@/lib/updateUtils";
import { useUpdateStore } from "@/stores/updateStore";
import {
  type AudioSourceKind,
  type MainNavTab,
  getScenePresetIcon,
  isTauriRuntime,
} from "./types";
import type { WorkbenchRuntime } from "./useWorkbenchRuntime";

export interface AppShellProps {
  activeTab: MainNavTab;
  onTabChange: (tab: MainNavTab) => void;
  config: AppConfig;
  configReady?: boolean;
  resolvedThemeMode: ResolvedThemeMode;
  onCycleTheme: () => void;
  onToggleFurigana: () => void;
  onDisplayModeChange: (mode: SubtitleDisplayMode) => void;
  overlayVisible: boolean;
  overlayLocked: boolean;
  onToggleOverlayVisible: () => void;
  onToggleOverlayLocked: () => void;
  runtime: WorkbenchRuntime;
  /** Optional due-review badge count for Review tab (T12 / T14a integration hook). */
  dueReviewCount?: number;
  /** Navigate directly to Settings -> System & Updates section. */
  onOpenUpdateSettings?: () => void;
  /** Optional toast notice handler for quick update actions. */
  onNotice?: (status: string | null, error?: string | null) => void;
  /** Live tab content. */
  liveView: ReactNode;
  /** Local media tab content. */
  mediaView?: ReactNode;
  /** Presets & Glossary tab content. */
  presetsView: ReactNode;
  /** Optional Review tab override (T14a). */
  reviewView?: ReactNode;
  /** Optional Settings tab override (T14b). */
  settingsView?: ReactNode;
}

const STANDARD_MIN_SIZE = { width: 840, height: 560 };
const COMPANION_MIN_SIZE = { width: 520, height: 64 };
const COMPANION_TARGET_SIZE = { width: 840, height: 76 };

function getThemeLabel(theme: ThemeMode, resolved: ResolvedThemeMode): string {
  if (theme === "system") {
    return `主题：跟随系统（当前${resolved === "dark" ? "深色" : "浅色"}）`;
  }
  return theme === "dark" ? "主题：深色模式" : "主题：浅色模式";
}

function getConnectionAlert(
  runtime: WorkbenchRuntime,
): { label: string; tone: "warn" | "danger" } | null {
  const connState = runtime.asrConnection?.state;
  if (connState === "error") {
    return { label: "识别连接异常", tone: "danger" };
  }
  if (connState === "reconnecting" || connState === "connecting") {
    return { label: "识别连接中…", tone: "warn" };
  }
  return null;
}

function getDisplayModeShortLabel(
  mode: SubtitleDisplayMode,
  translationEnabled: boolean,
): string {
  if (!translationEnabled || mode === "original_only") return "原文";
  if (mode === "translated_only") return "译文";
  return "双语";
}

function nextDisplayMode(
  mode: SubtitleDisplayMode,
  translationEnabled: boolean,
): SubtitleDisplayMode {
  if (!translationEnabled || mode === "original_only") return "bilingual";
  if (mode === "bilingual") return "translated_only";
  return "original_only";
}

function getSourceShortLabel(kind: AudioSourceKind): string {
  switch (kind) {
    case "process_loopback":
      return "指定软件";
    case "system_device":
      return "电脑声音";
    case "microphone":
      return "麦克风";
  }
}

function renderSourceIcon(kind: AudioSourceKind) {
  switch (kind) {
    case "process_loopback":
      return <AppWindow className="h-3.5 w-3.5" strokeWidth={1.5} />;
    case "system_device":
      return <MonitorSpeaker className="h-3.5 w-3.5" strokeWidth={1.5} />;
    case "microphone":
      return <Mic className="h-3.5 w-3.5" strokeWidth={1.5} />;
  }
}

export function AppShell({
  activeTab,
  onTabChange,
  config,
  configReady = true,
  resolvedThemeMode,
  onCycleTheme,
  onToggleFurigana,
  onDisplayModeChange,
  overlayVisible,
  overlayLocked,
  onToggleOverlayVisible,
  onToggleOverlayLocked,
  runtime,
  dueReviewCount,
  onOpenUpdateSettings,
  onNotice,
  liveView,
  mediaView,
  presetsView,
  reviewView,
  settingsView,
}: AppShellProps) {
  const [companionMode, setCompanionMode] = useState(false);
  const companionModeRef = useRef(false);
  const windowSyncSeqRef = useRef(0);
  const windowSyncChainRef = useRef<Promise<void>>(Promise.resolve());
  const [presetPopoverOpen, setPresetPopoverOpen] = useState(false);
  const [sourcePopoverOpen, setSourcePopoverOpen] = useState(false);
  const savedStandardSizeRef = useRef<{ width: number; height: number } | null>(
    null,
  );

  const updateStatus = useUpdateStore((s) => s.status);
  const updateBusyAction = useUpdateStore((s) => s.busyAction);
  const dismissedBannerKey = useUpdateStore((s) => s.dismissedBannerKey);
  const deferUpdate = useUpdateStore((s) => s.defer);
  const restartUpdate = useUpdateStore((s) => s.restart);
  const dismissUpdateBanner = useUpdateStore((s) => s.dismissBanner);

  const isCaptureRunning = runtime.audioStatus.running || runtime.captureBusy;
  const openUpdatePanel = useCallback(() => {
    if (onOpenUpdateSettings) {
      onOpenUpdateSettings();
    } else {
      onTabChange("settings");
    }
  }, [onOpenUpdateSettings, onTabChange]);

  const updatePill = useMemo(() => {
    if (!updateStatus.configured) return null;
    switch (updateStatus.phase) {
      case "available": {
        const downgrade = isUpdateDowngrade(
          updateStatus.current,
          updateStatus.target,
        );
        return {
          label: downgrade
            ? `可回退 v${updateStatus.target ?? ""}`
            : `新版本 v${updateStatus.target ?? ""}`,
          tone: downgrade ? ("warn" as const) : ("accent" as const),
          icon: <ArrowDownToLine className="h-3 w-3 shrink-0" strokeWidth={1.7} />,
        };
      }
      case "downloading": {
        const pct =
          updateStatus.total > 0
            ? Math.min(
                100,
                Math.round((updateStatus.downloaded / updateStatus.total) * 100),
              )
            : null;
        return {
          label: pct !== null ? `更新中 ${pct}%` : "下载更新…",
          tone: "accent" as const,
          icon: (
            <Loader2
              className="h-3 w-3 shrink-0 animate-spin"
              strokeWidth={1.8}
            />
          ),
        };
      }
      case "ready":
        return {
          label: "待重启更新",
          tone: "live" as const,
          icon: <RotateCw className="h-3 w-3 shrink-0" strokeWidth={1.7} />,
        };
      case "deferred":
        return {
          label: "待重启更新",
          tone: "warn" as const,
          icon: <RotateCw className="h-3 w-3 shrink-0" strokeWidth={1.7} />,
        };
      case "rolled_back":
        return {
          label: "更新已回滚",
          tone: "danger" as const,
          icon: <AlertTriangle className="h-3 w-3 shrink-0" strokeWidth={1.7} />,
        };
      default:
        return null;
    }
  }, [updateStatus]);

  const bannerKey = getUpdateBannerKey(updateStatus);
  const showReadyBanner =
    updateStatus.configured &&
    updateStatus.phase === "ready" &&
    activeTab !== "settings" &&
    dismissedBannerKey !== bannerKey;

  const activePreset = useMemo(
    () =>
      config.scene_presets.find(
        (p) => p.id === config.active_scene_preset_id,
      ) ?? config.scene_presets[0],
    [config.active_scene_preset_id, config.scene_presets],
  );

  const syncWindowForMode = useCallback(
    async (toCompanion: boolean, seq: number) => {
      if (!isTauriRuntime()) return;
      if (seq !== windowSyncSeqRef.current) return;
      const win = getCurrentWindow();
      if (toCompanion) {
        try {
          const factor = await win.scaleFactor();
          const size = await win.innerSize();
          if (size.width > 0 && size.height > 0) {
            savedStandardSizeRef.current = {
              width: Math.max(
                STANDARD_MIN_SIZE.width,
                Math.round(size.width / factor),
              ),
              height: Math.max(
                STANDARD_MIN_SIZE.height,
                Math.round(size.height / factor),
              ),
            };
          }
        } catch {
          // Ignore size read errors if unsupported.
        }
        if (seq !== windowSyncSeqRef.current) return;
        await win.setMinSize(
          new LogicalSize(
            COMPANION_MIN_SIZE.width,
            COMPANION_MIN_SIZE.height,
          ),
        );
        if (seq !== windowSyncSeqRef.current) return;
        await win.setSize(
          new LogicalSize(
            COMPANION_TARGET_SIZE.width,
            COMPANION_TARGET_SIZE.height,
          ),
        );
        if (seq !== windowSyncSeqRef.current) return;
        await win.setAlwaysOnTop(true);
      } else {
        await win.setAlwaysOnTop(false);
        if (seq !== windowSyncSeqRef.current) return;
        await win.setMinSize(
          new LogicalSize(STANDARD_MIN_SIZE.width, STANDARD_MIN_SIZE.height),
        );
        if (seq !== windowSyncSeqRef.current) return;
        const restore = savedStandardSizeRef.current ?? {
          width: 1080,
          height: 740,
        };
        await win.setSize(new LogicalSize(restore.width, restore.height));
      }
    },
    [],
  );

  const toggleCompanionMode = useCallback(() => {
    const prev = companionModeRef.current;
    const next = !prev;
    companionModeRef.current = next;
    setCompanionMode(next);
    setPresetPopoverOpen(false);
    setSourcePopoverOpen(false);

    if (!isTauriRuntime()) return;
    const seq = ++windowSyncSeqRef.current;
    windowSyncChainRef.current = windowSyncChainRef.current
      .catch(() => {})
      .then(async () => {
        if (seq !== windowSyncSeqRef.current) return;
        try {
          await syncWindowForMode(next, seq);
        } catch {
          if (seq === windowSyncSeqRef.current) {
            companionModeRef.current = prev;
            setCompanionMode(prev);
          }
        }
      });
  }, [syncWindowForMode]);

  // Global keyboard shortcut: Ctrl+Shift+M toggles Companion Mini-Bar mode.
  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (
        (event.ctrlKey || event.metaKey) &&
        event.shiftKey &&
        event.key.toLowerCase() === "m"
      ) {
        event.preventDefault();
        toggleCompanionMode();
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [toggleCompanionMode]);

  const mediaReady = Boolean(mediaView);
  const navItems: SegmentedTabItem<MainNavTab>[] = useMemo(
    () => [
      {
        value: "live",
        label: "实时",
        icon: <Radio className="h-3.5 w-3.5 text-rose-500 dark:text-rose-400" strokeWidth={1.7} />,
      },
      ...(mediaReady ? [{
        value: "media" as const,
        label: "本地媒体",
        icon: <Film className="h-3.5 w-3.5 text-violet-500 dark:text-violet-400" strokeWidth={1.7} />,
      }] : []),
      {
        value: "review",
        label: "回顾",
        icon: <History className="h-3.5 w-3.5 text-sky-500 dark:text-sky-400" strokeWidth={1.7} />,
        badge:
          dueReviewCount !== undefined && dueReviewCount > 0
            ? dueReviewCount
            : undefined,
      },
      {
        value: "presets",
        label: "预设与术语",
        icon: <SlidersHorizontal className="h-3.5 w-3.5 text-amber-500 dark:text-amber-400" strokeWidth={1.7} />,
      },
      {
        value: "settings",
        label: "设置",
        icon: <Settings className="h-3.5 w-3.5 text-teal-600 dark:text-teal-400" strokeWidth={1.7} />,
      },
    ],
    [dueReviewCount, mediaReady],
  );

  const connectionAlert = useMemo(
    () => getConnectionAlert(runtime),
    [runtime],
  );

  const latestSubtitle =
    runtime.subtitles.length > 0
      ? runtime.subtitles[runtime.subtitles.length - 1]
      : null;

  const ActivePresetIcon = getScenePresetIcon(activePreset?.icon ?? "sparkles");
  const displayedSourceKind: AudioSourceKind =
    runtime.audioStatus.running && runtime.audioStatus.active_mode
      ? runtime.audioStatus.active_mode.mode
      : runtime.sourceKind;

  if (companionMode) {
    return (
      <div className="flex min-h-screen w-full items-start justify-center bg-[var(--bg-window)] p-2 text-[var(--text-primary)]">
        <div
          data-tauri-drag-region
          className="flex w-full max-w-5xl items-center justify-between gap-2 rounded-[var(--radius-window)] border border-[var(--border-strong)] bg-[var(--bg-surface)] px-2.5 py-2 shadow-[var(--shadow-dock)]"
        >
          {/* Left: Start/Stop + LiveDot + Quick Source + Preset */}
          <div className="flex shrink-0 items-center gap-1.5">
            <Button
              size="sm"
              variant={runtime.audioStatus.running ? "danger" : "primary"}
              loading={runtime.captureBusy}
              onClick={() => void runtime.toggleCapture()}
              title={`启停实时捕获（${config.shortcuts.toggle_capture}）`}
              className="!px-2.5"
            >
              <LiveDot active={runtime.audioStatus.running} />
              {runtime.audioStatus.running ? (
                <>
                  <Square className="h-3 w-3" strokeWidth={1.7} />
                  <span>停止</span>
                </>
              ) : (
                <>
                  <Play className="h-3 w-3" strokeWidth={1.7} />
                  <span>开始</span>
                </>
              )}
            </Button>

            <Popover
              open={sourcePopoverOpen}
              onClose={() => setSourcePopoverOpen(false)}
              align="left"
              className="!min-w-[200px] !p-2"
              trigger={
                <Button
                  size="sm"
                  variant="secondary"
                  leftIcon={renderSourceIcon(displayedSourceKind)}
                  onClick={() => setSourcePopoverOpen((v) => !v)}
                  title={
                    runtime.audioStatus.running
                      ? `当前正在采集：${getSourceShortLabel(displayedSourceKind)}（停止捕获后可切换音源）`
                      : "快速切换音频源"
                  }
                >
                  <span className="hidden sm:inline">
                    {getSourceShortLabel(displayedSourceKind)}
                  </span>
                </Button>
              }
            >
              <div className="flex flex-col gap-1">
                <p className="px-2 py-1 text-[11px] font-medium text-[var(--text-muted)]">
                  {runtime.audioStatus.running
                    ? "当前采集音源（停止后可切换）"
                    : "音频源模式"}
                </p>
                {(
                  [
                    "process_loopback",
                    "system_device",
                    "microphone",
                  ] as AudioSourceKind[]
                ).map((kind) => {
                  const selected = displayedSourceKind === kind;
                  return (
                    <button
                      key={kind}
                      type="button"
                      disabled={runtime.audioStatus.running}
                      onClick={() => {
                        runtime.setSourceKind(kind);
                        setSourcePopoverOpen(false);
                      }}
                      className={`flex items-center justify-between gap-2 rounded-[var(--radius-control)] px-2.5 py-1.5 text-left text-xs transition-colors duration-[130ms] ${
                        runtime.audioStatus.running
                          ? "cursor-not-allowed opacity-60"
                          : "cursor-pointer"
                      } ${
                        selected
                          ? "bg-[var(--accent-soft)] text-[var(--accent-text)] font-medium"
                          : "text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]"
                      }`}
                    >
                      <span className="inline-flex items-center gap-2">
                        {renderSourceIcon(kind)}
                        <span>{getSourceShortLabel(kind)}</span>
                      </span>
                      {selected && (
                        <Check className="h-3.5 w-3.5" strokeWidth={1.8} />
                      )}
                    </button>
                  );
                })}
              </div>
            </Popover>

            <Popover
              open={presetPopoverOpen}
              onClose={() => setPresetPopoverOpen(false)}
              align="left"
              className="!min-w-[210px] !p-2"
              trigger={
                <button
                  type="button"
                  onClick={() => setPresetPopoverOpen((v) => !v)}
                  title="一键切换场景预设"
                  className="inline-flex h-7 items-center gap-1.5 rounded-full border border-[var(--accent-border)] bg-[var(--accent-soft)] px-2.5 text-xs font-medium text-[var(--accent-text)] transition-colors duration-[130ms] hover:bg-[var(--accent-soft-strong)] cursor-pointer"
                >
                  <ActivePresetIcon className="h-3 w-3 shrink-0" strokeWidth={1.6} />
                  <span className="max-w-[84px] truncate">
                    {activePreset?.name ?? "偶像直播"}
                  </span>
                </button>
              }
            >
              <div className="flex flex-col gap-1">
                <p className="px-2 py-1 text-[11px] font-medium text-[var(--text-muted)]">
                  切换场景预设
                </p>
                {config.scene_presets.map((preset) => {
                  const Icon = getScenePresetIcon(preset.icon);
                  const isActive = preset.id === activePreset?.id;
                  return (
                    <button
                      key={preset.id}
                      type="button"
                      disabled={!configReady}
                      onClick={() => {
                        setPresetPopoverOpen(false);
                        void runtime.applyScenePreset(preset).catch(() => {});
                      }}
                      className={`flex items-center justify-between gap-2 rounded-[var(--radius-control)] px-2.5 py-1.5 text-left text-xs transition-colors duration-[130ms] cursor-pointer ${
                        isActive
                          ? "bg-[var(--accent-soft)] text-[var(--accent-text)] font-medium"
                          : "text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]"
                      }`}
                    >
                      <span className="inline-flex min-w-0 items-center gap-2">
                        <Icon className="h-3.5 w-3.5 shrink-0" strokeWidth={1.5} />
                        <span className="truncate">{preset.name}</span>
                      </span>
                      {isActive && (
                        <Check className="h-3.5 w-3.5 shrink-0" strokeWidth={1.8} />
                      )}
                    </button>
                  );
                })}
              </div>
            </Popover>

            {runtime.audioStatus.degraded_from_process && (
              <Badge tone="warn" className="inline-flex shrink-0">
                电脑声音
              </Badge>
            )}
          </div>

          {/* Center: Single latest bilingual subtitle preview */}
          <div className="min-w-0 flex-1 border-l border-[var(--border-subtle)] pl-2.5">
            {latestSubtitle ? (
              <div className="flex min-w-0 flex-col leading-tight">
                {config.overlay.display_mode !== "translated_only" && (
                  <div className="truncate text-[12.5px] font-medium text-[var(--text-primary)]">
                    {latestSubtitle.tokens.length > 0 ? (
                      <RubyText
                        tokens={latestSubtitle.tokens}
                        showFurigana={config.overlay.show_furigana}
                        className="!leading-[1.45]"
                      />
                    ) : (
                      <span className="kl-font-jp">{latestSubtitle.text_ja}</span>
                    )}
                  </div>
                )}
                {config.overlay.display_mode !== "original_only" &&
                  latestSubtitle.translation && (
                    <p className="truncate text-[11.5px] text-[var(--text-secondary)]">
                      {latestSubtitle.translation}
                    </p>
                  )}
              </div>
            ) : (
              <p className="truncate text-xs text-[var(--text-muted)]">
                {runtime.audioStatus.running
                  ? "正在监听声音，等待说话…"
                  : "迷你模式已就绪 · 点击开始字幕"}
              </p>
            )}
          </div>

          {/* Right: Translation Mode + Furigana + Overlay + Lock + Expand */}
          <div className="flex shrink-0 items-center gap-1">
            <Button
              size="sm"
              variant="secondary"
              active={
                config.translation.enabled &&
                config.overlay.display_mode !== "original_only"
              }
              disabled={!configReady}
              leftIcon={<Languages className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={() =>
                onDisplayModeChange(
                  nextDisplayMode(
                    config.overlay.display_mode,
                    config.translation.enabled,
                  ),
                )
              }
              title="点击切换字幕翻译模式（原文 / 双语 / 译文）"
              className="!px-2"
            >
              {getDisplayModeShortLabel(
                config.overlay.display_mode,
                config.translation.enabled,
              )}
            </Button>

            <Button
              size="sm"
              variant="secondary"
              active={config.overlay.show_furigana}
              disabled={!configReady}
              onClick={onToggleFurigana}
              title={
                config.overlay.show_furigana
                  ? "当前已开启假名注音（点击隐藏）"
                  : "当前已隐藏假名注音（点击开启）"
              }
              className="!px-2"
            >
              注音
            </Button>

            <IconButton
              size="sm"
              subtle
              active={overlayVisible}
              aria-label={overlayVisible ? "隐藏悬浮字幕" : "显示悬浮字幕"}
              title={`${overlayVisible ? "隐藏悬浮字幕" : "显示悬浮字幕"}（${config.shortcuts.toggle_overlay}）`}
              onClick={onToggleOverlayVisible}
            >
              {overlayVisible ? (
                <Eye className="h-3.5 w-3.5 text-emerald-500 dark:text-emerald-400" strokeWidth={1.7} />
              ) : (
                <EyeOff className="h-3.5 w-3.5 text-slate-400 dark:text-slate-500" strokeWidth={1.6} />
              )}
            </IconButton>

            <IconButton
              size="sm"
              subtle
              active={overlayLocked}
              aria-label={overlayLocked ? "解除防误触锁定" : "锁定防误触（鼠标穿过字幕）"}
              title={`${overlayLocked ? "已锁定防误触：鼠标点击穿过字幕（点击解锁）" : "允许点词操作（点击锁定防误触）"}（${config.shortcuts.toggle_click_through_lock}）`}
              onClick={onToggleOverlayLocked}
            >
              {overlayLocked ? (
                <Lock className="h-3.5 w-3.5 text-amber-500 dark:text-amber-400" strokeWidth={1.7} />
              ) : (
                <Unlock className="h-3.5 w-3.5 text-teal-500 dark:text-teal-400" strokeWidth={1.6} />
              )}
            </IconButton>

            <Button
              size="sm"
              variant="secondary"
              active
              leftIcon={<Maximize2 className="h-3.5 w-3.5 text-violet-500 dark:text-violet-400" strokeWidth={1.7} />}
              onClick={toggleCompanionMode}
              title="展开完整主窗口（Ctrl+Shift+M）"
            >
              <span className="hidden sm:inline">展开</span>
            </Button>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="kl-main-ambient flex h-screen flex-col overflow-hidden text-[var(--text-primary)]">
      {/* Unified 50px Header — Plan A+C (No Admin Sidebar) */}
      <header className="kl-main-header sticky top-0 z-30 grid h-[50px] shrink-0 grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] items-center gap-2 border-b border-[var(--border-subtle)] px-4">
        {/* Left: Brand Identity + LiveDot */}
        <div className="flex min-w-0 items-center gap-2">
          <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-[7px] bg-[var(--accent-solid)] text-[var(--accent-on-solid)] shadow-[0_2px_8px_-2px_color-mix(in_srgb,var(--accent-solid)_55%,transparent)]">
            <AudioLines className="h-3.5 w-3.5" strokeWidth={1.7} />
          </span>
          <span
            className="truncate text-[13.5px] font-bold tracking-tight"
            style={{ fontFamily: "var(--font-heading, var(--font-sans))" }}
          >
            KotobaLive
          </span>
          <LiveDot
            active={runtime.audioStatus.running}
            className="shrink-0"
          />
          {runtime.audioStatus.degraded_from_process && (
            <Badge tone="warn" className="inline-flex shrink-0">
              全部声音
            </Badge>
          )}
        </div>

        {/* Center: 4-Item Capsule Navigation */}
        <SegmentedTabs<MainNavTab>
          aria-label="主控台导航"
          variant="pill"
          value={activeTab}
          onChange={onTabChange}
          items={navItems}
        />

        {/* Right: Alert (if any) + Update Pill + Theme + Overlay + Lock + Mini Mode */}
        <div className="flex min-w-0 items-center justify-end gap-1.5">
          {connectionAlert && (
            <Badge
              tone={connectionAlert.tone}
              className="hidden xl:inline-flex max-w-[140px] truncate"
            >
              {connectionAlert.label}
            </Badge>
          )}

          {updatePill && (
            <button
              type="button"
              onClick={openUpdatePanel}
              title="点击前往「设置 → 系统与更新」查看更新详情"
              className={`kl-tabular inline-flex h-7 max-w-[140px] shrink-0 cursor-pointer items-center gap-1.5 rounded-full border px-2.5 text-[11.5px] font-medium transition-opacity hover:opacity-85 ${
                updatePill.tone === "live"
                  ? "border-[color-mix(in_srgb,var(--status-live)_32%,transparent)] bg-[color-mix(in_srgb,var(--status-live)_13%,transparent)] text-[var(--status-live-text)]"
                  : updatePill.tone === "warn"
                    ? "border-[color-mix(in_srgb,var(--status-warn)_32%,transparent)] bg-[color-mix(in_srgb,var(--status-warn)_13%,transparent)] text-[var(--status-warn-text)]"
                    : updatePill.tone === "danger"
                      ? "border-[color-mix(in_srgb,var(--status-danger)_32%,transparent)] bg-[color-mix(in_srgb,var(--status-danger)_13%,transparent)] text-[var(--status-danger-text)]"
                      : "border-[var(--accent-border)] bg-[var(--accent-soft)] text-[var(--accent-text)]"
              }`}
            >
              {updatePill.icon}
              <span className="truncate">{updatePill.label}</span>
            </button>
          )}

          <IconButton
            size="sm"
            subtle
            disabled={!configReady}
            aria-label="切换浅色/深色主题"
            title={getThemeLabel(config.theme, resolvedThemeMode)}
            onClick={onCycleTheme}
          >
            {config.theme === "system" ? (
              <Monitor className="h-3.5 w-3.5 text-sky-500 dark:text-sky-400" strokeWidth={1.7} />
            ) : config.theme === "dark" ? (
              <Moon className="h-3.5 w-3.5 text-indigo-500 dark:text-indigo-400" strokeWidth={1.7} />
            ) : (
              <Sun className="h-3.5 w-3.5 text-amber-500 dark:text-amber-400" strokeWidth={1.7} />
            )}
          </IconButton>

          <IconButton
            size="sm"
            subtle
            active={overlayVisible}
            aria-label={overlayVisible ? "隐藏悬浮字幕" : "显示悬浮字幕"}
            title={`${overlayVisible ? "隐藏悬浮字幕" : "显示悬浮字幕"}（${config.shortcuts.toggle_overlay}）`}
            onClick={onToggleOverlayVisible}
          >
            {overlayVisible ? (
              <Eye className="h-3.5 w-3.5 text-emerald-500 dark:text-emerald-400" strokeWidth={1.7} />
            ) : (
              <EyeOff className="h-3.5 w-3.5 text-slate-400 dark:text-slate-500" strokeWidth={1.6} />
            )}
          </IconButton>

          <IconButton
            size="sm"
            subtle
            active={overlayLocked}
            aria-label={overlayLocked ? "解除防误触锁定" : "锁定防误触（鼠标穿过字幕）"}
            title={`${overlayLocked ? "已锁定防误触：鼠标直接穿过字幕（点击解锁）" : "允许点词操作（点击锁定防误触）"}（${config.shortcuts.toggle_click_through_lock}）`}
            onClick={onToggleOverlayLocked}
          >
            {overlayLocked ? (
              <Lock className="h-3.5 w-3.5 text-amber-500 dark:text-amber-400" strokeWidth={1.7} />
            ) : (
              <Unlock className="h-3.5 w-3.5 text-teal-500 dark:text-teal-400" strokeWidth={1.6} />
            )}
          </IconButton>

          <Button
            size="sm"
            variant="secondary"
            leftIcon={<Minimize2 className="h-3.5 w-3.5 text-violet-500 dark:text-violet-400" strokeWidth={1.7} />}
            onClick={toggleCompanionMode}
            title="切换为迷你控制条（Ctrl+Shift+M）"
            className="ml-0.5"
          >
            <span className="hidden lg:inline">迷你模式</span>
          </Button>
        </div>
      </header>

      {/* Non-intrusive Ready-to-Restart Update Bar (Standard Mode only) */}
      {showReadyBanner && (
        <div className="shrink-0 px-4 pt-2">
          <AstryxBanner
            status="success"
            container="card"
            icon={<RotateCw className="h-4 w-4" strokeWidth={1.7} />}
            title={
              <span>
                新版本{" "}
                <strong className="kl-font-mono">
                  v{updateStatus.target ?? ""}
                </strong>{" "}
                已准备就绪，重启后即可完成安装
                {isCaptureRunning ? "（请先停止实时字幕）" : ""}
              </span>
            }
            isDismissable
            dismissLabel="收起更新提示"
            onDismiss={() => dismissUpdateBanner(bannerKey)}
            endContent={
              <div className="flex shrink-0 items-center gap-1.5">
                <Button size="sm" variant="ghost" onClick={openUpdatePanel}>
                  查看详情
                </Button>
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={updateBusyAction !== null}
                  loading={updateBusyAction === "defer"}
                  onClick={() => {
                    void deferUpdate()
                      .then(() =>
                        onNotice?.("已推迟更新，可在「设置 → 系统与更新」随时重启安装"),
                      )
                      .catch((err) =>
                        onNotice?.(null, `操作失败：${(err as Error).message}`),
                      );
                  }}
                >
                  稍后
                </Button>
                <Button
                  size="sm"
                  variant="primary"
                  disabled={isCaptureRunning || updateBusyAction !== null}
                  loading={updateBusyAction === "restart"}
                  title={
                    isCaptureRunning
                      ? "请先停止实时字幕后再重启更新"
                      : "立即重启并安装更新"
                  }
                  onClick={() => {
                    void restartUpdate().catch((err) =>
                      onNotice?.(null, `重启更新失败：${(err as Error).message}`),
                    );
                  }}
                >
                  立即重启
                </Button>
              </div>
            }
          />
        </div>
      )}

      {/* Main Content Viewport */}
      <main className="flex min-h-0 flex-1 flex-col overflow-hidden">
        {activeTab === "live" && liveView}
        {activeTab === "media" && mediaView}
        {activeTab === "presets" && presetsView}
        {activeTab === "review" &&
          (reviewView ?? (
            <div className="mx-auto flex w-full max-w-3xl flex-1 items-center justify-center p-6">
              <EmptyState
                icon={<BookOpen className="h-4 w-4" strokeWidth={1.5} />}
                title="回顾中心（T14a）"
                description="此处将承载会话历史时间轴、全文检索、原句原声回放、生词本与 FSRS 闪卡复习。"
                action={
                  <Button
                    size="sm"
                    variant="secondary"
                    leftIcon={<Radio className="h-3.5 w-3.5" strokeWidth={1.5} />}
                    onClick={() => onTabChange("live")}
                  >
                    返回实时会话台
                  </Button>
                }
              />
            </div>
          ))}
        {activeTab === "settings" &&
          (settingsView ?? (
            <div className="mx-auto flex w-full max-w-3xl flex-1 items-center justify-center p-6">
              <EmptyState
                icon={<Sparkles className="h-4 w-4" strokeWidth={1.5} />}
                title="设置与资源中心（T14b）"
                description="此处将提供外观与推色实时预览、本地/云端 ASR、翻译与 AI 语境解析端点池、离线词典管理、快捷键与首次开箱引导。"
                action={
                  <div className="flex items-center gap-2">
                    <Button
                      size="sm"
                      variant="secondary"
                      leftIcon={
                        <SlidersHorizontal
                          className="h-3.5 w-3.5"
                          strokeWidth={1.5}
                        />
                      }
                      onClick={() => onTabChange("presets")}
                    >
                      前往预设与术语
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => onTabChange("live")}
                    >
                      返回实时台 <Kbd className="ml-1">Ctrl+Shift+M</Kbd>
                    </Button>
                  </div>
                }
              />
            </div>
          ))}
      </main>
    </div>
  );
}
