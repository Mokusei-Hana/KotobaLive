import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import {
  AppWindow,
  ChevronUp,
  MonitorOff,
  MonitorPlay,
  Pause,
  Play,
} from "lucide-react";
import { Badge, Button, IconButton, LiveDot } from "@/design-system";
import { type WindowPreviewStatus, ipc } from "@/lib/ipc";
import { isTauriRuntime } from "../layout";

export interface TargetWindowPreviewProps {
  open: boolean;
  isProcessMode: boolean;
  targetPid: number | null;
  targetHwnd?: number | null;
  targetName: string | null;
  onClose: () => void;
  onSwitchToProcessMode?: () => void;
}

type PreviewFps = 10 | 15;

interface PreviewMeta {
  status: WindowPreviewStatus | "idle" | "browser_preview";
  title: string;
  width: number;
  height: number;
}

const PREVIEW_MAX_WIDTH = 480;

export function TargetWindowPreview({
  open,
  isProcessMode,
  targetPid,
  targetHwnd = null,
  targetName,
  onClose,
  onSwitchToProcessMode,
}: TargetWindowPreviewProps) {
  const canvasRef = useRef<HTMLCanvasElement | null>(null);
  const imageDataRef = useRef<ImageData | null>(null);

  const [paused, setPaused] = useState(false);
  const [fps, setFps] = useState<PreviewFps>(10);
  const [windowHidden, setWindowHidden] = useState<boolean>(() =>
    typeof document !== "undefined" ? document.hidden : false,
  );
  const [windowMinimized, setWindowMinimized] = useState(false);
  const [meta, setMeta] = useState<PreviewMeta>({
    status: "idle",
    title: "",
    width: 0,
    height: 0,
  });

  // Pause automatically when document becomes hidden (minimized to tray / occluded tab).
  useEffect(() => {
    if (!open) return;
    const handleVisibility = () => {
      setWindowHidden(document.hidden);
    };
    document.addEventListener("visibilitychange", handleVisibility);
    handleVisibility();
    return () => {
      document.removeEventListener("visibilitychange", handleVisibility);
    };
  }, [open]);

  // Pause automatically when the native Tauri main window is minimized.
  useEffect(() => {
    if (!open || !isTauriRuntime()) return;
    let disposed = false;
    const win = getCurrentWindow();

    const syncMinimized = async () => {
      try {
        const minimized = await win.isMinimized();
        if (!disposed) {
          setWindowMinimized(minimized);
        }
      } catch {
        // Ignore if window capability is unavailable.
      }
    };

    void syncMinimized();
    const unlistenResize = win
      .onResized(() => {
        void syncMinimized();
      })
      .catch(() => () => {});
    const unlistenFocus = win
      .onFocusChanged(() => {
        void syncMinimized();
      })
      .catch(() => () => {});

    return () => {
      disposed = true;
      void unlistenResize.then((fn) => fn());
      void unlistenFocus.then((fn) => fn());
    };
  }, [open]);

  const clearCanvas = useCallback(() => {
    const canvas = canvasRef.current;
    if (canvas) {
      if (canvas.width > 0 && canvas.height > 0) {
        const ctx = canvas.getContext("2d", { alpha: false });
        ctx?.clearRect(0, 0, canvas.width, canvas.height);
      }
      canvas.width = 0;
      canvas.height = 0;
    }
    imageDataRef.current = null;
  }, []);

  // Reset metadata to idle and wipe canvas whenever the preview target changes
  // (retaining a frozen paused frame only while staying on the same target).
  useLayoutEffect(() => {
    clearCanvas();
    setMeta((prev) =>
      prev.status === "idle" &&
      prev.title === "" &&
      prev.width === 0 &&
      prev.height === 0
        ? prev
        : { status: "idle", title: "", width: 0, height: 0 },
    );
  }, [clearCanvas, targetPid, targetHwnd]);

  const drawFrame = useCallback(
    (width: number, height: number, rgba: Uint8ClampedArray) => {
      const canvas = canvasRef.current;
      if (!canvas) return;
      if (canvas.width !== width || canvas.height !== height) {
        canvas.width = width;
        canvas.height = height;
        imageDataRef.current = null;
      }
      const ctx = canvas.getContext("2d", { alpha: false });
      if (!ctx) return;

      let imgData = imageDataRef.current;
      if (!imgData || imgData.width !== width || imgData.height !== height) {
        imgData = ctx.createImageData(width, height);
        imageDataRef.current = imgData;
      }
      imgData.data.set(rgba);
      ctx.putImageData(imgData, 0, 0);
    },
    [],
  );

  const isCaptureActive =
    open &&
    isProcessMode &&
    targetPid !== null &&
    targetPid > 0 &&
    !paused &&
    !windowHidden &&
    !windowMinimized;

  // Low-overhead sequential capture loop (no overlapping IPC calls, zero per-frame React renders).
  useEffect(() => {
    if (!open || !isProcessMode) return;

    if (!targetPid || targetPid <= 0) {
      setMeta({ status: "not_found", title: "", width: 0, height: 0 });
      return;
    }

    if (!isTauriRuntime()) {
      setMeta({
        status: "browser_preview",
        title: targetName ?? "浏览器预览模式",
        width: 480,
        height: 270,
      });
      return;
    }

    if (!isCaptureActive) {
      return;
    }

    let cancelled = false;
    let timerId: number | null = null;
    const intervalMs = Math.round(1000 / fps);

    const scheduleNext = (delayMs: number) => {
      if (cancelled) return;
      timerId = window.setTimeout(() => {
        void captureOnce();
      }, delayMs);
    };

    const captureOnce = async () => {
      if (cancelled) return;
      const startedAt = performance.now();
      try {
        const frame = await ipc.previewCaptureWindow(
          targetPid,
          PREVIEW_MAX_WIDTH,
          targetHwnd,
        );
        if (cancelled) return;

        if (frame.status === "ok" && frame.rgba && frame.width > 0 && frame.height > 0) {
          drawFrame(frame.width, frame.height, frame.rgba);
        }

        // Only update React state when status/title/dimensions actually change.
        setMeta((prev) => {
          if (
            prev.status === frame.status &&
            prev.title === frame.title &&
            prev.width === frame.width &&
            prev.height === frame.height
          ) {
            return prev;
          }
          return {
            status: frame.status,
            title: frame.title,
            width: frame.width,
            height: frame.height,
          };
        });

        const elapsed = performance.now() - startedAt;
        // Back off gently when target window is minimized or not found to save CPU.
        const nextDelay =
          frame.status === "ok"
            ? Math.max(16, Math.round(intervalMs - elapsed))
            : 500;
        scheduleNext(nextDelay);
      } catch {
        if (cancelled) return;
        setMeta((prev) =>
          prev.status === "capture_failed"
            ? prev
            : { status: "capture_failed", title: prev.title, width: 0, height: 0 },
        );
        scheduleNext(600);
      }
    };

    void captureOnce();

    return () => {
      cancelled = true;
      if (timerId !== null) {
        window.clearTimeout(timerId);
      }
    };
  }, [drawFrame, fps, isCaptureActive, isProcessMode, open, targetHwnd, targetName, targetPid]);

  if (!open) return null;

  // Graceful notice when switched to System Device or Microphone mode.
  if (!isProcessMode) {
    return (
      <div className="mx-auto w-full max-w-4xl shrink-0 px-5 pt-2.5">
        <div className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3.5 py-2.5 text-xs">
          <div className="flex min-w-0 items-center gap-2 text-[var(--text-secondary)]">
            <MonitorOff
              className="h-3.5 w-3.5 shrink-0 text-[var(--text-muted)]"
              strokeWidth={1.5}
            />
            <span>目标窗口画面预览仅在「指定应用」单应用捕获模式下可用。</span>
          </div>
          <div className="flex shrink-0 items-center gap-1.5">
            {onSwitchToProcessMode && (
              <Button
                size="sm"
                variant="secondary"
                leftIcon={<AppWindow className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={onSwitchToProcessMode}
              >
                切至指定应用
              </Button>
            )}
            <IconButton
              size="sm"
              aria-label="收起画面预览"
              title="收起画面预览"
              onClick={onClose}
            >
              <ChevronUp className="h-3.5 w-3.5" strokeWidth={1.5} />
            </IconButton>
          </div>
        </div>
      </div>
    );
  }

  const displayTitle = meta.title || targetName || "未选择目标应用";
  const isLiveRendering = isCaptureActive && meta.status === "ok";
  const statusText = (() => {
    if (paused) return "预览已暂停";
    if (windowHidden || windowMinimized) return "窗口最小化 · 已自动暂停采集";
    switch (meta.status) {
      case "ok":
        return `${meta.width}×${meta.height} · ${fps}fps`;
      case "minimized":
        return "目标窗口已最小化，还原后自动恢复预览";
      case "not_found":
        return targetPid
          ? "未找到该进程的可见主窗口（可能已关闭或为后台无窗进程）"
          : "请在下方选择要捕获的目标应用";
      case "browser_preview":
        return "浏览器预览模式（桌面端实时捕获窗口画面）";
      case "unsupported":
        return "当前系统平台暂不支持窗口画面预览";
      case "capture_failed":
        return "暂时无法捕获该窗口画面（可能受硬件保护或权限限制）";
      default:
        return "正在连接目标窗口画面…";
    }
  })();

  return (
    <div className="mx-auto w-full max-w-4xl shrink-0 px-5 pt-2.5">
      <div className="flex flex-col gap-2.5 rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-2.5 sm:flex-row sm:items-stretch">
        {/* Compact 16:9 Canvas Viewport */}
        <div className="relative flex aspect-video h-[132px] shrink-0 items-center justify-center overflow-hidden rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[#0c0e14] sm:h-[144px]">
          <canvas
            ref={canvasRef}
            className={`h-full w-full object-contain transition-opacity duration-150 ${
              meta.status === "ok" ? "opacity-100" : "opacity-0"
            }`}
          />

          {meta.status !== "ok" && (
            <div className="absolute inset-0 flex flex-col items-center justify-center gap-1.5 px-4 text-center text-[11.5px] text-[#98A0BA]">
              <MonitorPlay className="h-4 w-4 opacity-75" strokeWidth={1.5} />
              <span className="line-clamp-2 leading-snug">{statusText}</span>
            </div>
          )}

          {paused && meta.status === "ok" && (
            <div className="absolute inset-0 flex items-center justify-center bg-black/45 text-[11.5px] font-medium text-white">
              已暂停预览
            </div>
          )}
        </div>

        {/* Right Compact Metadata & Low-Overhead Controls */}
        <div className="flex min-w-0 flex-1 flex-col justify-between gap-2 py-0.5">
          <div className="flex items-start justify-between gap-2">
            <div className="min-w-0">
              <div className="flex items-center gap-1.5">
                <LiveDot active={isLiveRendering} />
                <span className="truncate text-xs font-semibold text-[var(--text-primary)]">
                  {displayTitle}
                </span>
              </div>
              <p className="kl-tabular mt-0.5 truncate text-[11.5px] text-[var(--text-muted)]">
                {statusText}
                {targetPid ? ` · PID ${targetPid}` : ""}
              </p>
            </div>

            <IconButton
              size="sm"
              aria-label="收起画面预览"
              title="收起画面预览（同时停止采集）"
              onClick={onClose}
            >
              <ChevronUp className="h-3.5 w-3.5" strokeWidth={1.5} />
            </IconButton>
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-subtle)] pt-2">
            <div className="flex items-center gap-1.5">
              <Badge tone={isLiveRendering ? "live" : "neutral"}>
                低开销预览
              </Badge>
              <div
                role="group"
                aria-label="预览帧率上限"
                className="inline-flex items-center rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] p-0.5"
              >
                {([10, 15] as const).map((rate) => {
                  const active = fps === rate;
                  return (
                    <button
                      key={rate}
                      type="button"
                      aria-pressed={active}
                      onClick={() => setFps(rate)}
                      className={`kl-tabular rounded-[6px] px-1.5 py-0.5 text-[11px] transition-colors duration-[130ms] cursor-pointer ${
                        active
                          ? "bg-[var(--bg-surface)] font-medium text-[var(--accent-text)] shadow-xs"
                          : "text-[var(--text-muted)] hover:text-[var(--text-primary)]"
                      }`}
                    >
                      {rate}fps
                    </button>
                  );
                })}
              </div>
            </div>

            <Button
              size="sm"
              variant="secondary"
              leftIcon={
                paused ? (
                  <Play className="h-3 w-3" strokeWidth={1.6} />
                ) : (
                  <Pause className="h-3 w-3" strokeWidth={1.6} />
                )
              }
              onClick={() => setPaused((v) => !v)}
            >
              {paused ? "恢复预览" : "暂停"}
            </Button>
          </div>
        </div>
      </div>
    </div>
  );
}
