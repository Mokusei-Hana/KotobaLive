import { useCallback, useEffect, useRef, useState } from "react";
import {
  AppWindow,
  Check,
  EyeOff,
  Magnet,
  PictureInPicture2,
  RefreshCw,
  RotateCcw,
  Unlink,
} from "lucide-react";
import { Badge, Button, IconButton, Popover } from "@/design-system";
import {
  type AnchorPlacement,
  type OverlayAnchorCandidate,
  type OverlayAnchorState,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { isTauriRuntime } from "../layout";

const DEFAULT_ANCHOR_STATE: OverlayAnchorState = {
  state_rev: 0,
  generation: 0,
  active: false,
  status: "unbound",
  hwnd: null,
  pid: null,
  process_name: null,
  title: null,
  is_pip: false,
  placement: "bottom_inside",
  sync_width: true,
  hide_when_occluded: true,
  offset_x: 0,
  offset_y: 0,
  auto_hidden: false,
};

const PLACEMENT_OPTIONS: readonly {
  value: AnchorPlacement;
  label: string;
  hint: string;
}[] = [
  { value: "bottom_inside", label: "窗内下沿", hint: "贴在视频窗口底部内侧（适合大窗/全屏）" },
  { value: "bottom_outside", label: "窗外下方", hint: "紧贴在窗口正下方，靠底边时自动翻至上方（适合画中画小窗）" },
  { value: "top_inside", label: "窗内上沿", hint: "贴在窗口顶部内侧（避开底部进度条或硬字幕）" },
];

export interface OverlayAnchorPopoverProps {
  /** Optional HWND & PID of the currently selected audio capture target for 1-click convenience (decoupled). */
  audioTargetHwnd?: number | null;
  audioTargetPid?: number | null;
  audioTargetName?: string | null;
}

function formatStatusLabel(state: OverlayAnchorState): string | null {
  if (!state.active) {
    return state.status === "target_closed" ? "上次吸附窗口已关闭" : null;
  }
  switch (state.status) {
    case "following":
      return "跟随中";
    case "target_minimized":
      return "目标已最小化，字幕已隐藏";
    case "target_occluded":
      return "目标已被遮挡，字幕已隐藏";
    case "target_hidden":
      return "目标不可见，字幕已隐藏";
    default:
      return null;
  }
}

function shortAnchorLabel(state: OverlayAnchorState): string {
  if (state.is_pip) {
    return "画中画";
  }
  const raw = state.title?.trim() || state.process_name?.trim() || "已吸附";
  return raw.length > 12 ? `${raw.slice(0, 12)}…` : raw;
}

export function OverlayAnchorPopover({
  audioTargetHwnd = null,
  audioTargetPid = null,
  audioTargetName = null,
}: OverlayAnchorPopoverProps) {
  const [open, setOpen] = useState(false);
  const [anchor, setAnchor] = useState<OverlayAnchorState>(DEFAULT_ANCHOR_STATE);
  const [candidates, setCandidates] = useState<OverlayAnchorCandidate[]>([]);
  const [loading, setLoading] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const lastRevRef = useRef(-1);
  const opSeqRef = useRef(0);
  const listSeqRef = useRef(0);

  const applyAnchorIfNewer = useCallback((next: OverlayAnchorState) => {
    if (next.state_rev < lastRevRef.current) {
      return;
    }
    lastRevRef.current = next.state_rev;
    setAnchor(next);
  }, []);

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let disposed = false;
    let unlisten: (() => void) | null = null;

    // Subscribe FIRST, then fetch snapshot gated by backend `state_rev`.
    void (async () => {
      try {
        const fn = await ipc.onOverlayAnchorState((state) => {
          if (disposed) return;
          applyAnchorIfNewer(state);
        });
        if (disposed) {
          fn();
          return;
        }
        unlisten = fn;

        const state = await ipc.overlayGetAnchorState();
        if (!disposed) {
          applyAnchorIfNewer(state);
        }
      } catch {
        // Ignore transient init errors.
      }
    })();

    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [applyAnchorIfNewer]);

  const refreshWindows = useCallback(async () => {
    if (!isTauriRuntime()) return;
    const seq = ++listSeqRef.current;
    setLoading(true);
    setError(null);
    try {
      const list = await ipc.overlayListAnchorWindows();
      if (listSeqRef.current === seq) {
        setCandidates(list);
      }
    } catch (err) {
      if (listSeqRef.current === seq) {
        setError(parseAppError(err).message);
      }
    } finally {
      if (listSeqRef.current === seq) {
        setLoading(false);
      }
    }
  }, []);

  useEffect(() => {
    if (open) {
      void refreshWindows();
    }
  }, [open, refreshWindows]);

  const handleBind = useCallback(
    async (hwnd: number, expectedPid?: number | null) => {
      if (!isTauriRuntime()) return;
      const opSeq = ++opSeqRef.current;
      setError(null);
      try {
        const next = await ipc.overlaySetAnchor({
          hwnd,
          expected_pid: expectedPid ?? null,
          placement: null,
          sync_width: anchor.sync_width,
          hide_when_occluded: anchor.hide_when_occluded,
        });
        applyAnchorIfNewer(next);
        // Ensure floating subtitle overlay is enabled (backend defers native show until visible target).
        const st = await ipc.overlayGetState().catch(() => null);
        if (opSeqRef.current === opSeq && st && !st.visible) {
          await ipc.overlayToggleVisibility(true).catch(() => {});
        }
      } catch (err) {
        if (opSeqRef.current === opSeq) {
          setError(parseAppError(err).message);
        }
      }
    },
    [anchor.hide_when_occluded, anchor.sync_width, applyAnchorIfNewer],
  );

  const handleUnbind = useCallback(async () => {
    if (!isTauriRuntime()) return;
    const opSeq = ++opSeqRef.current;
    setError(null);
    try {
      const next = await ipc.overlaySetAnchor(null);
      applyAnchorIfNewer(next);
    } catch (err) {
      if (opSeqRef.current === opSeq) {
        setError(parseAppError(err).message);
      }
    }
  }, [applyAnchorIfNewer]);

  const handleUpdateOptions = useCallback(
    async (patch: {
      placement?: AnchorPlacement;
      sync_width?: boolean;
      hide_when_occluded?: boolean;
      reset_offset?: boolean;
    }) => {
      if (!isTauriRuntime()) return;
      const opSeq = ++opSeqRef.current;
      setError(null);
      try {
        const next = await ipc.overlayUpdateAnchorOptions(patch);
        applyAnchorIfNewer(next);
      } catch (err) {
        if (opSeqRef.current === opSeq) {
          setError(parseAppError(err).message);
        }
      }
    },
    [applyAnchorIfNewer],
  );

  const statusText = formatStatusLabel(anchor);
  const hasOffset =
    Math.abs(anchor.offset_x) >= 1 || Math.abs(anchor.offset_y) >= 1;
  const canQuickBindAudio =
    audioTargetHwnd !== null &&
    audioTargetHwnd > 0 &&
    (!anchor.active || anchor.hwnd !== audioTargetHwnd);

  return (
    <Popover
      open={open}
      onClose={() => setOpen(false)}
      align="right"
      className="!w-[340px] !p-2.5"
      trigger={
        <button
          type="button"
          aria-expanded={open}
          onClick={() => setOpen((v) => !v)}
          title={
            anchor.active
              ? `悬浮字幕已吸附：${anchor.title ?? anchor.process_name ?? ""}${statusText ? `（${statusText}）` : ""}`
              : "将悬浮字幕自动吸附到任意播放窗或浏览器自带画中画"
          }
          className={`inline-flex h-7 items-center gap-1.5 rounded-full border px-2.5 text-xs transition-[background-color,border-color,color] duration-[130ms] cursor-pointer ${
            anchor.active
              ? anchor.auto_hidden
                ? "border-[color-mix(in_srgb,var(--status-warn)_40%,transparent)] bg-[color-mix(in_srgb,var(--status-warn)_10%,transparent)] font-medium text-[var(--status-warn)]"
                : "border-[var(--accent-border)] bg-[var(--accent-soft)] font-medium text-[var(--accent-text)]"
              : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
          }`}
        >
          {anchor.active && anchor.auto_hidden ? (
            <EyeOff className="h-3.5 w-3.5 shrink-0 text-amber-500 dark:text-amber-400" strokeWidth={1.7} />
          ) : (
            <Magnet className="h-3.5 w-3.5 shrink-0 text-rose-500 dark:text-rose-400" strokeWidth={1.7} />
          )}
          <span className="max-w-[110px] truncate">
            {anchor.active ? shortAnchorLabel(anchor) : "字幕吸附"}
          </span>
        </button>
      }
    >
      <div className="flex flex-col gap-2.5 text-xs">
        <div className="flex items-center justify-between gap-2">
          <div className="min-w-0">
            <p className="font-medium text-[var(--text-primary)]">
              悬浮字幕吸附跟随
            </p>
            <p className="mt-0.5 text-[11px] leading-snug text-[var(--text-muted)]">
              独立于声音来源，可绑任意播放窗或浏览器画中画
            </p>
          </div>
          <IconButton
            size="sm"
            aria-label="刷新可吸附窗口"
            title="刷新窗口列表"
            onClick={() => void refreshWindows()}
            disabled={loading}
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`}
              strokeWidth={1.6}
            />
          </IconButton>
        </div>

        {anchor.active && (
          <div className="flex flex-col gap-2 rounded-[var(--radius-control)] border border-[var(--accent-border)] bg-[var(--accent-soft)]/50 p-2">
            <div className="flex items-start justify-between gap-2">
              <div className="min-w-0 flex-1">
                <div className="flex items-center gap-1.5">
                  {anchor.is_pip && (
                    <Badge tone="accent" className="!px-1.5 !py-0 !text-[10px]">
                      画中画
                    </Badge>
                  )}
                  <span className="truncate font-medium text-[var(--text-primary)]">
                    {anchor.title || anchor.process_name || "目标窗口"}
                  </span>
                </div>
                <p className="mt-0.5 truncate text-[11px] text-[var(--text-secondary)]">
                  {anchor.process_name ?? ""}
                  {statusText ? ` · ${statusText}` : ""}
                </p>
              </div>
              <Button
                size="sm"
                variant="ghost"
                leftIcon={<Unlink className="h-3 w-3" strokeWidth={1.6} />}
                onClick={() => void handleUnbind()}
                className="shrink-0 !h-6 !px-2 !text-[11px]"
              >
                解绑
              </Button>
            </div>

            <div className="flex items-center gap-1 rounded-[var(--radius-control)] bg-[var(--bg-surface)] p-0.5">
              {PLACEMENT_OPTIONS.map((opt) => {
                const active = anchor.placement === opt.value;
                return (
                  <button
                    key={opt.value}
                    type="button"
                    title={opt.hint}
                    onClick={() =>
                      void handleUpdateOptions({ placement: opt.value })
                    }
                    className={`flex-1 rounded-[6px] px-1.5 py-1 text-[11px] font-medium transition-colors cursor-pointer ${
                      active
                        ? "bg-[var(--accent-solid)] text-white"
                        : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                    }`}
                  >
                    {opt.label}
                  </button>
                );
              })}
            </div>

            <div className="flex flex-col gap-1.5 text-[11px] text-[var(--text-secondary)]">
              <label className="flex cursor-pointer items-center justify-between gap-2">
                <span>字幕宽度自适应目标窗口</span>
                <input
                  type="checkbox"
                  checked={anchor.sync_width}
                  onChange={(e) =>
                    void handleUpdateOptions({ sync_width: e.target.checked })
                  }
                  className="h-3.5 w-3.5 accent-[var(--accent-solid)]"
                />
              </label>
              <label className="flex cursor-pointer items-center justify-between gap-2">
                <span>目标被遮挡或最小化时自动隐藏</span>
                <input
                  type="checkbox"
                  checked={anchor.hide_when_occluded}
                  onChange={(e) =>
                    void handleUpdateOptions({
                      hide_when_occluded: e.target.checked,
                    })
                  }
                  className="h-3.5 w-3.5 accent-[var(--accent-solid)]"
                />
              </label>
            </div>

            {hasOffset && (
              <button
                type="button"
                onClick={() => void handleUpdateOptions({ reset_offset: true })}
                className="inline-flex items-center gap-1 self-start text-[11px] text-[var(--accent-text)] hover:underline cursor-pointer"
              >
                <RotateCcw className="h-3 w-3" strokeWidth={1.6} />
                <span>
                  重置手动拖动偏移（{Math.round(anchor.offset_x)},{" "}
                  {Math.round(anchor.offset_y)} px）
                </span>
              </button>
            )}
          </div>
        )}

        {!anchor.active && statusText && (
          <p className="rounded-[var(--radius-control)] bg-[var(--bg-subtle)] px-2.5 py-1.5 text-[11px] text-[var(--text-secondary)]">
            {statusText}，已恢复自由位置。
          </p>
        )}

        {error && (
          <p className="rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-error)_35%,transparent)] bg-[color-mix(in_srgb,var(--status-error)_10%,transparent)] px-2.5 py-1.5 text-[11px] text-[var(--status-error)]">
            {error}
          </p>
        )}

        {canQuickBindAudio && (
          <button
            type="button"
            onClick={() => void handleBind(audioTargetHwnd, audioTargetPid)}
            className="flex items-center justify-between gap-2 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)]/70 px-2.5 py-1.5 text-left text-[11.5px] text-[var(--text-primary)] transition-colors hover:border-[var(--accent-border)] hover:bg-[var(--accent-soft)]/50 cursor-pointer"
          >
            <span className="inline-flex min-w-0 items-center gap-1.5">
              <Magnet
                className="h-3.5 w-3.5 shrink-0 text-[var(--accent-text)]"
                strokeWidth={1.6}
              />
              <span className="truncate">
                快捷吸附当前音源：{audioTargetName || "选中软件"}
              </span>
            </span>
          </button>
        )}

        <div className="flex flex-col gap-1">
          <p className="px-1 text-[11px] font-medium text-[var(--text-muted)]">
            选择目标窗口（画中画优先显示）
          </p>
          <div className="flex max-h-[210px] flex-col gap-0.5 overflow-y-auto pr-0.5">
            {candidates.length === 0 ? (
              <p className="px-2 py-4 text-center text-[11px] text-[var(--text-muted)]">
                {loading ? "正在扫描桌面窗口…" : "未检测到可吸附的外部窗口"}
              </p>
            ) : (
              candidates.map((win) => {
                const selected = anchor.active && anchor.hwnd === win.hwnd;
                return (
                  <button
                    key={win.hwnd}
                    type="button"
                    onClick={() => void handleBind(win.hwnd, win.pid)}
                    className={`flex items-center justify-between gap-2 rounded-[var(--radius-control)] px-2 py-1.5 text-left transition-colors cursor-pointer ${
                      selected
                        ? "bg-[var(--accent-soft)] text-[var(--accent-text)]"
                        : "text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]"
                    }`}
                  >
                    <div className="flex min-w-0 flex-1 items-start gap-2">
                      {win.is_pip ? (
                        <PictureInPicture2
                          className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--accent-text)]"
                          strokeWidth={1.6}
                        />
                      ) : (
                        <AppWindow
                          className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--text-muted)]"
                          strokeWidth={1.5}
                        />
                      )}
                      <div className="min-w-0 flex-1">
                        <div className="flex items-center gap-1.5">
                          {win.is_pip && (
                            <span className="shrink-0 rounded bg-[var(--accent-soft)] px-1 py-0.2 text-[10px] font-medium text-[var(--accent-text)]">
                              画中画
                            </span>
                          )}
                          <span className="truncate text-xs font-medium">
                            {win.title}
                          </span>
                        </div>
                        <p className="truncate text-[10.5px] text-[var(--text-muted)]">
                          {win.process_name} ·{" "}
                          {win.minimized
                            ? "已最小化"
                            : `${win.width}×${win.height}`}
                        </p>
                      </div>
                    </div>
                    {selected && (
                      <Check
                        className="h-3.5 w-3.5 shrink-0 text-[var(--accent-text)]"
                        strokeWidth={1.8}
                      />
                    )}
                  </button>
                );
              })
            )}
          </div>
        </div>
      </div>
    </Popover>
  );
}
