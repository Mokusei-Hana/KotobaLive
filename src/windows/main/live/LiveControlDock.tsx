import { useEffect, useState } from "react";
import {
  AlertTriangle,
  AppWindow,
  Eye,
  EyeOff,
  Lock,
  Mic,
  MonitorSpeaker,
  Play,
  RefreshCw,
  SlidersHorizontal,
  Square,
  Unlock,
} from "lucide-react";
import {
  Badge,
  Button,
  IconButton,
  Kbd,
  LiveDot,
  SegmentedTabs,
  Select,
} from "@/design-system";
import {
  type AppConfig,
  type AudioLevelEvent,
  type ScenePreset,
  type SubtitleDisplayMode,
  ipc,
} from "@/lib/ipc";
import {
  type AudioSourceKind,
  DEFAULT_DEVICE_OPTION,
  type WorkbenchRuntime,
  getProcessOptionKey,
  getScenePresetIcon,
  isTauriRuntime,
} from "../layout";

export type WorkbenchDisplayModeOverride = "follow" | SubtitleDisplayMode;

function getSourceKindLabel(kind: AudioSourceKind): string {
  switch (kind) {
    case "process_loopback":
      return "指定应用";
    case "system_device":
      return "整机系统音频";
    case "microphone":
      return "麦克风";
  }
}

/** Isolated real-time audio level micro-bar so 18Hz `audio:level` updates never re-render MainApp or subtitle list. */
function AudioLevelMeter({ running }: { running: boolean }) {
  const [level, setLevel] = useState<AudioLevelEvent>({ rms: 0, peak: 0 });

  useEffect(() => {
    if (!running || !isTauriRuntime()) {
      setLevel({ rms: 0, peak: 0 });
      return;
    }

    let disposed = false;
    const unlistenPromise = ipc
      .onAudioLevel((ev) => {
        if (!disposed) {
          setLevel(ev);
        }
      })
      .then((fn) => {
        if (disposed) {
          fn();
          return () => {};
        }
        return fn;
      })
      .catch(() => () => {});

    return () => {
      disposed = true;
      setLevel({ rms: 0, peak: 0 });
      void unlistenPromise.then((fn) => fn());
    };
  }, [running]);

  const rmsPct = running ? Math.min(100, Math.round(Math.sqrt(level.rms) * 100)) : 0;
  const peakPct = running ? Math.min(100, Math.round(level.peak * 100)) : 0;

  return (
    <div className="flex min-w-[110px] max-w-[180px] flex-1 flex-col gap-1">
      <div
        aria-label="实时音频输入电平"
        className="relative h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]"
      >
        <div
          className="h-full rounded-full bg-[var(--accent-solid)] transition-[width] duration-[60ms]"
          style={{ width: `${rmsPct}%` }}
        />
        {peakPct > 0 && (
          <div
            className="absolute top-0 h-full w-0.5 bg-[var(--text-primary)] opacity-55"
            style={{ left: `${Math.min(99, peakPct)}%` }}
          />
        )}
      </div>
      <div className="kl-tabular flex items-center justify-between text-[10.5px] leading-none text-[var(--text-muted)]">
        <span>{running ? "16kHz 实时监听" : "待机"}</span>
        <span>{rmsPct}%</span>
      </div>
    </div>
  );
}

export interface LiveControlDockProps {
  config: AppConfig;
  runtime: WorkbenchRuntime;
  overlayVisible: boolean;
  overlayLocked: boolean;
  onToggleOverlayVisible: () => void;
  onToggleOverlayLocked: () => void;
  onToggleFurigana: () => void;
  localDisplayMode: WorkbenchDisplayModeOverride;
  onLocalDisplayModeChange: (mode: WorkbenchDisplayModeOverride) => void;
  onOpenPresetsTab: () => void;
}

export function LiveControlDock({
  config,
  runtime,
  overlayVisible,
  overlayLocked,
  onToggleOverlayVisible,
  onToggleOverlayLocked,
  onToggleFurigana,
  localDisplayMode,
  onLocalDisplayModeChange,
  onOpenPresetsTab,
}: LiveControlDockProps) {
  const isRunning = runtime.audioStatus.running;
  const activeMode = isRunning ? runtime.audioStatus.active_mode : null;
  const displayedSourceKind: AudioSourceKind = activeMode
    ? activeMode.mode
    : runtime.sourceKind;

  const targetSelectOptions = (() => {
    if (activeMode) {
      return [
        {
          value: "__active__",
          label: `正在采集：${runtime.audioStatus.target_label ?? getSourceKindLabel(activeMode.mode)}（停止捕获后可切换）`,
        },
      ];
    }
    if (displayedSourceKind === "process_loopback") {
      return runtime.processes.length > 0
        ? runtime.processes.map((proc) => ({
            value: getProcessOptionKey(proc),
            label: `${proc.is_active ? "● " : proc.has_audio_session ? "○ " : "◇ "}${proc.display_name} (${proc.process_name})`,
          }))
        : [{ value: "", label: "未检测到可捕获应用（点右侧刷新）" }];
    }
    if (displayedSourceKind === "system_device") {
      return [
        { value: DEFAULT_DEVICE_OPTION, label: "跟随系统默认输出设备" },
        ...runtime.outputDevices.map((dev) => ({
          value: dev.id,
          label: dev.is_default ? `${dev.name}（默认）` : dev.name,
        })),
      ];
    }
    return [
      { value: DEFAULT_DEVICE_OPTION, label: "跟随系统默认麦克风" },
      ...runtime.inputDevices.map((dev) => ({
        value: dev.id,
        label: dev.is_default ? `${dev.name}（默认）` : dev.name,
      })),
    ];
  })();

  const targetSelectValue = activeMode
    ? "__active__"
    : displayedSourceKind === "process_loopback"
      ? runtime.selectedPid
      : displayedSourceKind === "system_device"
        ? runtime.selectedOutputId
        : runtime.selectedInputId;

  const handleTargetSelectChange = (value: string) => {
    if (isRunning) return;
    if (displayedSourceKind === "process_loopback") {
      runtime.setSelectedPid(value);
    } else if (displayedSourceKind === "system_device") {
      runtime.setSelectedOutputId(value);
    } else {
      runtime.setSelectedInputId(value);
    }
  };

  const handleApplyPreset = (preset: ScenePreset) => {
    void runtime.applyScenePreset(preset).catch(() => {});
  };

  return (
    <div className="shrink-0 px-4 pb-4 pt-2">
      <div className="mx-auto flex w-full max-w-4xl flex-col gap-2.5 rounded-[var(--radius-window)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3.5 py-3 shadow-[var(--shadow-dock)]">
        {/* Top Row: Scene Preset Quick-Switch Capsules + Local Stream View Controls */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] pb-2.5">
          <div className="flex min-w-0 flex-1 flex-wrap items-center gap-1.5">
            {config.scene_presets.map((preset) => {
              const Icon = getScenePresetIcon(preset.icon);
              const isActive = preset.id === config.active_scene_preset_id;
              return (
                <button
                  key={preset.id}
                  type="button"
                  onClick={() => handleApplyPreset(preset)}
                  className={`inline-flex h-7 items-center gap-1.5 rounded-full border px-2.5 text-xs font-medium transition-[background-color,border-color,color] duration-[130ms] cursor-pointer ${
                    isActive
                      ? "border-[var(--accent-border)] bg-[var(--accent-soft)] text-[var(--accent-text)]"
                      : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                  }`}
                >
                  <Icon className="h-3.5 w-3.5 shrink-0" strokeWidth={1.5} />
                  <span className="max-w-[110px] truncate">{preset.name}</span>
                </button>
              );
            })}
            <button
              type="button"
              onClick={onOpenPresetsTab}
              title="管理场景预设与术语库"
              className="inline-flex h-7 items-center gap-1 rounded-full border border-transparent px-2 text-xs text-[var(--text-muted)] transition-colors duration-[130ms] hover:bg-[var(--bg-subtle)] hover:text-[var(--text-primary)] cursor-pointer"
            >
              <SlidersHorizontal className="h-3 w-3" strokeWidth={1.5} />
              <span>管理</span>
            </button>
          </div>

          <div className="flex shrink-0 items-center gap-1.5">
            <Select
              aria-label="主控台字幕显示模式"
              value={localDisplayMode}
              onChange={(e) =>
                onLocalDisplayModeChange(
                  e.target.value as WorkbenchDisplayModeOverride,
                )
              }
              className="!h-7 !py-0 !text-[11.5px]"
              options={[
                { value: "follow", label: "视图：跟随悬浮窗" },
                { value: "bilingual", label: "视图：双语对照" },
                { value: "original_only", label: "视图：仅日语原文" },
                { value: "translated_only", label: "视图：仅中文译文" },
              ]}
            />
            <Button
              size="sm"
              variant="secondary"
              active={config.overlay.show_furigana}
              onClick={onToggleFurigana}
              title="切换假名标注（同步至悬浮窗）"
              className="kl-font-jp"
            >
              仮名
            </Button>
          </div>
        </div>

        {/* Middle Row: 3-Source Audio Selector + Target Device/Process */}
        <div className="flex flex-wrap items-center gap-2">
          <SegmentedTabs<AudioSourceKind>
            aria-label="三源音频模式"
            variant="control"
            disabled={isRunning}
            value={displayedSourceKind}
            onChange={runtime.setSourceKind}
            items={[
              {
                value: "process_loopback",
                label: "指定应用",
                icon: <AppWindow className="h-3.5 w-3.5" strokeWidth={1.5} />,
                badge:
                  runtime.processes.length > 0
                    ? runtime.processes.length
                    : undefined,
              },
              {
                value: "system_device",
                label: "整机系统音频",
                icon: (
                  <MonitorSpeaker className="h-3.5 w-3.5" strokeWidth={1.5} />
                ),
              },
              {
                value: "microphone",
                label: "麦克风",
                icon: <Mic className="h-3.5 w-3.5" strokeWidth={1.5} />,
              },
            ]}
          />

          <div className="flex min-w-[200px] flex-1 items-center gap-1.5">
            <div className="min-w-0 flex-1">
              <Select
                aria-label="选择音频目标"
                disabled={isRunning}
                value={targetSelectValue}
                onChange={(e) => handleTargetSelectChange(e.target.value)}
                options={targetSelectOptions}
              />
            </div>
            <IconButton
              size="md"
              subtle
              aria-label="刷新音频进程与设备列表"
              title="刷新设备与进程列表"
              disabled={runtime.refreshingInventory}
              onClick={() => void runtime.refreshInventory()}
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${
                  runtime.refreshingInventory ? "animate-spin" : ""
                }`}
                strokeWidth={1.5}
              />
            </IconButton>
          </div>
        </div>

        {/* Bottom Row: Audio Level Micro-Bar + Status Badges + Overlay Sync + Primary Start/Stop */}
        <div className="flex flex-wrap items-center justify-between gap-2.5">
          {/* Left: Restrained real-time level micro-bar & degraded/capability badges */}
          <div className="flex min-w-[180px] flex-1 flex-wrap items-center gap-2.5">
            <LiveDot active={isRunning} />

            <AudioLevelMeter running={isRunning} />

            {runtime.audioStatus.degraded_from_process && (
              <Badge
                tone="warn"
                icon={<AlertTriangle className="h-3 w-3" strokeWidth={1.6} />}
              >
                整机回环（已降级）
              </Badge>
            )}

            {isRunning &&
              runtime.pendingPresetAudioMode &&
              runtime.pendingPresetAudioMode !== displayedSourceKind && (
                <Badge tone="neutral">
                  停止后切至：{getSourceKindLabel(runtime.pendingPresetAudioMode)}
                </Badge>
              )}

            {!runtime.audioStatus.degraded_from_process &&
              runtime.capabilities &&
              !runtime.capabilities.supports_process_loopback &&
              displayedSourceKind === "process_loopback" && (
                <Badge
                  tone="warn"
                  icon={<AlertTriangle className="h-3 w-3" strokeWidth={1.6} />}
                >
                  Build {runtime.capabilities.os_build} 不支持单应用回环
                </Badge>
              )}
          </div>

          {/* Right: Overlay controls with Kbd hints + Accent Start/Stop */}
          <div className="flex flex-wrap items-center gap-1.5">
            <Button
              size="sm"
              variant="secondary"
              active={overlayVisible}
              leftIcon={
                overlayVisible ? (
                  <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
                ) : (
                  <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
                )
              }
              onClick={onToggleOverlayVisible}
              title={`切换悬浮窗显隐（${config.shortcuts.toggle_overlay}）`}
            >
              <span>{overlayVisible ? "悬浮窗已开" : "显示悬浮窗"}</span>
              <Kbd className="hidden md:inline-flex">
                {config.shortcuts.toggle_overlay}
              </Kbd>
            </Button>

            <Button
              size="sm"
              variant="secondary"
              active={overlayLocked}
              leftIcon={
                overlayLocked ? (
                  <Lock className="h-3.5 w-3.5" strokeWidth={1.5} />
                ) : (
                  <Unlock className="h-3.5 w-3.5" strokeWidth={1.5} />
                )
              }
              onClick={onToggleOverlayLocked}
              title={`切换悬浮窗全穿透锁定（${config.shortcuts.toggle_click_through_lock}）`}
            >
              <span>{overlayLocked ? "已锁穿透" : "智能悬停"}</span>
              <Kbd className="hidden lg:inline-flex">
                {config.shortcuts.toggle_click_through_lock}
              </Kbd>
            </Button>

            {isRunning ? (
              <Button
                size="md"
                variant="danger"
                loading={runtime.captureBusy}
                leftIcon={<Square className="h-3.5 w-3.5" strokeWidth={1.6} />}
                onClick={() => void runtime.stopCapture()}
                title={`停止捕获（${config.shortcuts.toggle_capture}）`}
              >
                <span>停止捕获</span>
                <Kbd className="hidden sm:inline-flex">
                  {config.shortcuts.toggle_capture}
                </Kbd>
              </Button>
            ) : (
              <Button
                size="md"
                variant="primary"
                loading={runtime.captureBusy}
                leftIcon={<Play className="h-3.5 w-3.5" strokeWidth={1.6} />}
                onClick={() => void runtime.startCapture()}
                title={`开始实时字幕（${config.shortcuts.toggle_capture}）`}
              >
                <span>开始实时字幕</span>
                <Kbd className="hidden sm:inline-flex !border-[color-mix(in_srgb,var(--accent-on-solid)_28%,transparent)] !bg-[color-mix(in_srgb,var(--accent-on-solid)_12%,transparent)] !text-[var(--accent-on-solid)]">
                  {config.shortcuts.toggle_capture}
                </Kbd>
              </Button>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
