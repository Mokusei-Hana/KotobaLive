import {
  type KeyboardEvent,
  useCallback,
  useEffect,
  useId,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { createPortal } from "react-dom";
import { AppWindow, Check, ChevronDown } from "lucide-react";
import type { AudioProcessSession, AudioSourceMode } from "@/lib/ipc";
import { getProcessOptionKey } from "../layout";

function stripExeSuffix(name: string): string {
  return name.replace(/\.exe$/i, "");
}

function shouldShowProcessSubtitle(proc: AudioProcessSession): boolean {
  const procName = proc.process_name.trim();
  if (!procName) return false;
  const base = stripExeSuffix(procName).toLowerCase();
  const display = proc.display_name.trim().toLowerCase();
  return base !== display && procName.toLowerCase() !== display;
}

/**
 * Resolves the active ProcessLoopback target back to a matching process row for icon display
 * without guessing when multiple windows share the same PID and no HWND was recorded.
 */
export function resolveActiveProcessForDisplay(
  activeMode: AudioSourceMode | null,
  processes: AudioProcessSession[],
): AudioProcessSession | null {
  if (!activeMode || activeMode.mode !== "process_loopback") {
    return null;
  }
  const activePid = activeMode.pid;
  const activeHwnd = activeMode.window_hwnd ?? null;

  if (activeHwnd && activeHwnd > 0) {
    return (
      processes.find(
        (p) => p.pid === activePid && (p.window_hwnd ?? null) === activeHwnd,
      ) ?? null
    );
  }

  const samePid = processes.filter((p) => p.pid === activePid);
  if (samePid.length === 0) return null;
  const audioOnlyRow = samePid.find((p) => !p.window_hwnd);
  if (audioOnlyRow) return audioOnlyRow;
  return samePid.length === 1 ? (samePid[0] ?? null) : null;
}

function ProcessAppIcon({
  iconDataUrl,
  className = "",
}: {
  iconDataUrl?: string | null;
  className?: string;
}) {
  const [failedSrc, setFailedSrc] = useState<string | null>(null);
  const src = iconDataUrl ?? null;
  const showImage = Boolean(src && failedSrc !== src);

  return (
    <span
      aria-hidden="true"
      className={`flex h-[18px] w-[18px] shrink-0 items-center justify-center ${className}`}
    >
      {showImage && src ? (
        <img
          src={src}
          alt=""
          width={18}
          height={18}
          draggable={false}
          onError={() => setFailedSrc(src)}
          className="h-[18px] w-[18px] rounded-[4px] object-contain"
        />
      ) : (
        <AppWindow
          className="h-4 w-4 text-[var(--text-muted)]"
          strokeWidth={1.6}
        />
      )}
    </span>
  );
}

interface DropdownPosition {
  top?: number;
  bottom?: number;
  left: number;
  width: number;
  maxHeight: number;
}

export interface ProcessTargetPickerProps {
  processes: AudioProcessSession[];
  value: string;
  disabled: boolean;
  activeMode: AudioSourceMode | null;
  targetLabel: string | null;
  onChange: (value: string) => void;
}

/**
 * Single-focus select-only combobox for ProcessLoopback software targets.
 * Renders real application icons, live-audio indicators, and upward-preferring Portal dropdown
 * with full keyboard navigation (ArrowUp/Down/Home/End/Enter/Space/Escape/Tab).
 */
export function ProcessTargetPicker({
  processes,
  value,
  disabled,
  activeMode,
  targetLabel,
  onChange,
}: ProcessTargetPickerProps) {
  const baseId = useId();
  const listboxId = `${baseId}-listbox`;

  const triggerRef = useRef<HTMLButtonElement>(null);
  const panelRef = useRef<HTMLDivElement>(null);
  const optionRefs = useRef<Map<string, HTMLDivElement>>(new Map());

  const [open, setOpen] = useState(false);
  const [highlightedKey, setHighlightedKey] = useState<string | null>(null);
  const [position, setPosition] = useState<DropdownPosition | null>(null);

  const optionItems = useMemo(
    () =>
      processes.map((proc) => {
        const key = getProcessOptionKey(proc);
        const domId = `${baseId}-opt-${key.replace(/[^a-zA-Z0-9_-]/g, "_")}`;
        return { proc, key, domId };
      }),
    [baseId, processes],
  );

  const selectedItem = useMemo(
    () => optionItems.find((item) => item.key === value) ?? null,
    [optionItems, value],
  );

  const activeProcess = useMemo(
    () => resolveActiveProcessForDisplay(activeMode, processes),
    [activeMode, processes],
  );

  // Synchronously dismiss dropdown when capture starts and disables switching.
  useEffect(() => {
    if (disabled && open) {
      setOpen(false);
    }
  }, [disabled, open]);

  // Preserve highlighted item by stable `pid:hwnd` key across background inventory refreshes.
  useEffect(() => {
    if (!open) return;
    if (optionItems.length === 0) {
      setHighlightedKey(null);
      return;
    }
    setHighlightedKey((prev) => {
      if (prev && optionItems.some((item) => item.key === prev)) {
        return prev;
      }
      if (selectedItem) {
        return selectedItem.key;
      }
      return optionItems[0]?.key ?? null;
    });
  }, [open, optionItems, selectedItem]);

  // Scroll highlighted option into view cleanly during keyboard navigation.
  useEffect(() => {
    if (!open || !highlightedKey) return;
    const el = optionRefs.current.get(highlightedKey);
    el?.scrollIntoView({ block: "nearest" });
  }, [open, highlightedKey]);

  const updateDropdownPosition = useCallback(() => {
    const triggerEl = triggerRef.current;
    if (!triggerEl) return;

    const margin = 8;
    const gap = 6;
    const rect = triggerEl.getBoundingClientRect();
    const vw = window.innerWidth;
    const vh = window.innerHeight;

    const width = Math.min(Math.max(rect.width, 288), Math.max(200, vw - margin * 2));
    const left = Math.max(margin, Math.min(rect.left, vw - width - margin));

    const spaceAbove = rect.top - gap - margin;
    const spaceBelow = vh - rect.bottom - gap - margin;
    // LiveControlDock sits at the bottom of the window, so prefer opening upward unless tight.
    const placeAbove = spaceAbove >= 160 || spaceAbove >= spaceBelow;

    if (placeAbove) {
      const maxHeight = Math.min(320, Math.max(96, spaceAbove));
      setPosition({
        bottom: Math.max(margin, vh - rect.top + gap),
        left,
        width,
        maxHeight,
      });
    } else {
      const maxHeight = Math.min(320, Math.max(96, spaceBelow));
      setPosition({
        top: Math.max(margin, rect.bottom + gap),
        left,
        width,
        maxHeight,
      });
    }
  }, []);

  useLayoutEffect(() => {
    if (!open) {
      setPosition(null);
      return;
    }
    updateDropdownPosition();
    window.addEventListener("resize", updateDropdownPosition);
    window.addEventListener("scroll", updateDropdownPosition, true);
    return () => {
      window.removeEventListener("resize", updateDropdownPosition);
      window.removeEventListener("scroll", updateDropdownPosition, true);
    };
  }, [open, optionItems.length, updateDropdownPosition]);

  // Close on outside click without stealing focus from the clicked target.
  useEffect(() => {
    if (!open) return;
    const handlePointerDown = (event: MouseEvent) => {
      const target = event.target as Node;
      if (
        !triggerRef.current?.contains(target) &&
        !panelRef.current?.contains(target)
      ) {
        setOpen(false);
      }
    };
    document.addEventListener("mousedown", handlePointerDown);
    return () => {
      document.removeEventListener("mousedown", handlePointerDown);
    };
  }, [open]);

  const openMenu = useCallback(
    (initialKey?: string | null) => {
      if (disabled) return;
      const fallback =
        initialKey ??
        (selectedItem ? selectedItem.key : optionItems[0]?.key ?? null);
      setHighlightedKey(fallback);
      setOpen(true);
    },
    [disabled, optionItems, selectedItem],
  );

  const commitSelection = useCallback(
    (nextKey: string) => {
      if (disabled) return;
      onChange(nextKey);
      setOpen(false);
      triggerRef.current?.focus();
    },
    [disabled, onChange],
  );

  const handleKeyDown = (event: KeyboardEvent<HTMLButtonElement>) => {
    if (disabled) return;

    if (!open) {
      if (
        event.key === "ArrowDown" ||
        event.key === "ArrowUp" ||
        event.key === "Enter" ||
        event.key === " "
      ) {
        event.preventDefault();
        openMenu();
      }
      return;
    }

    switch (event.key) {
      case "Escape": {
        event.preventDefault();
        event.stopPropagation();
        setOpen(false);
        triggerRef.current?.focus();
        break;
      }
      case "Tab": {
        setOpen(false);
        break;
      }
      case "ArrowDown": {
        event.preventDefault();
        if (optionItems.length === 0) break;
        const idx = optionItems.findIndex((i) => i.key === highlightedKey);
        const nextIdx =
          idx < 0 ? 0 : Math.min(optionItems.length - 1, idx + 1);
        const nextItem = optionItems[nextIdx];
        if (nextItem) {
          setHighlightedKey(nextItem.key);
        }
        break;
      }
      case "ArrowUp": {
        event.preventDefault();
        if (optionItems.length === 0) break;
        const idx = optionItems.findIndex((i) => i.key === highlightedKey);
        const nextIdx =
          idx < 0 ? optionItems.length - 1 : Math.max(0, idx - 1);
        const nextItem = optionItems[nextIdx];
        if (nextItem) {
          setHighlightedKey(nextItem.key);
        }
        break;
      }
      case "Home": {
        event.preventDefault();
        const first = optionItems[0];
        if (first) {
          setHighlightedKey(first.key);
        }
        break;
      }
      case "End": {
        event.preventDefault();
        const last = optionItems[optionItems.length - 1];
        if (last) {
          setHighlightedKey(last.key);
        }
        break;
      }
      case "Enter":
      case " ": {
        event.preventDefault();
        if (highlightedKey && optionItems.some((i) => i.key === highlightedKey)) {
          commitSelection(highlightedKey);
        } else {
          setOpen(false);
        }
        break;
      }
    }
  };

  const isRunningActive = disabled && activeMode?.mode === "process_loopback";
  const displayedIconUrl = isRunningActive
    ? activeProcess?.icon_data_url ?? null
    : selectedItem?.proc.icon_data_url ?? null;

  const displayedLabel = isRunningActive
    ? `${targetLabel ?? activeProcess?.display_name ?? "指定软件"}（停止后可切换）`
    : selectedItem
      ? selectedItem.proc.display_name
      : optionItems.length === 0
        ? "未检测到运行中的软件（点右侧刷新）"
        : "选择要捕获的软件";

  const showTriggerLiveDot =
    !isRunningActive && Boolean(selectedItem?.proc.is_active);

  const activeDescendantId = open
    ? optionItems.find((i) => i.key === highlightedKey)?.domId
    : undefined;

  const dropdownPortal =
    open && typeof document !== "undefined"
      ? createPortal(
          <div
            ref={panelRef}
            id={listboxId}
            role="listbox"
            aria-label="可捕获的软件列表"
            style={
              position
                ? {
                    top: position.top,
                    bottom: position.bottom,
                    left: position.left,
                    width: position.width,
                    maxHeight: position.maxHeight,
                  }
                : { top: -9999, left: -9999, visibility: "hidden" }
            }
            className="kl-pop-in fixed z-50 overflow-y-auto rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] p-1 shadow-[var(--shadow-popover)]"
          >
            {optionItems.length === 0 ? (
              <div className="px-2.5 py-3 text-center text-xs text-[var(--text-muted)]">
                未检测到运行中的软件，请点击右侧刷新按钮重试
              </div>
            ) : (
              optionItems.map(({ proc, key, domId }) => {
                const isSelected = key === value;
                const isHighlighted = key === highlightedKey;
                const showSubtitle = shouldShowProcessSubtitle(proc);

                return (
                  <div
                    key={key}
                    id={domId}
                    ref={(node) => {
                      if (node) {
                        optionRefs.current.set(key, node);
                      } else {
                        optionRefs.current.delete(key);
                      }
                    }}
                    role="option"
                    aria-selected={isSelected}
                    title={
                      showSubtitle
                        ? `${proc.display_name} (${proc.process_name})`
                        : proc.display_name
                    }
                    onMouseDown={(e) => {
                      // Prevent trigger button blur so single-focus combobox semantics stay intact.
                      e.preventDefault();
                    }}
                    onMouseEnter={() => setHighlightedKey(key)}
                    onClick={() => commitSelection(key)}
                    className={`flex cursor-pointer items-center gap-2 rounded-[var(--radius-control)] px-2 py-1.5 text-left transition-colors duration-[100ms] ${
                      isHighlighted
                        ? "bg-[var(--accent-soft)] text-[var(--text-primary)]"
                        : isSelected
                          ? "bg-[var(--bg-subtle)] text-[var(--text-primary)]"
                          : "text-[var(--text-primary)] hover:bg-[var(--bg-subtle)]"
                    }`}
                  >
                    <ProcessAppIcon iconDataUrl={proc.icon_data_url} />

                    <div className="min-w-0 flex-1">
                      <div className="truncate text-[12.5px] font-medium leading-tight text-[var(--text-primary)]">
                        {proc.display_name}
                      </div>
                      {showSubtitle && (
                        <div className="truncate text-[11px] leading-tight text-[var(--text-muted)]">
                          {proc.process_name}
                        </div>
                      )}
                    </div>

                    <div className="flex shrink-0 items-center gap-1.5">
                      {proc.is_active && (
                        <span
                          title="应用正在发声"
                          className="inline-flex items-center gap-1"
                        >
                          <span
                            aria-hidden="true"
                            className="h-2 w-2 rounded-full bg-[var(--status-live)] shadow-[0_0_0_2px_color-mix(in_srgb,var(--status-live)_22%,transparent)]"
                          />
                          <span className="sr-only">应用正在发声</span>
                        </span>
                      )}
                      {isSelected && (
                        <Check
                          aria-hidden="true"
                          className="h-3.5 w-3.5 text-[var(--accent-text)]"
                          strokeWidth={2}
                        />
                      )}
                    </div>
                  </div>
                );
              })
            )}
          </div>,
          document.body,
        )
      : null;

  return (
    <div className="relative flex min-w-[140px] flex-1 items-center">
      <button
        ref={triggerRef}
        type="button"
        role="combobox"
        aria-label="选择具体声音来源"
        aria-haspopup="listbox"
        aria-expanded={open}
        aria-controls={open ? listboxId : undefined}
        aria-activedescendant={activeDescendantId}
        disabled={disabled}
        title={displayedLabel}
        onClick={() => {
          if (open) {
            setOpen(false);
          } else {
            openMenu();
          }
        }}
        onKeyDown={handleKeyDown}
        className={`flex h-8 w-full cursor-pointer items-center gap-2 rounded-[var(--radius-control)] border bg-[var(--bg-surface)] pl-2.5 pr-7 text-left text-[12.5px] font-medium text-[var(--text-primary)] transition-[border-color] duration-[130ms] focus:outline-none disabled:cursor-not-allowed disabled:opacity-50 ${
          open
            ? "border-[var(--accent-border)]"
            : "border-[var(--border-subtle)] hover:border-[var(--border-strong)] focus:border-[var(--accent-border)]"
        }`}
      >
        <ProcessAppIcon iconDataUrl={displayedIconUrl} />
        <span className="min-w-0 flex-1 truncate">{displayedLabel}</span>
        {showTriggerLiveDot && (
          <span
            title="应用正在发声"
            className="inline-flex shrink-0 items-center"
          >
            <span
              aria-hidden="true"
              className="h-2 w-2 rounded-full bg-[var(--status-live)]"
            />
            <span className="sr-only">应用正在发声</span>
          </span>
        )}
        <ChevronDown
          aria-hidden="true"
          className={`pointer-events-none absolute right-2 h-3.5 w-3.5 text-[var(--text-muted)] transition-transform duration-[130ms] ${
            open ? "rotate-180" : ""
          }`}
          strokeWidth={1.5}
        />
      </button>
      {dropdownPortal}
    </div>
  );
}
