import { useEffect, useState } from "react";
import { Card as AstryxCard } from "@astryxdesign/core/Card";
import { Divider as AstryxDivider } from "@astryxdesign/core/Divider";
import {
  AlertTriangle,
  AppWindow,
  Languages,
  Mic,
  MonitorSpeaker,
  Play,
  RefreshCw,
  Square,
} from "lucide-react";
import {
  Badge,
  Button,
  IconButton,
  SegmentedTabs,
  Select,
} from "@/design-system";
import {
  type AppConfig,
  type AudioLevelEvent,
  type SubtitleDisplayMode,
  ipc,
} from "@/lib/ipc";
import {
  type AudioSourceKind,
  DEFAULT_DEVICE_OPTION,
  type WorkbenchRuntime,
  isTauriRuntime,
} from "../layout";
import { ProcessTargetPicker } from "./ProcessTargetPicker";

function getSourceKindLabel(kind: AudioSourceKind): string {
  switch (kind) {
    case "process_loopback":
      return "指定软件";
    case "system_device":
      return "电脑全部声音";
    case "microphone":
      return "麦克风";
  }
}

/**
 * Isolated real-time 48px audio level micro-bar so 18Hz `audio:level` events
 * never re-render MainApp or VirtualizedSubtitleList.
 */
function AudioLevelMicroBar({ running }: { running: boolean }) {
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

  const rmsPct = running
    ? Math.min(100, Math.round(Math.sqrt(level.rms) * 100))
    : 0;
  const peakPct = running ? Math.min(100, Math.round(level.peak * 100)) : 0;

  const barWeights = [0.55, 0.88, 1, 0.78, 0.52];

  return (
    <div
      aria-label={running ? "声音输入音量" : "声音输入待机"}
      title={
        running
          ? rmsPct > 2
            ? "已检测到声音输入"
            : "监听中，暂未检测到声音"
          : "开始字幕后显示实时声音电平"
      }
      className="flex h-5 w-7 shrink-0 items-center justify-center gap-[2.5px] px-0.5"
    >
      {barWeights.map((weight, idx) => {
        const barPct = running
          ? Math.max(
              18,
              Math.min(
                100,
                Math.round(
                  rmsPct * weight + (idx === 2 ? peakPct * 0.2 : 0),
                ),
              ),
            )
          : 22;
        return (
          <span
            key={idx}
            className={`w-[3px] rounded-full transition-[height,opacity] duration-[70ms] ${
              running
                ? "bg-[var(--accent-solid)] opacity-90"
                : "bg-[var(--border-strong)] opacity-45"
            }`}
            style={{ height: `${barPct}%` }}
          />
        );
      })}
    </div>
  );
}

export interface LiveControlDockProps {
  config: AppConfig;
  runtime: WorkbenchRuntime;
  onDisplayModeChange: (mode: SubtitleDisplayMode) => void;
}

export function LiveControlDock({
  config,
  runtime,
  onDisplayModeChange,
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
          label: `${runtime.audioStatus.target_label ?? getSourceKindLabel(activeMode.mode)}（停止后可切换）`,
        },
      ];
    }
    if (displayedSourceKind === "system_device") {
      return [
        { value: DEFAULT_DEVICE_OPTION, label: "默认扬声器 / 耳机" },
        ...runtime.outputDevices.map((dev) => ({
          value: dev.id,
          label: dev.is_default ? `${dev.name}（默认）` : dev.name,
        })),
      ];
    }
    return [
      { value: DEFAULT_DEVICE_OPTION, label: "默认麦克风" },
      ...runtime.inputDevices.map((dev) => ({
        value: dev.id,
        label: dev.is_default ? `${dev.name}（默认）` : dev.name,
      })),
    ];
  })();

  const targetSelectValue = activeMode
    ? "__active__"
    : displayedSourceKind === "system_device"
      ? runtime.selectedOutputId
      : runtime.selectedInputId;

  const handleTargetSelectChange = (value: string) => {
    if (isRunning) return;
    if (displayedSourceKind === "system_device") {
      runtime.setSelectedOutputId(value);
    } else if (displayedSourceKind === "microphone") {
      runtime.setSelectedInputId(value);
    }
  };

  const effectiveTranslationMode: SubtitleDisplayMode = config.translation
    .enabled
    ? config.overlay.display_mode === "original_only"
      ? "bilingual"
      : config.overlay.display_mode
    : "original_only";

  const hasStatusNotice =
    runtime.audioStatus.degraded_from_process ||
    (isRunning &&
      runtime.pendingPresetAudioMode &&
      runtime.pendingPresetAudioMode !== displayedSourceKind) ||
    (!runtime.audioStatus.degraded_from_process &&
      runtime.capabilities &&
      !runtime.capabilities.supports_process_loopback &&
      displayedSourceKind === "process_loopback");

  const sourceLeadingIcon =
    displayedSourceKind === "system_device" ? (
      <MonitorSpeaker
        className="h-4 w-4 text-[var(--text-muted)]"
        strokeWidth={1.6}
      />
    ) : (
      <Mic className="h-4 w-4 text-[var(--text-muted)]" strokeWidth={1.6} />
    );

  return (
    <div className="shrink-0 px-4 pb-4 pt-2">
      <div className="mx-auto flex w-full max-w-4xl flex-col gap-2">
        {hasStatusNotice && (
          <div className="flex flex-wrap items-center gap-2 px-1">
            {runtime.audioStatus.degraded_from_process && (
              <Badge
                tone="warn"
                icon={<AlertTriangle className="h-3 w-3" strokeWidth={1.6} />}
              >
                当前已改为捕获电脑全部声音
              </Badge>
            )}

            {isRunning &&
              runtime.pendingPresetAudioMode &&
              runtime.pendingPresetAudioMode !== displayedSourceKind && (
                <Badge tone="neutral">
                  停止后将切至：{getSourceKindLabel(runtime.pendingPresetAudioMode)}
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
                  当前 Windows 版本不支持仅捕获单个软件，启动时可一键改为捕获电脑全部声音
                </Badge>
              )}
          </div>
        )}

        {/* Single-row primary consumer control dock */}
        <AstryxCard
          className="kl-astryx-dock flex flex-wrap items-center gap-2.5 !rounded-[16px] lg:flex-nowrap"
        >
          {/* 1. Sound source selector + target slot (pre-spaced 18px icon slot for Stage 4) + 48px level bar */}
          <div className="flex min-w-0 flex-1 items-center gap-1.5">
            <SegmentedTabs<AudioSourceKind>
              aria-label="声音来源"
              variant="control"
              disabled={isRunning}
              value={displayedSourceKind}
              onChange={runtime.setSourceKind}
              className="shrink-0"
              items={[
                {
                  value: "process_loopback",
                  label: "指定软件",
                  icon: (
                    <AppWindow
                      className="h-3.5 w-3.5 text-sky-500 dark:text-sky-400"
                      strokeWidth={1.7}
                    />
                  ),
                },
                {
                  value: "system_device",
                  label: "电脑声音",
                  icon: (
                    <MonitorSpeaker
                      className="h-3.5 w-3.5 text-indigo-500 dark:text-indigo-400"
                      strokeWidth={1.7}
                    />
                  ),
                },
                {
                  value: "microphone",
                  label: "麦克风",
                  icon: (
                    <Mic
                      className="h-3.5 w-3.5 text-rose-500 dark:text-rose-400"
                      strokeWidth={1.7}
                    />
                  ),
                },
              ]}
            />

            {displayedSourceKind === "process_loopback" ? (
              <ProcessTargetPicker
                processes={runtime.processes}
                value={runtime.selectedPid}
                disabled={isRunning}
                activeMode={activeMode}
                targetLabel={runtime.audioStatus.target_label}
                onChange={runtime.setSelectedPid}
              />
            ) : (
              <div className="relative flex min-w-[140px] flex-1 items-center">
                <span
                  aria-hidden="true"
                  className="pointer-events-none absolute left-2.5 z-10 flex h-[18px] w-[18px] items-center justify-center"
                >
                  {sourceLeadingIcon}
                </span>
                <div className="min-w-0 flex-1">
                  <Select
                    aria-label="选择具体声音来源"
                    disabled={isRunning}
                    value={targetSelectValue}
                    onChange={(e) => handleTargetSelectChange(e.target.value)}
                    options={targetSelectOptions}
                    className="!pl-8"
                  />
                </div>
              </div>
            )}

            <IconButton
              size="md"
              subtle
              aria-label="刷新软件与声音设备列表"
              title="刷新列表"
              disabled={runtime.refreshingInventory}
              onClick={() => void runtime.refreshInventory()}
              className="shrink-0"
            >
              <RefreshCw
                className={`h-3.5 w-3.5 ${
                  runtime.refreshingInventory ? "animate-spin" : ""
                }`}
                strokeWidth={1.5}
              />
            </IconButton>

            <AudioLevelMicroBar running={isRunning} />
          </div>

          <AstryxDivider
            orientation="vertical"
            variant="subtle"
            className="hidden !h-5 shrink-0 lg:block"
          />

          {/* 2. Prominent Subtitle Translation Mode (Original / Bilingual / Translated) */}
          <div className="flex shrink-0 items-center gap-1.5">
            <span
              className="hidden items-center gap-1 text-[11.5px] font-medium text-[var(--text-secondary)] xl:inline-flex"
              title="一键开启或关闭双语实时翻译（同步至悬浮窗）"
            >
              <Languages className="h-3.5 w-3.5 text-[var(--accent-text)]" strokeWidth={1.6} />
              <span>字幕翻译</span>
            </span>
            <SegmentedTabs<SubtitleDisplayMode>
              aria-label="字幕翻译模式"
              variant="control"
              value={effectiveTranslationMode}
              onChange={onDisplayModeChange}
              items={[
                { value: "original_only", label: "原文" },
                { value: "bilingual", label: "双语" },
                { value: "translated_only", label: "译文" },
              ]}
            />
          </div>

          {/* 3. Primary Start / Stop Action */}
          <div className="shrink-0">
            {isRunning ? (
              <Button
                size="md"
                variant="danger"
                loading={runtime.captureBusy}
                leftIcon={<Square className="h-3.5 w-3.5" strokeWidth={1.7} />}
                onClick={() => void runtime.stopCapture()}
                title={`停止字幕（快捷键 ${config.shortcuts.toggle_capture}）`}
              >
                停止字幕
              </Button>
            ) : (
              <Button
                size="md"
                variant="primary"
                loading={runtime.captureBusy}
                leftIcon={<Play className="h-3.5 w-3.5" strokeWidth={1.7} />}
                onClick={() => void runtime.startCapture()}
                title={`开始实时字幕（快捷键 ${config.shortcuts.toggle_capture}）`}
              >
                开始字幕
              </Button>
            )}
          </div>
        </AstryxCard>
      </div>
    </div>
  );
}
