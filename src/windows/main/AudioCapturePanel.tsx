import { useCallback, useEffect, useRef, useState } from "react";
import {
  AlertTriangle,
  AppWindow,
  Mic,
  MonitorSpeaker,
  RefreshCw,
  Square,
  Play,
} from "lucide-react";
import {
  Badge,
  Button,
  Dialog,
  IconButton,
  LiveDot,
  RubyText,
  SegmentedTabs,
  Select,
  Switch,
} from "@/design-system";
import {
  type AsrConnectionStatusEvent,
  type AudioCaptureCapabilities,
  type AudioInputDevice,
  type AudioLevelEvent,
  type AudioOutputDevice,
  type AudioProcessSession,
  type AudioRuntimeStatus,
  type AudioSourceMode,
  type SubtitleEvent,
  ipc,
  parseAppError,
} from "@/lib/ipc";

type SourceTab = "process_loopback" | "system_device" | "microphone";

interface AudioCapturePanelProps {
  onNotice: (status: string | null, error?: string | null) => void;
}

const DEFAULT_OPTION = "__default__";

export function AudioCapturePanel({ onNotice }: AudioCapturePanelProps) {
  const [capabilities, setCapabilities] =
    useState<AudioCaptureCapabilities | null>(null);
  const [outputDevices, setOutputDevices] = useState<AudioOutputDevice[]>([]);
  const [inputDevices, setInputDevices] = useState<AudioInputDevice[]>([]);
  const [processes, setProcesses] = useState<AudioProcessSession[]>([]);
  const [status, setStatus] = useState<AudioRuntimeStatus>({
    running: false,
    active_mode: null,
    degraded_from_process: false,
    target_label: null,
    rms_level: 0,
  });
  const [level, setLevel] = useState<AudioLevelEvent>({ rms: 0, peak: 0 });

  const [sourceTab, setSourceTab] = useState<SourceTab>("process_loopback");
  const [selectedOutputId, setSelectedOutputId] = useState(DEFAULT_OPTION);
  const [selectedInputId, setSelectedInputId] = useState(DEFAULT_OPTION);
  const [selectedPid, setSelectedPid] = useState("");
  const [refreshing, setRefreshing] = useState(false);
  const [busy, setBusy] = useState(false);
  const [linkAsr, setLinkAsr] = useState(true);
  const [asrStatus, setAsrStatus] = useState<AsrConnectionStatusEvent | null>(
    null,
  );
  const [latestSubtitle, setLatestSubtitle] = useState<SubtitleEvent | null>(
    null,
  );

  const [fallbackDialog, setFallbackDialog] = useState<{
    open: boolean;
    reason: string;
    notice: string;
  }>({ open: false, reason: "", notice: "" });

  // Monotonic sequence bumped on every real-time `audio:status` event so late invoke
  // responses or initial snapshots never overwrite fresher lifecycle transitions.
  const statusEventSeqRef = useRef(0);

  const refreshInventory = useCallback(async () => {
    if (typeof window !== "undefined" && !("__TAURI_INTERNALS__" in window)) {
      return;
    }
    setRefreshing(true);
    try {
      const [caps, outputs, inputs, procs] = await Promise.all([
        ipc.audioGetCapabilities(),
        ipc.audioListDevices(),
        ipc.audioListInputDevices(),
        ipc.audioListProcesses(),
      ]);
      setCapabilities(caps);
      setOutputDevices(outputs);
      setInputDevices(inputs);
      setProcesses(procs);

      const firstProc = procs[0];
      if (firstProc) {
        setSelectedPid((prev) =>
          prev && procs.some((p) => String(p.pid) === prev)
            ? prev
            : String(firstProc.pid),
        );
      } else {
        setSelectedPid("");
      }
    } catch (err) {
      const parsed = parseAppError(err);
      onNotice(null, parsed.message);
    } finally {
      setRefreshing(false);
    }
  }, [onNotice]);

  useEffect(() => {
    void refreshInventory();
    if (typeof window !== "undefined" && !("__TAURI_INTERNALS__" in window)) {
      return;
    }

    let disposed = false;
    const unlistenLevel = ipc
      .onAudioLevel((ev) => setLevel(ev))
      .catch(() => () => {});
    const unlistenStatus = ipc
      .onAudioStatus((next) => {
        statusEventSeqRef.current += 1;
        setStatus(next);
        if (!next.running) {
          setLevel({ rms: 0, peak: 0 });
        }
      })
      .catch(() => () => {});
    const unlistenAsr = ipc
      .onAsrConnectionStatus((ev) => setAsrStatus(ev))
      .catch(() => () => {});
    const unlistenSubtitle = ipc
      .onSubtitleUpdate((ev) => setLatestSubtitle(ev))
      .catch(() => () => {});

    const seqBeforeInitial = statusEventSeqRef.current;
    void ipc
      .audioGetStatus()
      .then((initial) => {
        if (!disposed && statusEventSeqRef.current === seqBeforeInitial) {
          setStatus(initial);
        }
      })
      .catch(() => {});

    return () => {
      disposed = true;
      void unlistenLevel.then((fn) => fn());
      void unlistenStatus.then((fn) => fn());
      void unlistenAsr.then((fn) => fn());
      void unlistenSubtitle.then((fn) => fn());
    };
  }, [refreshInventory]);

  const buildSelectedSource = (): AudioSourceMode | null => {
    if (sourceTab === "system_device") {
      return {
        mode: "system_device",
        device_id: selectedOutputId === DEFAULT_OPTION ? null : selectedOutputId,
      };
    }
    if (sourceTab === "microphone") {
      return {
        mode: "microphone",
        device_id: selectedInputId === DEFAULT_OPTION ? null : selectedInputId,
      };
    }
    const pid = Number.parseInt(selectedPid, 10);
    if (!Number.isFinite(pid) || pid <= 0) {
      return null;
    }
    return { mode: "process_loopback", pid };
  };

  const handleStart = async () => {
    const source = buildSelectedSource();
    if (!source) {
      onNotice(null, "请先选择一个活跃的音频进程，或切换为整机回环 / 麦克风");
      return;
    }
    setBusy(true);
    const seqBefore = statusEventSeqRef.current;
    try {
      const next = await ipc.audioStartCapture(source, false);
      if (statusEventSeqRef.current === seqBefore) {
        setStatus(next);
      }
      if (linkAsr) {
        try {
          const provider = await ipc.asrStart();
          onNotice(
            `已启动音频捕获与实时识别（${provider}）：${next.target_label ?? source.mode}`,
          );
        } catch (asrErr) {
          const parsedAsr = parseAppError(asrErr);
          onNotice(
            `音频捕获已启动，ASR 未启动：${parsedAsr.message}`,
          );
        }
      } else {
        onNotice(`音频捕获已启动：${next.target_label ?? source.mode}`);
      }
    } catch (err) {
      const parsed = parseAppError(err);
      if (
        parsed.code === "PROCESS_LOOPBACK_UNSUPPORTED" ||
        parsed.code === "PROCESS_LOOPBACK_FAILED"
      ) {
        setFallbackDialog({
          open: true,
          reason: parsed.message,
          notice:
            parsed.fallback_notice ??
            "确认后将降级为「整机系统音频回环」，捕获范围将扩展为所选输出设备的全部系统音频。",
        });
      } else {
        onNotice(null, parsed.message);
      }
    } finally {
      setBusy(false);
    }
  };

  const handleConfirmDegradeToSystem = async () => {
    setFallbackDialog((prev) => ({ ...prev, open: false }));
    setBusy(true);
    const seqBefore = statusEventSeqRef.current;
    try {
      const source: AudioSourceMode = {
        mode: "system_device",
        device_id: selectedOutputId === DEFAULT_OPTION ? null : selectedOutputId,
      };
      const next = await ipc.audioStartCapture(source, true);
      setSourceTab("system_device");
      if (statusEventSeqRef.current === seqBefore) {
        setStatus(next);
      }
      if (linkAsr) {
        try {
          await ipc.asrStart();
        } catch {
          // Audio capture remains active even if ASR model is not yet downloaded.
        }
      }
      onNotice(`已按确认降级至整机系统回环：${next.target_label ?? "默认输出设备"}`);
    } catch (err) {
      const parsed = parseAppError(err);
      onNotice(null, parsed.message);
    } finally {
      setBusy(false);
    }
  };

  const handleStop = async () => {
    setBusy(true);
    const seqBefore = statusEventSeqRef.current;
    try {
      await ipc.asrStop().catch(() => {});
      const next = await ipc.audioStopCapture();
      if (statusEventSeqRef.current === seqBefore) {
        setStatus(next);
      }
      setLevel({ rms: 0, peak: 0 });
      onNotice("音频捕获与识别已停止");
    } catch (err) {
      const parsed = parseAppError(err);
      onNotice(null, parsed.message);
    } finally {
      setBusy(false);
    }
  };

  const rmsPct = Math.min(100, Math.round(Math.sqrt(level.rms) * 100));
  const peakPct = Math.min(100, Math.round(level.peak * 100));

  const activeModeLabel = (() => {
    if (!status.running || !status.active_mode) return "未捕获";
    switch (status.active_mode.mode) {
      case "process_loopback":
        return `单应用回环 · PID ${status.active_mode.pid}`;
      case "system_device":
        return status.degraded_from_process
          ? "整机系统回环（已降级）"
          : "整机系统回环";
      case "microphone":
        return "麦克风输入";
    }
  })();

  return (
    <section className="flex flex-col gap-4">
      <div className="flex flex-col gap-4 rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-4">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex items-center gap-2">
            <h2 className="text-sm font-semibold">WASAPI 三源音频捕获</h2>
            <Badge
              tone={
                capabilities?.supports_process_loopback ? "live" : "warn"
              }
            >
              {capabilities
                ? `Build ${capabilities.os_build} · ${
                    capabilities.supports_process_loopback
                      ? "支持单应用回环"
                      : "需降级至整机回环"
                  }`
                : "等待系统探测"}
            </Badge>
          </div>
          <IconButton
            aria-label="刷新音频设备与进程列表"
            size="sm"
            subtle
            disabled={refreshing}
            onClick={() => void refreshInventory()}
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${refreshing ? "animate-spin" : ""}`}
              strokeWidth={1.5}
            />
          </IconButton>
        </div>

        {capabilities?.fallback_notice && (
          <div className="flex items-start gap-2 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-3 py-2 text-xs text-[var(--text-secondary)]">
            <AlertTriangle
              className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--accent-text)]"
              strokeWidth={1.6}
            />
            <span>{capabilities.fallback_notice}</span>
          </div>
        )}

        <div className="flex flex-wrap items-center justify-between gap-3">
          <SegmentedTabs<SourceTab>
            aria-label="音频捕获源模式"
            variant="control"
            value={sourceTab}
            onChange={setSourceTab}
            items={[
              {
                value: "process_loopback",
                label: "单应用进程",
                icon: <AppWindow className="h-3.5 w-3.5" strokeWidth={1.5} />,
                badge: processes.length,
              },
              {
                value: "system_device",
                label: "整机回环",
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

          <div className="flex items-center gap-3">
            <Switch
              checked={linkAsr}
              onChange={setLinkAsr}
              label="联动 ASR → 悬浮字幕"
            />
            {status.running ? (
              <Button
                variant="danger"
                size="sm"
                loading={busy}
                leftIcon={<Square className="h-3.5 w-3.5" strokeWidth={1.6} />}
                onClick={() => void handleStop()}
              >
                停止捕获
              </Button>
            ) : (
              <Button
                variant="primary"
                size="sm"
                loading={busy}
                leftIcon={<Play className="h-3.5 w-3.5" strokeWidth={1.6} />}
                onClick={() => void handleStart()}
              >
                开始捕获
              </Button>
            )}
          </div>
        </div>

        {sourceTab === "process_loopback" && (
          <Select
            label="目标发声应用进程（已过滤 KotobaLive 自身）"
            value={selectedPid}
            onChange={(e) => setSelectedPid(e.target.value)}
            options={
              processes.length > 0
                ? processes.map((proc) => ({
                    value: String(proc.pid),
                    label: `${proc.is_active ? "● " : "○ "}${proc.display_name} — ${proc.process_name} (PID ${proc.pid})`,
                  }))
                : [{ value: "", label: "当前未检测到发声应用进程（点击右上角刷新）" }]
            }
          />
        )}

        {sourceTab === "system_device" && (
          <Select
            label="系统音频输出设备（Loopback）"
            value={selectedOutputId}
            onChange={(e) => setSelectedOutputId(e.target.value)}
            options={[
              { value: DEFAULT_OPTION, label: "跟随系统默认输出设备" },
              ...outputDevices.map((dev) => ({
                value: dev.id,
                label: dev.is_default ? `${dev.name}（默认）` : dev.name,
              })),
            ]}
          />
        )}

        {sourceTab === "microphone" && (
          <Select
            label="音频输入设备（麦克风）"
            value={selectedInputId}
            onChange={(e) => setSelectedInputId(e.target.value)}
            options={[
              { value: DEFAULT_OPTION, label: "跟随系统默认麦克风" },
              ...inputDevices.map((dev) => ({
                value: dev.id,
                label: dev.is_default ? `${dev.name}（默认）` : dev.name,
              })),
            ]}
          />
        )}

        <div className="flex flex-col gap-2 border-t border-[var(--border-subtle)] pt-3">
          <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
            <div className="flex items-center gap-2">
              <LiveDot active={status.running} />
              <Badge
                tone={
                  status.degraded_from_process
                    ? "warn"
                    : status.running
                      ? "accent"
                      : "neutral"
                }
              >
                {activeModeLabel}
              </Badge>
              {status.target_label && (
                <span className="truncate text-[var(--text-secondary)]">
                  {status.target_label}
                </span>
              )}
            </div>
            <span className="kl-tabular text-[11.5px] text-[var(--text-secondary)]">
              16kHz Mono · RMS {(level.rms * 100).toFixed(1)}% · Peak{" "}
              {(level.peak * 100).toFixed(1)}%
            </span>
          </div>

          <div
            aria-label="实时音频电平"
            className="relative h-2 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]"
          >
            <div
              className="h-full rounded-full bg-[var(--accent-solid)] transition-[width] duration-[50ms]"
              style={{ width: `${rmsPct}%` }}
            />
            {peakPct > 0 && (
              <div
                className="absolute top-0 h-full w-0.5 bg-[var(--text-primary)] opacity-60"
                style={{ left: `${Math.min(99, peakPct)}%` }}
              />
            )}
          </div>

          {(asrStatus || latestSubtitle) && (
            <div className="mt-1 flex flex-col gap-1 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-window)] px-3 py-2 text-xs">
              <div className="flex items-center justify-between gap-2">
                <span className="text-[var(--text-secondary)]">
                  实时字幕管线（ASR → Lindera → Overlay）
                </span>
                {asrStatus && (
                  <Badge
                    tone={
                      asrStatus.state === "connected"
                        ? "live"
                        : asrStatus.state === "error"
                          ? "danger"
                          : "neutral"
                    }
                  >
                    {asrStatus.provider} · {asrStatus.state}
                  </Badge>
                )}
              </div>
              {latestSubtitle ? (
                <div className="text-sm font-medium text-[var(--text-primary)]">
                  <RubyText tokens={latestSubtitle.tokens} showFurigana />
                </div>
              ) : (
                <span className="text-[var(--text-muted)]">
                  等待实时语音输入…
                </span>
              )}
            </div>
          )}
        </div>
      </div>

      <Dialog
        open={fallbackDialog.open}
        onClose={() => setFallbackDialog((prev) => ({ ...prev, open: false }))}
        title="无法启用单应用进程回环"
        description={fallbackDialog.reason}
        footer={
          <>
            <Button
              variant="ghost"
              onClick={() =>
                setFallbackDialog((prev) => ({ ...prev, open: false }))
              }
            >
              保持不捕获
            </Button>
            <Button
              variant="primary"
              onClick={() => void handleConfirmDegradeToSystem()}
            >
              确认降级至整机回环
            </Button>
          </>
        }
      >
        <p className="text-xs leading-relaxed text-[var(--text-secondary)]">
          {fallbackDialog.notice}
        </p>
      </Dialog>
    </section>
  );
}
