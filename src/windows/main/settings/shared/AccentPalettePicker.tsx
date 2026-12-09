import { useEffect, useMemo, useRef, useState } from "react";
import { Check, Pipette, ShieldCheck } from "lucide-react";
import {
  Badge,
  OSHI_PRESETS,
  type ResolvedThemeMode,
  deriveAccentPalette,
  normalizeHex,
} from "@/design-system";

export interface AccentPalettePickerProps {
  accentPreset: string;
  accentCustomHex: string;
  resolvedThemeMode: ResolvedThemeMode;
  onChange: (next: { accent_preset: string; accent_custom_hex: string }) => void;
  compact?: boolean;
}

const HEX_PATTERN = /^#?[0-9a-fA-F]{6}$/;

export function AccentPalettePicker({
  accentPreset,
  accentCustomHex,
  resolvedThemeMode,
  onChange,
  compact = false,
}: AccentPalettePickerProps) {
  const normalizedCustom = useMemo(
    () => normalizeHex(accentCustomHex, "#E0759A"),
    [accentCustomHex],
  );
  const [hexDraft, setHexDraft] = useState(normalizedCustom);
  const [isHexFocused, setIsHexFocused] = useState(false);
  const isHexFocusedRef = useRef(false);

  useEffect(() => {
    if (!isHexFocusedRef.current) {
      setHexDraft(normalizedCustom);
    }
  }, [normalizedCustom]);

  const palette = useMemo(
    () =>
      deriveAccentPalette({
        presetId: accentPreset || "shiro",
        customHex: normalizedCustom,
        mode: resolvedThemeMode,
      }),
    [accentPreset, normalizedCustom, resolvedThemeMode],
  );

  const isCustomActive = accentPreset === "custom";
  const passesAa = palette.solidContrast >= 4.5 && palette.textContrast >= 4.5;

  const commitCustomHex = (raw: string) => {
    setHexDraft(raw);
    if (HEX_PATTERN.test(raw.trim())) {
      const clean = normalizeHex(raw, normalizedCustom);
      onChange({
        accent_preset: "custom",
        accent_custom_hex: clean,
      });
    }
  };

  return (
    <div className="flex flex-col gap-3">
      {/* 8 Oshi Presets + Custom Swatch */}
      <div
        className={`grid gap-2 ${
          compact
            ? "grid-cols-3 sm:grid-cols-5"
            : "grid-cols-2 sm:grid-cols-3 md:grid-cols-5"
        }`}
      >
        {OSHI_PRESETS.map((preset) => {
          const active = accentPreset === preset.id;
          const swatchStyle = preset.isShiro
            ? {
                background:
                  resolvedThemeMode === "dark"
                    ? "linear-gradient(135deg, #F6F7FB 0%, #D9DDE8 100%)"
                    : "linear-gradient(135deg, #FFFFFF 0%, #D6DCE8 100%)",
                borderColor:
                  resolvedThemeMode === "dark"
                    ? "rgba(255,255,255,0.45)"
                    : "rgba(44,48,57,0.32)",
              }
            : {
                backgroundColor: preset.hex,
                borderColor: "rgba(0,0,0,0.12)",
              };

          return (
            <button
              key={preset.id}
              type="button"
              aria-pressed={active}
              onClick={() =>
                onChange({
                  accent_preset: preset.id,
                  accent_custom_hex: normalizedCustom,
                })
              }
              className={`group flex items-center gap-2 rounded-[var(--radius-control)] border px-2.5 py-2 text-left transition-[background-color,border-color] duration-[130ms] cursor-pointer ${
                active
                  ? "border-[var(--accent-border)] bg-[var(--accent-soft)]"
                  : "border-[var(--border-subtle)] bg-[var(--bg-surface)] hover:border-[var(--border-strong)] hover:bg-[var(--bg-subtle)]"
              }`}
            >
              <span
                style={swatchStyle}
                className="relative flex h-5 w-5 shrink-0 items-center justify-center rounded-full border"
              >
                {active && (
                  <Check
                    className="h-3 w-3"
                    strokeWidth={2.2}
                    style={{
                      color:
                        preset.isShiro || preset.id === "himawari"
                          ? "#14161B"
                          : "#FFFFFF",
                    }}
                  />
                )}
              </span>
              <span className="min-w-0 flex-1">
                <span
                  className={`block truncate text-xs font-medium ${
                    active
                      ? "text-[var(--accent-text)]"
                      : "text-[var(--text-primary)]"
                  }`}
                >
                  {preset.isShiro ? `${preset.name} 🤍` : preset.name}
                </span>
                {!compact && (
                  <span className="kl-font-jp block truncate text-[10.5px] text-[var(--text-muted)]">
                    {preset.jp}
                  </span>
                )}
              </span>
            </button>
          );
        })}

        {/* Custom HEX Trigger / Picker */}
        <label
          className={`flex items-center gap-2 rounded-[var(--radius-control)] border px-2.5 py-2 text-left transition-[background-color,border-color] duration-[130ms] cursor-pointer ${
            isCustomActive
              ? "border-[var(--accent-border)] bg-[var(--accent-soft)]"
              : "border-[var(--border-subtle)] bg-[var(--bg-surface)] hover:border-[var(--border-strong)] hover:bg-[var(--bg-subtle)]"
          }`}
        >
          <span
            style={{ backgroundColor: normalizedCustom }}
            className="relative flex h-5 w-5 shrink-0 items-center justify-center overflow-hidden rounded-full border border-black/15"
          >
            <input
              type="color"
              aria-label="选择自定义推色"
              value={normalizedCustom}
              onChange={(e) => commitCustomHex(e.target.value)}
              className="absolute inset-0 h-full w-full cursor-pointer opacity-0"
            />
            <Pipette
              className="pointer-events-none h-2.5 w-2.5 text-white drop-shadow-[0_1px_1px_rgba(0,0,0,0.6)]"
              strokeWidth={1.8}
            />
          </span>
          <span className="min-w-0 flex-1">
            <span
              className={`block truncate text-xs font-medium ${
                isCustomActive
                  ? "text-[var(--accent-text)]"
                  : "text-[var(--text-primary)]"
              }`}
            >
              自定义
            </span>
            {!compact && (
              <span className="kl-font-mono block truncate text-[10.5px] text-[var(--text-muted)]">
                {normalizedCustom}
              </span>
            )}
          </span>
        </label>
      </div>

      {/* Custom HEX Direct Entry + Live OKLCH WCAG AA Contrast Guardrail */}
      <div className="flex flex-wrap items-center justify-between gap-2.5 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-3 py-2">
        <div className="flex flex-wrap items-center gap-2">
          <span className="inline-flex items-center gap-1 text-xs font-medium text-[var(--text-secondary)]">
            <ShieldCheck
              className="h-3.5 w-3.5 text-[var(--accent-text)]"
              strokeWidth={1.5}
            />
            <span>{palette.guardrailNote}</span>
          </span>
          <Badge tone={passesAa ? "live" : "warn"}>
            实底 {palette.solidContrast.toFixed(1)}:1
          </Badge>
          <Badge tone={palette.textContrast >= 4.5 ? "accent" : "warn"}>
            文字 {palette.textContrast.toFixed(1)}:1
          </Badge>
        </div>

        <div className="flex items-center gap-1.5">
          <span className="text-[11px] text-[var(--text-muted)]">HEX</span>
          <input
            type="text"
            aria-label="自定义推色 HEX 色值"
            value={isHexFocused || isCustomActive ? hexDraft : palette.seedHex}
            onFocus={() => {
              isHexFocusedRef.current = true;
              setIsHexFocused(true);
              setHexDraft(isCustomActive ? hexDraft : palette.seedHex);
            }}
            onChange={(e) => commitCustomHex(e.target.value)}
            onBlur={() => {
              isHexFocusedRef.current = false;
              setIsHexFocused(false);
              if (HEX_PATTERN.test(hexDraft.trim())) {
                setHexDraft(normalizeHex(hexDraft, normalizedCustom));
              } else {
                setHexDraft(normalizedCustom);
              }
            }}
            placeholder="#E0759A"
            maxLength={7}
            className="kl-font-mono h-6 w-[78px] rounded-[6px] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2 text-[11.5px] text-[var(--text-primary)] focus:border-[var(--accent-border)] focus:outline-none"
          />
          <span
            title={`实底派生色 ${palette.solid}`}
            style={{
              backgroundColor: palette.solid,
              color: palette.onSolid,
            }}
            className="inline-flex h-6 items-center rounded-[6px] px-2 text-[10.5px] font-semibold"
          >
            主按钮
          </span>
        </div>
      </div>
    </div>
  );
}
