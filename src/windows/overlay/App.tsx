import { useCallback, useEffect, useState } from "react";
import { EyeOff, Sparkles } from "lucide-react";
import {
  RubyText,
  type RubyToken,
  useThemeSync,
} from "@/design-system";
import { type AppConfig, type OverlaySettings, ipc } from "@/lib/ipc";

const DEFAULT_OVERLAY: OverlaySettings = {
  font_size: 24,
  ruby_size: 12,
  opacity: 0.84,
  max_lines: 2,
  show_furigana: true,
  display_mode: "bilingual",
  click_through_locked: false,
  font_family: null,
  original_color: null,
  translation_color: null,
  use_accent_highlight: true,
};

const OVERLAY_SAMPLE_TOKENS: RubyToken[] = [
  { text: "次", reading: "つぎ" },
  { text: "の" },
  { text: "曲", reading: "きょく" },
  { text: "は、みんなでペンライト" },
  { text: "振", reading: "ふ" },
  { text: "って" },
  { text: "盛", reading: "も" },
  { text: "り" },
  { text: "上", reading: "あ" },
  { text: "がってね！" },
].map((seg) => ({
  surface: seg.text,
  ruby: [seg],
  lookup_able: Boolean(seg.reading),
}));

export function OverlayApp() {
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [selectedSurface, setSelectedSurface] = useState<string | null>(null);

  const handleRemoteConfig = useCallback((next: AppConfig) => {
    setConfig(next);
  }, []);

  useThemeSync(
    config ? { theme: config.theme, appearance: config.appearance } : null,
    handleRemoteConfig,
  );

  useEffect(() => {
    void ipc
      .configGet()
      .then((cfg) => setConfig(cfg))
      .catch(() => {});
  }, []);

  const overlay = config?.overlay ?? DEFAULT_OVERLAY;
  const showOriginal = overlay.display_mode !== "translated_only";
  const showTranslation = overlay.display_mode !== "original_only";

  return (
    <div
      data-tauri-drag-region
      className="flex h-screen w-screen items-center justify-center bg-transparent p-3"
    >
      <div
        data-tauri-drag-region
        style={{
          backgroundColor: `rgba(16, 18, 26, ${overlay.opacity.toFixed(2)})`,
          borderColor: overlay.use_accent_highlight
            ? "var(--overlay-accent)"
            : "rgba(255, 255, 255, 0.16)",
        }}
        className="flex w-full max-w-2xl flex-col gap-1.5 rounded-[var(--radius-panel)] border px-5 py-3 text-white shadow-[var(--shadow-window)] backdrop-blur-md transition-[border-color,background-color] duration-[150ms]"
      >
        <div
          data-tauri-drag-region
          className="flex items-center justify-between border-b border-white/10 pb-1.5 text-[11px] text-white/75"
        >
          <span
            className="inline-flex items-center gap-1.5 rounded-full px-2 py-0.5 font-medium"
            style={{
              backgroundColor: "var(--overlay-soft)",
              color: "var(--overlay-accent)",
            }}
          >
            <Sparkles className="h-3 w-3" strokeWidth={1.5} />
            <span>KotobaLive 悬浮字幕 · 主题与推色已实时同步</span>
          </span>
          <button
            type="button"
            onClick={() => void ipc.overlayToggleVisibility(false)}
            className="inline-flex items-center gap-1 rounded px-1.5 py-0.5 text-[11px] text-white/80 hover:bg-white/10 cursor-pointer"
          >
            <EyeOff className="h-3 w-3" strokeWidth={1.5} />
            <span>隐藏</span>
          </button>
        </div>

        {showOriginal && (
          <div
            style={{
              fontSize: `${overlay.font_size}px`,
              color: overlay.original_color ?? "#FFFFFF",
              fontFamily: overlay.font_family ?? undefined,
            }}
            className="font-medium drop-shadow-[0_1px_2px_rgba(0,0,0,0.45)]"
          >
            <RubyText
              tokens={OVERLAY_SAMPLE_TOKENS}
              showFurigana={overlay.show_furigana}
              selectedSurface={selectedSurface}
              overlayStyle
              onTokenClick={(token) => setSelectedSurface(token.surface)}
            />
          </div>
        )}

        {showTranslation && (
          <p
            style={{ color: overlay.translation_color ?? "rgba(235, 240, 252, 0.9)" }}
            className="text-sm leading-snug"
          >
            下一首歌请大家一起挥舞应援棒嗨起来吧！
          </p>
        )}
      </div>
    </div>
  );
}
