import type { RefObject } from "react";
import {
  EyeOff,
  GripHorizontal,
  Lock,
  Pause,
  Play,
  X,
} from "lucide-react";
import type {
  OverlaySettings,
  ShortcutSettings,
  SubtitleDisplayMode,
  SubtitleToken,
} from "@/lib/ipc";

export interface SelectedOverlayToken {
  utteranceId: string;
  tokenIndex: number;
  token: SubtitleToken;
}

export interface OverlayControlBarProps {
  mainPillRef: RefObject<HTMLDivElement | null>;
  contextPillRef: RefObject<HTMLDivElement | null>;
  visible: boolean;
  overlay: OverlaySettings;
  shortcuts: ShortcutSettings;
  manuallyPaused: boolean;
  pendingCount: number;
  isStandby: boolean;
  selectedToken: SelectedOverlayToken | null;
  onClearSelectedToken: () => void;
  onStartDrag: () => void;
  onChangeDisplayMode: (mode: SubtitleDisplayMode) => void;
  onToggleFurigana: () => void;
  onTogglePause: () => void;
  onLockClickThrough: () => void;
  onHideOverlay: () => void;
}

const MODE_OPTIONS: readonly {
  value: SubtitleDisplayMode;
  shortLabel: string;
  title: string;
}[] = [
  { value: "original_only", shortLabel: "原", title: "仅显示日语原文" },
  { value: "bilingual", shortLabel: "双", title: "显示双语字幕" },
  { value: "translated_only", shortLabel: "译", title: "仅显示译文" },
];

export function OverlayControlBar({
  mainPillRef,
  contextPillRef,
  visible,
  overlay,
  shortcuts,
  manuallyPaused,
  pendingCount,
  isStandby,
  selectedToken,
  onClearSelectedToken,
  onStartDrag,
  onChangeDisplayMode,
  onToggleFurigana,
  onTogglePause,
  onLockClickThrough,
  onHideOverlay,
}: OverlayControlBarProps) {
  const activeAccentClass = overlay.use_accent_highlight
    ? "bg-[var(--accent-soft)] text-[var(--accent-text)] border-[var(--accent-border)]"
    : "bg-[var(--bg-subtle)] text-[var(--text-primary)] border-[var(--border-strong)]";

  return (
    <div
      aria-hidden={!visible}
      className={`pointer-events-none flex w-full items-center justify-between gap-2 pb-2 transition-[opacity,transform] duration-[140ms] ease-[var(--ease-out)] ${
        visible
          ? "translate-y-0 opacity-100"
          : "translate-y-1 opacity-0"
      }`}
    >
      {/* Main minimal floating control pill */}
      <div
        ref={mainPillRef}
        className={`inline-flex h-[30px] items-center gap-1 rounded-full border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-1.5 text-[11.5px] text-[var(--text-primary)] shadow-[var(--shadow-dock)] ${
          visible ? "pointer-events-auto" : "pointer-events-none"
        }`}
      >
        <button
          type="button"
          title="按住拖动字幕位置"
          aria-label="拖动字幕位置"
          onMouseDown={(event) => {
            if (event.button === 0) {
              event.preventDefault();
              onStartDrag();
            }
          }}
          className="inline-flex h-[22px] cursor-grab items-center gap-1 rounded-full px-1.5 text-[var(--text-secondary)] transition-colors duration-[130ms] hover:bg-[var(--bg-subtle)] hover:text-[var(--text-primary)] active:cursor-grabbing"
        >
          <GripHorizontal className="h-3.5 w-3.5" strokeWidth={1.5} />
        </button>

        <span className="h-3.5 w-px bg-[var(--border-subtle)]" />

        {/* Display Mode SSOT switcher */}
        <div
          role="group"
          aria-label="字幕显示方式"
          className="inline-flex items-center gap-0.5 rounded-full bg-[var(--bg-subtle)] p-[2px]"
        >
          {MODE_OPTIONS.map((opt) => {
            const active = overlay.display_mode === opt.value;
            return (
              <button
                key={opt.value}
                type="button"
                title={opt.title}
                aria-pressed={active}
                onClick={() => onChangeDisplayMode(opt.value)}
                className={`inline-flex h-[20px] min-w-[24px] cursor-pointer items-center justify-center rounded-full border px-1.5 text-[11px] font-medium transition-[background-color,border-color,color] duration-[130ms] ${
                  active
                    ? activeAccentClass
                    : "border-transparent text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                }`}
              >
                {opt.shortLabel}
              </button>
            );
          })}
        </div>

        {/* Furigana toggle */}
        <button
          type="button"
          title={overlay.show_furigana ? "隐藏假名注音" : "显示假名注音"}
          aria-pressed={overlay.show_furigana}
          onClick={onToggleFurigana}
          className={`inline-flex h-[22px] cursor-pointer items-center justify-center rounded-full border px-2 text-[11px] font-medium transition-[background-color,border-color,color] duration-[130ms] ${
            overlay.show_furigana
              ? activeAccentClass
              : "border-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-subtle)] hover:text-[var(--text-primary)]"
          }`}
        >
          仮
        </button>

        {/* Pause / Resume scroll */}
        <button
          type="button"
          title={manuallyPaused ? "恢复自动滚动字幕" : "暂停字幕滚动"}
          aria-pressed={manuallyPaused}
          onClick={onTogglePause}
          className={`inline-flex h-[22px] cursor-pointer items-center gap-1 rounded-full border px-1.5 text-[11px] font-medium transition-[background-color,border-color,color] duration-[130ms] ${
            manuallyPaused
              ? activeAccentClass
              : "border-transparent text-[var(--text-secondary)] hover:bg-[var(--bg-subtle)] hover:text-[var(--text-primary)]"
          }`}
        >
          {manuallyPaused ? (
            <Play className="h-3 w-3" strokeWidth={1.6} />
          ) : (
            <Pause className="h-3 w-3" strokeWidth={1.6} />
          )}
          {pendingCount > 0 && (
            <span className="kl-tabular text-[10.5px]">+{pendingCount}</span>
          )}
        </button>

        <span className="h-3.5 w-px bg-[var(--border-subtle)]" />

        {/* Lock click-through */}
        <button
          type="button"
          title={`锁定全穿透防误触（${shortcuts.toggle_click_through_lock} 解锁）`}
          aria-label="锁定全穿透"
          onClick={onLockClickThrough}
          className="inline-flex h-[22px] cursor-pointer items-center gap-1 rounded-full px-1.5 text-[11px] text-[var(--text-secondary)] transition-colors duration-[130ms] hover:bg-[var(--bg-subtle)] hover:text-[var(--text-primary)]"
        >
          <Lock className="h-3 w-3" strokeWidth={1.5} />
          <span className="hidden sm:inline">锁定</span>
        </button>

        {/* Hide overlay */}
        <button
          type="button"
          title={`隐藏悬浮字幕（${shortcuts.toggle_overlay} 恢复）`}
          aria-label="隐藏悬浮字幕"
          onClick={onHideOverlay}
          className="inline-flex h-[22px] w-[22px] cursor-pointer items-center justify-center rounded-full text-[var(--text-secondary)] transition-colors duration-[130ms] hover:bg-[var(--bg-subtle)] hover:text-[var(--text-primary)]"
        >
          <EyeOff className="h-3 w-3" strokeWidth={1.5} />
        </button>
      </div>

      {/* Right-aligned restrained context pill: standby note (or selected word chip only when external hook overrides popover) */}
      <div
        ref={contextPillRef}
        className={`flex items-center gap-1.5 ${
          visible ? "pointer-events-auto" : "pointer-events-none"
        }`}
      >
        {selectedToken ? (
          <div className="inline-flex h-[28px] max-w-[260px] items-center gap-1.5 rounded-full border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2.5 text-[11px] text-[var(--text-primary)] shadow-[var(--shadow-dock)]">
            <span className="truncate font-medium text-[var(--accent-text)]">
              {selectedToken.token.lemma || selectedToken.token.surface}
            </span>
            {selectedToken.token.reading && (
              <span className="truncate text-[var(--text-secondary)]">
                {selectedToken.token.reading}
              </span>
            )}
            {selectedToken.token.pos && (
              <span className="shrink-0 text-[10px] text-[var(--text-muted)]">
                {selectedToken.token.pos}
              </span>
            )}
            <button
              type="button"
              aria-label="取消选词"
              onClick={onClearSelectedToken}
              className="inline-flex h-4 w-4 shrink-0 cursor-pointer items-center justify-center rounded-full text-[var(--text-muted)] hover:bg-[var(--bg-subtle)] hover:text-[var(--text-primary)]"
            >
              <X className="h-2.5 w-2.5" strokeWidth={1.8} />
            </button>
          </div>
        ) : isStandby ? (
          <span className="inline-flex h-[26px] items-center rounded-full border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2.5 text-[10.5px] text-[var(--text-secondary)] shadow-[var(--shadow-dock)]">
            待机预览 · 点击单词可查词
          </span>
        ) : null}
      </div>
    </div>
  );
}
