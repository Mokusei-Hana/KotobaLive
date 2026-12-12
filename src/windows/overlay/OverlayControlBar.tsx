import { type RefObject, useEffect, useRef } from "react";
import {
  ChevronDown,
  EyeOff,
  GripHorizontal,
  Lock,
  Magnet,
  Pause,
  Play,
  X,
} from "lucide-react";
import type {
  OverlayAnchorState,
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
  missingApiKey?: boolean;
  onOpenTranslationSettings?: () => void;
  selectedToken: SelectedOverlayToken | null;
  onClearSelectedToken: () => void;
  onStartDrag: () => void;
  onChangeDisplayMode: (mode: SubtitleDisplayMode) => void;
  onToggleFurigana: () => void;
  onTogglePause: () => void;
  onLockClickThrough: () => void;
  onDismissToolbar: () => void;
  onHideOverlay: () => void;
  anchorState?: OverlayAnchorState | null;
  onUnbindAnchor?: () => void;
}

const MODE_OPTIONS: readonly {
  value: SubtitleDisplayMode;
  shortLabel: string;
  title: string;
}[] = [
  { value: "original_only", shortLabel: "原文", title: "仅显示日语原文（关闭实时翻译）" },
  { value: "bilingual", shortLabel: "双语", title: "开启实时双语翻译（日文 + 中文）" },
  { value: "translated_only", shortLabel: "译文", title: "仅显示中文译文" },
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
  missingApiKey = false,
  onOpenTranslationSettings,
  selectedToken,
  onClearSelectedToken,
  onStartDrag,
  onChangeDisplayMode,
  onToggleFurigana,
  onTogglePause,
  onLockClickThrough,
  onDismissToolbar,
  onHideOverlay,
  anchorState = null,
  onUnbindAnchor,
}: OverlayControlBarProps) {
  const containerRef = useRef<HTMLDivElement | null>(null);

  // Prevent hidden toolbar controls from receiving keyboard Tab focus.
  useEffect(() => {
    const el = containerRef.current as (HTMLDivElement & { inert?: boolean }) | null;
    if (el) {
      el.inert = !visible;
    }
  }, [visible]);

  const activeAccentClass = overlay.use_accent_highlight
    ? "bg-[var(--accent-soft)] text-[var(--accent-text)] border-[var(--accent-border)]"
    : "bg-[var(--bg-subtle)] text-[var(--text-primary)] border-[var(--border-strong)]";

  return (
    <div
      ref={containerRef}
      aria-hidden={!visible}
      className={`pointer-events-none flex w-full flex-wrap-reverse items-center justify-between gap-x-2 gap-y-1.5 pb-2 transition-[opacity,transform] duration-[140ms] ease-[var(--ease-out)] ${
        visible
          ? "translate-y-0 opacity-100"
          : "translate-y-1 opacity-0"
      }`}
    >
      {/* Main minimal floating control pill */}
      <div
        ref={mainPillRef}
        className={`inline-flex h-[30px] shrink-0 items-center gap-1 rounded-full border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-1.5 text-[11.5px] text-[var(--text-primary)] shadow-[var(--shadow-dock)] ${
          visible ? "pointer-events-auto" : "pointer-events-none"
        }`}
      >
        <button
          type="button"
          title={
            anchorState?.active
              ? "按住拖动可微调相对吸附偏移（仍保持跟随目标窗口）"
              : "按住拖动字幕位置"
          }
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
          注音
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
          title={`防误触锁定：鼠标点击直接穿过字幕（按 ${shortcuts.toggle_click_through_lock} 解锁）`}
          aria-label="防误触锁定"
          onClick={onLockClickThrough}
          className="inline-flex h-[22px] cursor-pointer items-center gap-1 rounded-full px-1.5 text-[11px] text-[var(--text-secondary)] transition-colors duration-[130ms] hover:bg-[var(--bg-subtle)] hover:text-[var(--text-primary)]"
        >
          <Lock className="h-3 w-3" strokeWidth={1.5} />
          <span className="hidden sm:inline">防误触</span>
        </button>

        {/* Dismiss toolbar for current hover */}
        <button
          type="button"
          title="收起工具栏（按 Esc 也可收起，移出鼠标再悬停恢复）"
          aria-label="收起工具栏"
          onClick={onDismissToolbar}
          className="inline-flex h-[22px] w-[22px] cursor-pointer items-center justify-center rounded-full text-[var(--text-secondary)] transition-colors duration-[130ms] hover:bg-[var(--bg-subtle)] hover:text-[var(--text-primary)]"
        >
          <ChevronDown className="h-3.5 w-3.5" strokeWidth={1.6} />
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

      {/* Right-aligned restrained context pills: active anchor badge + status/action pill */}
      <div
        ref={contextPillRef}
        className={`flex max-w-full min-w-0 items-center gap-1.5 ${
          visible ? "pointer-events-auto" : "pointer-events-none"
        }`}
      >
        {anchorState?.active && (
          <div className="inline-flex h-[26px] max-w-[220px] min-w-0 items-center gap-1.5 rounded-full border border-[var(--accent-border)] bg-[var(--bg-elevated)] px-2.5 text-[10.5px] text-[var(--text-primary)] shadow-[var(--shadow-dock)]">
            <Magnet
              className="h-3 w-3 shrink-0 text-[var(--accent-text)]"
              strokeWidth={1.6}
            />
            <span className="truncate">
              已吸附 ·{" "}
              {anchorState.is_pip
                ? "画中画"
                : anchorState.title || anchorState.process_name || "目标窗"}
            </span>
            {onUnbindAnchor && (
              <button
                type="button"
                aria-label="取消窗口吸附"
                title="取消窗口吸附（恢复自由位置）"
                onClick={onUnbindAnchor}
                className="inline-flex h-4 w-4 shrink-0 cursor-pointer items-center justify-center rounded-full text-[var(--text-muted)] hover:bg-[var(--bg-subtle)] hover:text-[var(--text-primary)]"
              >
                <X className="h-2.5 w-2.5" strokeWidth={1.8} />
              </button>
            )}
          </div>
        )}
        {selectedToken ? (
          <div className="inline-flex h-[28px] max-w-[260px] min-w-0 items-center gap-1.5 rounded-full border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2.5 text-[11px] text-[var(--text-primary)] shadow-[var(--shadow-dock)]">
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
        ) : missingApiKey && onOpenTranslationSettings ? (
          <button
            type="button"
            onClick={onOpenTranslationSettings}
            title="打开主窗口设置翻译 API 密钥"
            className="inline-flex h-[26px] max-w-[168px] min-w-0 cursor-pointer items-center gap-1 rounded-full border border-[color-mix(in_srgb,var(--status-warn)_45%,transparent)] bg-[var(--bg-elevated)] px-2.5 text-[10.5px] font-medium text-[var(--status-warn)] shadow-[var(--shadow-dock)] transition-colors duration-[130ms] hover:bg-[var(--bg-subtle)]"
          >
            <span className="truncate">未填翻译密钥 · 去设置</span>
          </button>
        ) : !anchorState?.active && isStandby ? (
          <span className="inline-flex h-[26px] items-center rounded-full border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2.5 text-[10.5px] text-[var(--text-secondary)] shadow-[var(--shadow-dock)]">
            预览效果 · 点击词语可查词
          </span>
        ) : null}
      </div>
    </div>
  );
}
