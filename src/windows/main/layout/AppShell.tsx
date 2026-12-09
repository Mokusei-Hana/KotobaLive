import {
  type ReactNode,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { LogicalSize, getCurrentWindow } from "@tauri-apps/api/window";
import {
  AppWindow,
  AudioLines,
  BookOpen,
  Check,
  Eye,
  EyeOff,
  History,
  Languages,
  Lock,
  Maximize2,
  Mic,
  Minimize2,
  Monitor,
  MonitorSpeaker,
  Moon,
  Play,
  Radio,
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
  /** Live tab content. */
  liveView: ReactNode;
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
  liveView,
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

  const navItems: SegmentedTabItem<MainNavTab>[] = useMemo(
    () => [
      {
        value: "live",
        label: "实时",
        icon: <Radio className="h-3.5 w-3.5" strokeWidth={1.5} />,
      },
      {
        value: "review",
        label: "回顾",
        icon: <History className="h-3.5 w-3.5" strokeWidth={1.5} />,
        badge:
          dueReviewCount !== undefined && dueReviewCount > 0
            ? dueReviewCount
            : undefined,
      },
      {
        value: "presets",
        label: "预设与术语",
        icon: <SlidersHorizontal className="h-3.5 w-3.5" strokeWidth={1.5} />,
      },
      {
        value: "settings",
        label: "设置",
        icon: <Settings className="h-3.5 w-3.5" strokeWidth={1.5} />,
      },
    ],
    [dueReviewCount],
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
                <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
              ) : (
                <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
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
                <Lock className="h-3.5 w-3.5" strokeWidth={1.5} />
              ) : (
                <Unlock className="h-3.5 w-3.5" strokeWidth={1.5} />
              )}
            </IconButton>

            <Button
              size="sm"
              variant="secondary"
              active
              leftIcon={<Maximize2 className="h-3.5 w-3.5" strokeWidth={1.5} />}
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
    <div className="flex h-screen flex-col overflow-hidden bg-[var(--bg-window)] text-[var(--text-primary)]">
      {/* Unified 50px Header — Plan A+C (No Admin Sidebar) */}
      <header className="sticky top-0 z-30 grid h-[50px] shrink-0 grid-cols-[minmax(0,1fr)_auto_minmax(0,1fr)] items-center gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-window)] px-4">
        {/* Left: Brand Identity + LiveDot */}
        <div className="flex min-w-0 items-center gap-2">
          <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-[7px] bg-[var(--accent-solid)] text-[var(--accent-on-solid)]">
            <AudioLines className="h-3.5 w-3.5" strokeWidth={1.7} />
          </span>
          <span className="truncate text-[13.5px] font-semibold tracking-tight">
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

        {/* Right: Alert (if any) + Theme + Overlay + Lock + Mini Mode */}
        <div className="flex min-w-0 items-center justify-end gap-1.5">
          {connectionAlert && (
            <Badge
              tone={connectionAlert.tone}
              className="hidden xl:inline-flex max-w-[140px] truncate"
            >
              {connectionAlert.label}
            </Badge>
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
              <Monitor className="h-3.5 w-3.5" strokeWidth={1.5} />
            ) : config.theme === "dark" ? (
              <Moon className="h-3.5 w-3.5" strokeWidth={1.5} />
            ) : (
              <Sun className="h-3.5 w-3.5" strokeWidth={1.5} />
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
              <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
            ) : (
              <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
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
              <Lock className="h-3.5 w-3.5" strokeWidth={1.5} />
            ) : (
              <Unlock className="h-3.5 w-3.5" strokeWidth={1.5} />
            )}
          </IconButton>

          <Button
            size="sm"
            variant="secondary"
            leftIcon={<Minimize2 className="h-3.5 w-3.5" strokeWidth={1.5} />}
            onClick={toggleCompanionMode}
            title="切换为迷你控制条（Ctrl+Shift+M）"
            className="ml-0.5"
          >
            <span className="hidden lg:inline">迷你模式</span>
          </Button>
        </div>
      </header>

      {/* Main Content Viewport */}
      <main className="flex min-h-0 flex-1 flex-col overflow-hidden">
        {activeTab === "live" && liveView}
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
