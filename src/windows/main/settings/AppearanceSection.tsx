import { useCallback, useEffect, useRef, useState } from "react";
import { Monitor, Moon, RotateCcw, Sun } from "lucide-react";
import {
  Button,
  Input,
  type ResolvedThemeMode,
  SegmentedTabs,
  Select,
  Switch,
} from "@/design-system";
import {
  type AppConfig,
  type ConfigPatch,
  type OverlaySettings,
  type OverlaySettingsPatch,
  type SubtitleDisplayMode,
  type ThemeMode,
  parseAppError,
} from "@/lib/ipc";
import { AccentPalettePicker, OverlayLivePreview } from "./shared";
import { FONT_FAMILY_PRESETS } from "./types";

export interface AppearanceSectionProps {
  isActive?: boolean;
  config: AppConfig;
  resolvedThemeMode: ResolvedThemeMode;
  onSetTheme: (theme: ThemeMode) => Promise<AppConfig>;
  onPatchOverlay: (patch: OverlaySettingsPatch) => Promise<AppConfig>;
  onPatchConfig: (patch: ConfigPatch) => Promise<AppConfig>;
  onNotice: (status: string | null, error?: string | null) => void;
}

const KNOWN_FONT_VALUES = new Set<string>(
  FONT_FAMILY_PRESETS.filter((p) => p.value !== "__custom__").map((p) => p.value),
);

export function AppearanceSection({
  isActive = true,
  config,
  resolvedThemeMode,
  onSetTheme,
  onPatchOverlay,
  onPatchConfig,
  onNotice,
}: AppearanceSectionProps) {
  // Optimistic local mirror for silky-smooth slider / color picker dragging
  const [overlayDraft, setOverlayDraft] = useState<OverlaySettings>(
    config.overlay,
  );
  const [customFontMode, setCustomFontMode] = useState<boolean>(() => {
    const cur = config.overlay.font_family ?? "";
    return cur.length > 0 && !KNOWN_FONT_VALUES.has(cur);
  });

  const saveTimerRef = useRef<number | null>(null);
  const pendingOverlayPatchRef = useRef<OverlaySettingsPatch>({});
  const latestOverlayRef = useRef<OverlaySettings>(config.overlay);
  latestOverlayRef.current = config.overlay;
  const syncedOverlayKeyRef = useRef<string>(JSON.stringify(config.overlay));

  const overlayKey = JSON.stringify(config.overlay);
  useEffect(() => {
    if (overlayKey === syncedOverlayKeyRef.current) return;
    syncedOverlayKeyRef.current = overlayKey;
    setOverlayDraft({
      ...config.overlay,
      ...pendingOverlayPatchRef.current,
    });
    const cur = config.overlay.font_family ?? "";
    if (cur.length > 0 && !KNOWN_FONT_VALUES.has(cur)) {
      setCustomFontMode(true);
    }
  }, [config.overlay, overlayKey]);

  const flushPendingOverlayPatch = useCallback(() => {
    if (saveTimerRef.current !== null) {
      window.clearTimeout(saveTimerRef.current);
      saveTimerRef.current = null;
    }
    const patch = pendingOverlayPatchRef.current;
    if (Object.keys(patch).length === 0) return;
    pendingOverlayPatchRef.current = {};
    void onPatchOverlay(patch).catch((err) => {
      setOverlayDraft({
        ...latestOverlayRef.current,
        ...pendingOverlayPatchRef.current,
      });
      onNotice(null, `保存悬浮窗外观配置失败：${parseAppError(err).message}`);
    });
  }, [onNotice, onPatchOverlay]);

  const flushRef = useRef(flushPendingOverlayPatch);
  flushRef.current = flushPendingOverlayPatch;

  // Flush any pending debounced slider/font edits on section switch or unmount.
  useEffect(() => {
    if (!isActive) {
      flushRef.current();
    }
  }, [isActive]);

  useEffect(() => {
    return () => {
      flushRef.current();
    };
  }, []);

  const commitOverlayPatch = useCallback(
    (patch: OverlaySettingsPatch, immediate = false) => {
      setOverlayDraft((prev) => ({ ...prev, ...patch }));
      pendingOverlayPatchRef.current = {
        ...pendingOverlayPatchRef.current,
        ...patch,
      };

      if (immediate) {
        flushPendingOverlayPatch();
      } else {
        if (saveTimerRef.current !== null) {
          window.clearTimeout(saveTimerRef.current);
        }
        saveTimerRef.current = window.setTimeout(() => {
          saveTimerRef.current = null;
          flushPendingOverlayPatch();
        }, 120);
      }
    },
    [flushPendingOverlayPatch],
  );

  const handleThemeChange = (theme: ThemeMode) => {
    void onSetTheme(theme).catch((err) => {
      onNotice(null, `切换主题失败：${parseAppError(err).message}`);
    });
  };

  const handleReducedMotionChange = (reduced_motion: boolean) => {
    void onPatchConfig({
      appearance: { reduced_motion },
    }).catch((err) => {
      onNotice(null, `保存动态效果偏好失败：${parseAppError(err).message}`);
    });
  };

  const handleAccentChange = (next: {
    accent_preset: string;
    accent_custom_hex: string;
  }) => {
    void onPatchConfig({
      appearance: {
        accent_preset: next.accent_preset,
        accent_custom_hex: next.accent_custom_hex,
      },
    }).catch((err) => {
      onNotice(null, `保存推色配置失败：${parseAppError(err).message}`);
    });
  };

  const fontSelectValue = customFontMode
    ? "__custom__"
    : KNOWN_FONT_VALUES.has(overlayDraft.font_family ?? "")
      ? (overlayDraft.font_family ?? "")
      : "__custom__";

  return (
    <div className="flex flex-col gap-5">
      {/* Group 1: Theme Mode & Motion Preference */}
      <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="border-b border-[var(--border-subtle)] px-4 py-3">
          <h2 className="text-sm font-semibold text-[var(--text-primary)]">
            主题模式与推色
          </h2>
          <p className="mt-0.5 text-xs text-[var(--text-muted)]">
            主控台、伴随条与悬浮字幕窗跨窗口即时同步，推色自动经 OKLCH 对比度护栏平衡。
          </p>
        </div>

        <div className="flex flex-col gap-4 px-4 py-4">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="flex flex-col gap-1.5">
              <span className="text-xs font-medium text-[var(--text-secondary)]">
                界面明暗模式
              </span>
              <SegmentedTabs<ThemeMode>
                aria-label="界面明暗模式"
                variant="control"
                value={config.theme}
                onChange={handleThemeChange}
                items={[
                  {
                    value: "system",
                    label: "跟随系统",
                    icon: <Monitor className="h-3.5 w-3.5" strokeWidth={1.5} />,
                  },
                  {
                    value: "light",
                    label: "星幕浅色",
                    icon: <Sun className="h-3.5 w-3.5" strokeWidth={1.5} />,
                  },
                  {
                    value: "dark",
                    label: "夜幕深色",
                    icon: <Moon className="h-3.5 w-3.5" strokeWidth={1.5} />,
                  },
                ]}
              />
            </div>

            <Switch
              checked={config.appearance.reduced_motion}
              onChange={handleReducedMotionChange}
              label="减弱动态效果"
              description="停止呼吸点脉动与过渡位移，同步系统减弱动画偏好"
            />
          </div>

          <div className="border-t border-[var(--border-subtle)] pt-4">
            <div className="mb-2 flex items-center justify-between gap-2">
              <span className="text-xs font-medium text-[var(--text-secondary)]">
                推色（Oshi Accent）· 8 组日系预设 + 自由 HEX
              </span>
            </div>
            <AccentPalettePicker
              accentPreset={config.appearance.accent_preset}
              accentCustomHex={config.appearance.accent_custom_hex}
              resolvedThemeMode={resolvedThemeMode}
              onChange={handleAccentChange}
            />
          </div>
        </div>
      </section>

      {/* Group 2: Live Overlay Visual Preview & Real-time Controls */}
      <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="border-b border-[var(--border-subtle)] px-4 py-3">
          <h2 className="text-sm font-semibold text-[var(--text-primary)]">
            悬浮字幕外观与实时预览
          </h2>
          <p className="mt-0.5 text-xs text-[var(--text-muted)]">
            所有调节所见即所得，保存后即时联动桌面悬浮字幕窗口，无需重启。
          </p>
        </div>

        <div className="flex flex-col gap-5 px-4 py-4">
          <OverlayLivePreview overlay={overlayDraft} />

          {/* Display Mode SSOT + Max Lines */}
          <div className="grid grid-cols-1 gap-4 border-t border-[var(--border-subtle)] pt-4 md:grid-cols-2">
            <div className="flex flex-col gap-1.5">
              <span className="text-xs font-medium text-[var(--text-secondary)]">
                字幕显示模式（全局唯一状态）
              </span>
              <SegmentedTabs<SubtitleDisplayMode>
                aria-label="悬浮字幕显示模式"
                variant="control"
                value={overlayDraft.display_mode}
                onChange={(display_mode) =>
                  commitOverlayPatch({ display_mode }, true)
                }
                items={[
                  { value: "bilingual", label: "双语对照" },
                  { value: "original_only", label: "仅日语原文" },
                  { value: "translated_only", label: "仅中文译文" },
                ]}
              />
            </div>

            <div className="flex flex-col gap-1.5">
              <span className="text-xs font-medium text-[var(--text-secondary)]">
                最大同屏行数
              </span>
              <SegmentedTabs<string>
                aria-label="最大同屏行数"
                variant="control"
                value={String(overlayDraft.max_lines)}
                onChange={(val) =>
                  commitOverlayPatch({ max_lines: Number(val) }, true)
                }
                items={[
                  { value: "1", label: "1 行 · 防遮挡" },
                  { value: "2", label: "2 行 · 均衡" },
                  { value: "3", label: "3 行 · 对照学习" },
                ]}
              />
            </div>
          </div>

          {/* Font Family */}
          <div className="grid grid-cols-1 gap-3 border-t border-[var(--border-subtle)] pt-4 sm:grid-cols-2">
            <Select
              label="字幕字体族"
              value={fontSelectValue}
              onChange={(e) => {
                const val = e.target.value;
                if (val === "__custom__") {
                  setCustomFontMode(true);
                } else {
                  setCustomFontMode(false);
                  commitOverlayPatch({ font_family: val || null }, true);
                }
              }}
              options={[...FONT_FAMILY_PRESETS]}
            />

            {customFontMode ? (
              <Input
                label="自定义字体名称（CSS font-family）"
                placeholder='例如 "Sarasa Gothic J", "Noto Sans JP"'
                value={overlayDraft.font_family ?? ""}
                onChange={(e) =>
                  commitOverlayPatch({
                    font_family: e.target.value.trim() ? e.target.value : null,
                  })
                }
              />
            ) : (
              <div className="flex flex-col justify-end pb-1 text-xs text-[var(--text-muted)]">
                留空或选系统默认时，将优先使用清晰的无衬线日文字体与汉字假名排布。
              </div>
            )}
          </div>

          {/* Font Size / Ruby Size / Opacity Sliders */}
          <div className="grid grid-cols-1 gap-4 border-t border-[var(--border-subtle)] pt-4 sm:grid-cols-3">
            <label className="flex flex-col gap-1.5 text-xs">
              <span className="kl-tabular flex items-center justify-between text-[var(--text-secondary)]">
                <span>原文字号</span>
                <span className="kl-font-mono text-[var(--text-primary)]">
                  {overlayDraft.font_size}px
                </span>
              </span>
              <input
                type="range"
                min={16}
                max={40}
                step={1}
                value={overlayDraft.font_size}
                onChange={(e) =>
                  commitOverlayPatch({ font_size: Number(e.target.value) })
                }
                className="accent-[var(--accent-solid)]"
              />
            </label>

            <label className="flex flex-col gap-1.5 text-xs">
              <span className="kl-tabular flex items-center justify-between text-[var(--text-secondary)]">
                <span>假名（Ruby）字号</span>
                <span className="kl-font-mono text-[var(--text-primary)]">
                  {overlayDraft.ruby_size}px
                </span>
              </span>
              <input
                type="range"
                min={9}
                max={20}
                step={1}
                value={overlayDraft.ruby_size}
                onChange={(e) =>
                  commitOverlayPatch({ ruby_size: Number(e.target.value) })
                }
                className="accent-[var(--accent-solid)]"
              />
            </label>

            <label className="flex flex-col gap-1.5 text-xs">
              <span className="kl-tabular flex items-center justify-between text-[var(--text-secondary)]">
                <span>字幕底板不透明度</span>
                <span className="kl-font-mono text-[var(--text-primary)]">
                  {Math.round(overlayDraft.opacity * 100)}%
                </span>
              </span>
              <input
                type="range"
                min={0}
                max={100}
                step={2}
                value={Math.round(overlayDraft.opacity * 100)}
                onChange={(e) =>
                  commitOverlayPatch({ opacity: Number(e.target.value) / 100 })
                }
                className="accent-[var(--accent-solid)]"
              />
            </label>
          </div>

          {/* Original & Translation Custom Colors with 1-Click Reset */}
          <div className="grid grid-cols-1 gap-4 border-t border-[var(--border-subtle)] pt-4 sm:grid-cols-2">
            <div className="flex items-center justify-between gap-2 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-3 py-2">
              <div className="flex items-center gap-2.5">
                <label className="relative flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center overflow-hidden rounded-[6px] border border-[var(--border-strong)]">
                  <span
                    className="h-full w-full"
                    style={{
                      backgroundColor: overlayDraft.original_color ?? "#F6F8FD",
                    }}
                  />
                  <input
                    type="color"
                    aria-label="选择日语原文颜色"
                    value={overlayDraft.original_color ?? "#F6F8FD"}
                    onChange={(e) =>
                      commitOverlayPatch({
                        original_color: e.target.value.toUpperCase(),
                      })
                    }
                    className="absolute inset-0 cursor-pointer opacity-0"
                  />
                </label>
                <div className="flex flex-col">
                  <span className="text-xs font-medium text-[var(--text-primary)]">
                    日语原文颜色
                  </span>
                  <span className="kl-font-mono text-[11px] text-[var(--text-muted)]">
                    {overlayDraft.original_color ?? "主题默认 (#F6F8FD)"}
                  </span>
                </div>
              </div>
              <Button
                size="sm"
                variant="ghost"
                disabled={overlayDraft.original_color === null}
                leftIcon={<RotateCcw className="h-3 w-3" strokeWidth={1.5} />}
                onClick={() =>
                  commitOverlayPatch({ original_color: null }, true)
                }
              >
                恢复默认
              </Button>
            </div>

            <div className="flex items-center justify-between gap-2 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-3 py-2">
              <div className="flex items-center gap-2.5">
                <label className="relative flex h-6 w-6 shrink-0 cursor-pointer items-center justify-center overflow-hidden rounded-[6px] border border-[var(--border-strong)]">
                  <span
                    className="h-full w-full"
                    style={{
                      backgroundColor:
                        overlayDraft.translation_color ?? "#DAE1F4",
                    }}
                  />
                  <input
                    type="color"
                    aria-label="选择译文颜色"
                    value={overlayDraft.translation_color ?? "#DAE1F4"}
                    onChange={(e) =>
                      commitOverlayPatch({
                        translation_color: e.target.value.toUpperCase(),
                      })
                    }
                    className="absolute inset-0 cursor-pointer opacity-0"
                  />
                </label>
                <div className="flex flex-col">
                  <span className="text-xs font-medium text-[var(--text-primary)]">
                    译文颜色
                  </span>
                  <span className="kl-font-mono text-[11px] text-[var(--text-muted)]">
                    {overlayDraft.translation_color ?? "主题默认 (柔白)"}
                  </span>
                </div>
              </div>
              <Button
                size="sm"
                variant="ghost"
                disabled={overlayDraft.translation_color === null}
                leftIcon={<RotateCcw className="h-3 w-3" strokeWidth={1.5} />}
                onClick={() =>
                  commitOverlayPatch({ translation_color: null }, true)
                }
              >
                恢复默认
              </Button>
            </div>
          </div>

          {/* Furigana & Accent Highlight Switches */}
          <div className="flex flex-wrap items-center gap-6 border-t border-[var(--border-subtle)] pt-4">
            <Switch
              checked={overlayDraft.show_furigana}
              onChange={(show_furigana) =>
                commitOverlayPatch({ show_furigana }, true)
              }
              label="默认显示汉字假名标注"
              description="仅在汉字片段上方标注平假名读音，不遮挡送假名"
            />
            <Switch
              checked={overlayDraft.use_accent_highlight}
              onChange={(use_accent_highlight) =>
                commitOverlayPatch({ use_accent_highlight }, true)
              }
              label="点词高亮与边框跟随推色"
              description="悬停查词下划线、选中词条与悬浮微控条同步当前推色"
            />
          </div>
        </div>
      </section>
    </div>
  );
}
