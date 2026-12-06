import { type CSSProperties, useMemo, useState } from "react";
import { Moon, Sun } from "lucide-react";
import { RubyText, SegmentedTabs } from "@/design-system";
import type { OverlaySettings } from "@/lib/ipc";
import { PREVIEW_SAMPLE_LINES } from "../types";

export interface OverlayLivePreviewProps {
  overlay: OverlaySettings;
  compact?: boolean;
}

type PreviewBackdrop = "dark_stage" | "bright_scene";

export function OverlayLivePreview({
  overlay,
  compact = false,
}: OverlayLivePreviewProps) {
  const [backdrop, setBackdrop] = useState<PreviewBackdrop>("dark_stage");
  const [selectedSampleToken, setSelectedSampleToken] = useState<{
    lineId: string;
    tokenIndex: number;
  }>({ lineId: "preview-2", tokenIndex: 6 });

  const maxLines = Math.max(1, Math.min(3, overlay.max_lines || 2));
  const visibleLines = useMemo(
    () => PREVIEW_SAMPLE_LINES.slice(PREVIEW_SAMPLE_LINES.length - maxLines),
    [maxLines],
  );

  const clampedOpacity = Math.max(0, Math.min(1, overlay.opacity));
  const showOriginal = overlay.display_mode !== "translated_only";
  const showTranslation = overlay.display_mode !== "original_only";

  // Keep preview proportions authentic; scale gently in compact onboarding card so it fits comfortably.
  const previewScale = compact ? 0.78 : 0.9;
  const effectiveFontSize = Math.max(
    13,
    Math.round(overlay.font_size * previewScale),
  );
  const effectiveRubySize = Math.max(
    9,
    Math.round(overlay.ruby_size * previewScale),
  );
  const translationFontSize =
    overlay.display_mode === "translated_only"
      ? effectiveFontSize
      : Math.max(12, Math.round(effectiveFontSize * 0.68));
  const originalLineMinHeight = Math.ceil(
    effectiveFontSize * 1.32 +
      (overlay.show_furigana ? effectiveRubySize + 5 : 4),
  );

  const customFontFamily = overlay.font_family?.trim() || "";
  const resolvedFontFamily = customFontFamily
    ? `${customFontFamily}, var(--font-jp)`
    : undefined;
  const resolvedTranslationFamily = customFontFamily
    ? `${customFontFamily}, var(--font-sans)`
    : undefined;

  const stageStyle: CSSProperties =
    backdrop === "dark_stage"
      ? {
          background:
            "radial-gradient(circle at 22% 20%, rgba(124, 146, 214, 0.24), transparent 52%), radial-gradient(circle at 80% 25%, rgba(224, 117, 154, 0.18), transparent 48%), linear-gradient(180deg, #131622 0%, #0A0C13 100%)",
        }
      : {
          background:
            "radial-gradient(circle at 26% 18%, rgba(255, 255, 255, 0.92), transparent 55%), radial-gradient(circle at 82% 28%, rgba(214, 228, 250, 0.78), transparent 52%), linear-gradient(180deg, #E8EEF8 0%, #CFD8E8 100%)",
        };

  const cardStyle: CSSProperties = {
    backgroundColor: `rgba(16, 18, 26, ${clampedOpacity.toFixed(2)})`,
    borderColor: overlay.use_accent_highlight
      ? "color-mix(in srgb, var(--overlay-accent) 42%, transparent)"
      : clampedOpacity > 0.08
        ? "rgba(255, 255, 255, 0.16)"
        : "transparent",
    boxShadow:
      clampedOpacity > 0.12
        ? "0 12px 28px -10px rgba(0, 0, 0, 0.50)"
        : "none",
    ["--overlay-ruby-size" as string]: `${effectiveRubySize}px`,
    ["--overlay-ruby-color" as string]: overlay.original_color
      ? `color-mix(in srgb, ${overlay.original_color} 82%, transparent)`
      : "rgba(224, 231, 248, 0.86)",
  };

  return (
    <div className="flex flex-col gap-2">
      <div className="flex flex-wrap items-center justify-between gap-2">
        <span className="text-xs font-medium text-[var(--text-secondary)]">
          悬浮字幕实时预览
          <span className="ml-1.5 font-normal text-[var(--text-muted)]">
            · 点击预览词条可查看推色点词高亮
          </span>
        </span>
        <SegmentedTabs<PreviewBackdrop>
          aria-label="模拟直播画面亮度"
          variant="control"
          value={backdrop}
          onChange={setBackdrop}
          items={[
            {
              value: "dark_stage",
              label: "暗舞台",
              icon: <Moon className="h-3 w-3" strokeWidth={1.5} />,
            },
            {
              value: "bright_scene",
              label: "亮画面",
              icon: <Sun className="h-3 w-3" strokeWidth={1.5} />,
            },
          ]}
        />
      </div>

      {/* Simulated Live Stage Backdrop */}
      <div
        style={stageStyle}
        className={`relative flex w-full flex-col justify-end overflow-hidden rounded-[var(--radius-panel)] border border-[var(--border-strong)] ${
          compact ? "min-h-[146px] p-3 pt-8" : "min-h-[192px] p-4 pt-9"
        }`}
      >
        {/* Subtle Stage Metadata Corner */}
        <div
          className={`pointer-events-none absolute left-3 top-2.5 flex items-center gap-1.5 text-[10.5px] font-medium ${
            backdrop === "dark_stage" ? "text-white/55" : "text-slate-700/70"
          }`}
        >
          <span
            className="inline-block h-1.5 w-1.5 rounded-full"
            style={{ backgroundColor: "var(--overlay-accent)" }}
          />
          <span>
            {backdrop === "dark_stage" ? "模拟舞台暗场画面" : "模拟明亮日常画面"}
          </span>
          <span className="kl-tabular opacity-75">
            · {overlay.font_size}px / {Math.round(clampedOpacity * 100)}% / {maxLines}行
          </span>
        </div>

        {/* Faithful Mini Overlay Subtitle Card */}
        <div
          style={cardStyle}
          className="relative flex w-full flex-col gap-1.5 rounded-[var(--radius-panel)] border px-4 py-2.5 text-white transition-[background-color,border-color] duration-[150ms]"
        >
          {visibleLines.map((line, idx) => {
            const isLatest = idx === visibleLines.length - 1;
            return (
              <div
                key={line.id}
                className={`flex flex-col gap-0.5 ${
                  isLatest ? "opacity-100" : "opacity-85"
                }`}
              >
                {showOriginal && (
                  <div
                    style={{
                      fontSize: `${effectiveFontSize}px`,
                      color: overlay.original_color ?? "#F6F8FD",
                      fontFamily: resolvedFontFamily,
                      minHeight: `${originalLineMinHeight}px`,
                      ...(resolvedFontFamily
                        ? { ["--kl-font-jp-override" as string]: resolvedFontFamily }
                        : {}),
                    }}
                    className="kl-overlay-ruby kl-overlay-text-shadow flex items-baseline break-words font-medium"
                  >
                    <RubyText
                      tokens={line.tokens}
                      showFurigana={overlay.show_furigana}
                      overlayStyle
                      useAccentHighlight={overlay.use_accent_highlight}
                      selectedTokenIndex={
                        selectedSampleToken.lineId === line.id
                          ? selectedSampleToken.tokenIndex
                          : null
                      }
                      onTokenClick={(_token, _event, tokenIndex) =>
                        setSelectedSampleToken({ lineId: line.id, tokenIndex })
                      }
                    />
                  </div>
                )}

                {showTranslation && (
                  <p
                    style={{
                      fontSize: `${translationFontSize}px`,
                      color:
                        overlay.translation_color ??
                        (overlay.display_mode === "translated_only"
                          ? "#F6F8FD"
                          : "rgba(218, 225, 244, 0.90)"),
                      fontFamily: resolvedTranslationFamily,
                    }}
                    className="kl-overlay-text-shadow break-words leading-snug font-normal"
                  >
                    {line.translation}
                  </p>
                )}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
