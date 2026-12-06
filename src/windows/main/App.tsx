import { useCallback, useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  AudioLines,
  Bookmark,
  Check,
  Eye,
  EyeOff,
  Lock,
  Maximize2,
  Minimize2,
  Monitor,
  Moon,
  Palette,
  Radio,
  RefreshCw,
  Sliders,
  Sparkles,
  Sun,
  Unlock,
  Volume2,
} from "lucide-react";
import {
  Badge,
  Button,
  Collapsible,
  Dialog,
  EmptyState,
  IconButton,
  Input,
  Kbd,
  LiveDot,
  OSHI_PRESETS,
  Popover,
  RubyText,
  type RubyToken,
  ScrollArea,
  SegmentedTabs,
  Select,
  Switch,
  Toast,
  broadcastThemePreview,
  normalizeHex,
  useThemeSync,
} from "@/design-system";
import {
  type AppConfig,
  type SubtitleDisplayMode,
  type ThemeMode,
  ipc,
} from "@/lib/ipc";
import { useAppStore } from "@/stores/appStore";
import { AudioCapturePanel } from "./AudioCapturePanel";

const FALLBACK_CONFIG: AppConfig = {
  theme: "system",
  appearance: {
    accent_preset: "shiro",
    accent_custom_hex: "#E0759A",
    reduced_motion: false,
    onboarding_completed: false,
  },
  asr: {
    provider: "local_whisper",
    local_backend: "auto",
    local_model: "kotoba-whisper-v2-q5_0",
    language: "ja",
    vad: {
      threshold: 0.5,
      min_speech_ms: 250,
      min_silence_ms: 450,
      max_speech_ms: 15000,
    },
    deepgram: {
      base_url: "wss://api.deepgram.com/v1/listen",
      api_key: "",
      model: "nova-3",
      endpointing_ms: 300,
      enable_keyterms: true,
    },
    openai_compat: {
      base_url: "https://api.openai.com/v1",
      api_key: "",
      model: "whisper-1",
      timeout_ms: 20000,
    },
  },
  translation: {
    enabled: true,
    target_language: "zh-CN",
    realtime_model: {
      id: "realtime-default",
      name: "实时字幕翻译",
      base_url: "https://api.openai.com/v1",
      api_key: "",
      model: "gpt-4o-mini",
      system_prompt: "",
      temperature: 0.2,
      top_p: 0.95,
      max_tokens: 256,
      timeout_ms: 15000,
      context_window_sentences: 4,
    },
    explain_model: {
      id: "explain-default",
      name: "AI 语境解析",
      base_url: "https://api.openai.com/v1",
      api_key: "",
      model: "gpt-4o-mini",
      system_prompt: "",
      temperature: 0.3,
      top_p: 0.95,
      max_tokens: 512,
      timeout_ms: 20000,
      context_window_sentences: 2,
    },
    explain_follows_realtime: false,
    providers: [],
  },
  overlay: {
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
  },
  shortcuts: {
    toggle_overlay: "Alt+Shift+O",
    toggle_click_through_lock: "Alt+Shift+L",
    toggle_capture: "Alt+Shift+R",
  },
  storage: {
    audio_cache_max_mb: 512,
    retain_session_audio: true,
  },
  scene_presets: [
    {
      id: "idol_live",
      name: "偶像直播",
      icon: "sparkles",
      is_builtin: true,
      preferred_audio_mode: "process",
      glossary_profile_id: null,
      display_mode: "bilingual",
      show_furigana: true,
      translation_enabled: true,
      overlay_opacity: 0.84,
      overlay_max_lines: 2,
      overlay_font_size: 24,
      lock_click_through_on_start: false,
      asr_provider_override: null,
      source_language_override: null,
      target_language_override: null,
      translation_provider_override: null,
      translation_model_override: null,
      system_prompt_override: null,
    },
  ],
  active_scene_preset_id: "idol_live",
};

const SAMPLE_TOKENS: RubyToken[] = [
  {
    surface: "もし",
    ruby: [{ text: "もし" }],
    lookup_able: false,
  },
  {
    surface: "歌詞",
    lemma: "歌詞",
    reading: "かし",
    pos: "名詞",
    ruby: [{ text: "歌詞", reading: "かし" }],
    lookup_able: true,
  },
  { surface: "を", ruby: [{ text: "を" }], lookup_able: false },
  {
    surface: "思い出せなかったら",
    lemma: "思い出す",
    reading: "おもいだす",
    pos: "五段動詞",
    ruby: [
      { text: "思", reading: "おも" },
      { text: "い" },
      { text: "出", reading: "だ" },
      { text: "せなかったら" },
    ],
    lookup_able: true,
  },
  {
    surface: "どうしようって、",
    ruby: [{ text: "どうしようって、" }],
    lookup_able: false,
  },
  {
    surface: "裏",
    lemma: "裏",
    reading: "うら",
    pos: "名詞",
    ruby: [{ text: "裏", reading: "うら" }],
    lookup_able: true,
  },
  { surface: "でずっと", ruby: [{ text: "でずっと" }], lookup_able: false },
  {
    surface: "深呼吸",
    lemma: "深呼吸",
    reading: "しんこきゅう",
    pos: "名詞・サ変",
    ruby: [{ text: "深呼吸", reading: "しんこきゅう" }],
    lookup_able: true,
  },
  { surface: "してた。", ruby: [{ text: "してた。" }], lookup_able: false },
];

type PreviewTab = "audio" | "accent" | "primitives" | "presets";

export function MainApp() {
  const {
    health,
    config,
    overlayVisible,
    overlayLocked,
    statusMessage,
    errorMessage,
    bootstrap,
    setOverlayVisible,
    setOverlayLocked,
    saveConfig,
    setNotice,
  } = useAppStore();

  const [draft, setDraft] = useState<AppConfig>(FALLBACK_CONFIG);
  const [activeTab, setActiveTab] = useState<PreviewTab>("audio");
  const [companionMode, setCompanionMode] = useState(false);
  const [selectedToken, setSelectedToken] = useState<RubyToken | null>(
    SAMPLE_TOKENS[3] ?? null,
  );
  const [popoverOpen, setPopoverOpen] = useState(false);
  const [dialogOpen, setDialogOpen] = useState(false);
  const [demoInput, setDemoInput] = useState("星屑パレット");
  const [demoSource, setDemoSource] = useState("process");
  const [saving, setSaving] = useState(false);

  const handleRemoteConfig = useCallback((next: AppConfig) => {
    setDraft(next);
  }, []);

  const { resolvedMode, palette } = useThemeSync(
    { theme: draft.theme, appearance: draft.appearance },
    handleRemoteConfig,
  );

  useEffect(() => {
    void bootstrap();
    const unlistenVis = listen<boolean>("overlay:visibility", (event) => {
      useAppStore.setState({ overlayVisible: event.payload });
    }).catch(() => () => {});
    const unlistenLock = ipc
      .onOverlayLockState((event) => {
        useAppStore.setState({ overlayLocked: event.locked });
        setDraft((prev) => ({
          ...prev,
          overlay: { ...prev.overlay, click_through_locked: event.locked },
        }));
      })
      .catch(() => () => {});
    return () => {
      void unlistenVis.then((unlisten) => unlisten());
      void unlistenLock.then((unlisten) => unlisten());
    };
  }, [bootstrap]);

  useEffect(() => {
    if (config) {
      setDraft(config);
    }
  }, [config]);

  const updateAndSyncConfig = async (next: AppConfig, persistNow = true) => {
    setDraft(next);
    broadcastThemePreview({
      theme: next.theme,
      appearance: next.appearance,
    });
    if (persistNow && config) {
      setSaving(true);
      try {
        await saveConfig(next);
      } finally {
        setSaving(false);
      }
    }
  };

  if (companionMode) {
    return (
      <div className="flex min-h-screen items-start justify-center bg-[var(--bg-window)] p-4">
        <div className="flex w-full max-w-3xl flex-wrap items-center justify-between gap-3 rounded-[var(--radius-window)] border border-[var(--border-strong)] bg-[var(--bg-surface)] px-3.5 py-2.5 shadow-[var(--shadow-window)]">
          <div className="flex min-w-0 flex-1 items-center gap-2.5">
            <Button variant="primary" size="sm">
              <LiveDot active />
              <span>伴随态预览</span>
            </Button>
            <Badge tone="accent">
              {draft.scene_presets.find(
                (p) => p.id === draft.active_scene_preset_id,
              )?.name ?? "偶像直播"}
            </Badge>
            <div className="min-w-0 flex-1 truncate border-l border-[var(--border-subtle)] pl-2.5 text-xs text-[var(--text-secondary)]">
              方案 A+C 融合双态窗 · 一键收折与展开
            </div>
          </div>
          <div className="flex items-center gap-1.5">
            <Button
              size="sm"
              active={overlayLocked}
              leftIcon={
                overlayLocked ? (
                  <Lock className="h-3.5 w-3.5" strokeWidth={1.5} />
                ) : (
                  <Unlock className="h-3.5 w-3.5" strokeWidth={1.5} />
                )
              }
              onClick={() => void setOverlayLocked(!overlayLocked)}
            >
              {overlayLocked ? "已锁穿透" : "智能悬停"}
            </Button>
            <Button
              size="sm"
              active={overlayVisible}
              leftIcon={
                overlayVisible ? (
                  <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
                ) : (
                  <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
                )
              }
              onClick={() => void setOverlayVisible(!overlayVisible)}
            >
              悬浮窗
            </Button>
            <Button
              size="sm"
              variant="secondary"
              active
              leftIcon={<Maximize2 className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={() => setCompanionMode(false)}
            >
              展开主窗
            </Button>
          </div>
        </div>
      </div>
    );
  }

  return (
    <div className="flex min-h-screen flex-col bg-[var(--bg-window)] text-[var(--text-primary)]">
      {/* Top Capsule Navigation Bar (方案 A+C · 无侧栏) */}
      <header className="sticky top-0 z-30 grid h-[50px] grid-cols-[1fr_auto_1fr] items-center gap-3 border-b border-[var(--border-subtle)] bg-[var(--bg-window)] px-4">
        <div className="flex min-w-0 items-center gap-2.5">
          <span className="flex h-6 w-6 shrink-0 items-center justify-center rounded-[7px] bg-[var(--accent-solid)] text-[var(--accent-on-solid)]">
            <AudioLines className="h-3.5 w-3.5" strokeWidth={1.7} />
          </span>
          <span className="text-[13.5px] font-semibold tracking-tight">
            KotobaLive
          </span>
          <LiveDot active />
          <Badge tone="neutral" className="hidden sm:inline-flex">
            T02 Design System
          </Badge>
        </div>

        <SegmentedTabs<PreviewTab>
          aria-label="Design System 验证分组"
          value={activeTab}
          onChange={setActiveTab}
          items={[
            {
              value: "audio",
              label: "音频捕获",
              icon: <Radio className="h-3.5 w-3.5" strokeWidth={1.5} />,
            },
            {
              value: "accent",
              label: "推色与同步",
              icon: <Palette className="h-3.5 w-3.5" strokeWidth={1.5} />,
            },
            {
              value: "primitives",
              label: "组件原语",
              icon: <Sliders className="h-3.5 w-3.5" strokeWidth={1.5} />,
            },
            {
              value: "presets",
              label: "场景契约",
              icon: <Sparkles className="h-3.5 w-3.5" strokeWidth={1.5} />,
              badge: draft.scene_presets.length,
            },
          ]}
        />

        <div className="flex items-center justify-end gap-2">
          <Button
            size="sm"
            variant="secondary"
            leftIcon={<Minimize2 className="h-3.5 w-3.5" strokeWidth={1.5} />}
            onClick={() => setCompanionMode(true)}
          >
            收折为伴随条
          </Button>
          <Button
            size="sm"
            variant="secondary"
            active={overlayLocked}
            title={`切换全穿透锁定（全局热键 ${draft.shortcuts.toggle_click_through_lock}）`}
            leftIcon={
              overlayLocked ? (
                <Lock className="h-3.5 w-3.5" strokeWidth={1.5} />
              ) : (
                <Unlock className="h-3.5 w-3.5" strokeWidth={1.5} />
              )
            }
            onClick={() => void setOverlayLocked(!overlayLocked)}
          >
            {overlayLocked ? "已锁穿透" : "智能悬停"}
          </Button>
          <Button
            size="sm"
            variant={overlayVisible ? "secondary" : "primary"}
            active={overlayVisible}
            leftIcon={
              overlayVisible ? (
                <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
              ) : (
                <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
              )
            }
            onClick={() => void setOverlayVisible(!overlayVisible)}
          >
            {overlayVisible ? "隐藏悬浮窗" : "显示悬浮窗"}
          </Button>
        </div>
      </header>

      <main className="mx-auto flex w-full max-w-4xl flex-1 flex-col gap-4 p-5">
        <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-[var(--text-secondary)]">
          <span>
            方案 A+C（融合双态窗） × 星幕柔和 ·{" "}
            {health
              ? `v${health.version} · ${health.os_name} (${health.os_version})`
              : "浏览器预览模式"}
          </span>
          <div className="flex items-center gap-2">
            <Badge tone="live">
              按钮 {palette.solidContrast.toFixed(1)}:1 · 文字{" "}
              {palette.textContrast.toFixed(1)}:1
            </Badge>
            <IconButton
              aria-label="刷新后端状态"
              size="sm"
              subtle
              onClick={() => void bootstrap()}
            >
              <RefreshCw className="h-3.5 w-3.5" strokeWidth={1.5} />
            </IconButton>
          </div>
        </div>

        {activeTab === "audio" && (
          <AudioCapturePanel onNotice={setNotice} />
        )}

        {activeTab === "accent" && (
          <section className="flex flex-col gap-4">
            <div className="flex flex-col gap-4 rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-4">
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div>
                  <h2 className="text-sm font-semibold">主题模式与推色护栏</h2>
                  <p className="mt-0.5 text-xs text-[var(--text-secondary)]">
                    当前生效：{resolvedMode === "dark" ? "深色" : "浅色"} ·{" "}
                    {palette.guardrailNote}（实时同步至悬浮窗）
                  </p>
                </div>
                <SegmentedTabs<ThemeMode>
                  aria-label="主题模式"
                  variant="control"
                  value={draft.theme}
                  onChange={(theme) =>
                    void updateAndSyncConfig({ ...draft, theme })
                  }
                  items={[
                    {
                      value: "system",
                      label: "跟随系统",
                      icon: (
                        <Monitor className="h-3.5 w-3.5" strokeWidth={1.5} />
                      ),
                    },
                    {
                      value: "light",
                      label: "浅色",
                      icon: <Sun className="h-3.5 w-3.5" strokeWidth={1.5} />,
                    },
                    {
                      value: "dark",
                      label: "深色",
                      icon: <Moon className="h-3.5 w-3.5" strokeWidth={1.5} />,
                    },
                  ]}
                />
              </div>

              <div className="flex flex-wrap items-center gap-2">
                {OSHI_PRESETS.map((preset) => {
                  const isActive = draft.appearance.accent_preset === preset.id;
                  return (
                    <button
                      key={preset.id}
                      type="button"
                      onClick={() =>
                        void updateAndSyncConfig({
                          ...draft,
                          appearance: {
                            ...draft.appearance,
                            accent_preset: preset.id,
                          },
                        })
                      }
                      className={`inline-flex h-8 items-center gap-2 rounded-full border px-3 text-xs font-medium transition-[background-color,border-color,color] duration-[130ms] cursor-pointer ${
                        isActive
                          ? "border-[var(--accent-border)] bg-[var(--accent-soft)] text-[var(--accent-text)]"
                          : "border-[var(--border-subtle)] bg-[var(--bg-window)] text-[var(--text-secondary)] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                      }`}
                    >
                      <span
                        className="h-3 w-3 rounded-full border border-black/20 dark:border-white/25"
                        style={{ backgroundColor: preset.hex }}
                      />
                      <span>{preset.name}</span>
                      {isActive && (
                        <Check className="h-3 w-3" strokeWidth={1.8} />
                      )}
                    </button>
                  );
                })}

                <label
                  className={`inline-flex h-8 items-center gap-2 rounded-full border px-2.5 text-xs ${
                    draft.appearance.accent_preset === "custom"
                      ? "border-[var(--accent-border)] bg-[var(--accent-soft)]"
                      : "border-[var(--border-subtle)] bg-[var(--bg-window)]"
                  }`}
                >
                  <input
                    type="color"
                    aria-label="自定义推色取色器"
                    value={normalizeHex(draft.appearance.accent_custom_hex)}
                    onChange={(e) =>
                      void updateAndSyncConfig(
                        {
                          ...draft,
                          appearance: {
                            ...draft.appearance,
                            accent_preset: "custom",
                            accent_custom_hex: normalizeHex(e.target.value),
                          },
                        },
                        false,
                      )
                    }
                    className="h-4 w-4 cursor-pointer rounded-full border-0 bg-transparent p-0"
                  />
                  <span className="kl-font-mono text-[11.5px]">
                    {normalizeHex(draft.appearance.accent_custom_hex)}
                  </span>
                </label>
              </div>

              <div className="flex flex-wrap items-center justify-between gap-3 border-t border-[var(--border-subtle)] pt-3">
                <Switch
                  checked={draft.appearance.reduced_motion}
                  onChange={(reduced_motion) =>
                    void updateAndSyncConfig({
                      ...draft,
                      appearance: { ...draft.appearance, reduced_motion },
                    })
                  }
                  label="减弱动画效果"
                  description="与系统 prefers-reduced-motion 联动，静止 LiveDot 呼吸与过渡"
                />
                <Button
                  variant="primary"
                  loading={saving}
                  onClick={() => void updateAndSyncConfig(draft, true)}
                >
                  保存并同步悬浮窗
                </Button>
              </div>
            </div>

            <div className="flex flex-col gap-3 rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-4">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <h2 className="text-sm font-semibold">
                    RubyText 假名对齐与悬浮窗模式联动
                  </h2>
                  <p className="mt-0.5 text-xs text-[var(--text-secondary)]">
                    点击任意可查词（如「思い出せなかったら」「深呼吸」）验证点词高亮与原型提示
                  </p>
                </div>
                <SegmentedTabs<SubtitleDisplayMode>
                  aria-label="字幕显示模式"
                  variant="control"
                  value={draft.overlay.display_mode}
                  onChange={(display_mode) =>
                    void updateAndSyncConfig({
                      ...draft,
                      overlay: { ...draft.overlay, display_mode },
                    })
                  }
                  items={[
                    { value: "bilingual", label: "双语" },
                    { value: "original_only", label: "仅原文" },
                    { value: "translated_only", label: "仅译文" },
                  ]}
                />
              </div>

              <ScrollArea
                fadeTop
                className="max-h-36 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-window)] p-3.5"
              >
                <div className="flex items-start justify-between gap-3">
                  <div className="flex flex-col gap-1">
                    {draft.overlay.display_mode !== "translated_only" && (
                      <div className="text-[16px] font-medium">
                        <RubyText
                          tokens={SAMPLE_TOKENS}
                          showFurigana={draft.overlay.show_furigana}
                          selectedSurface={selectedToken?.surface ?? null}
                          onTokenClick={(token) => setSelectedToken(token)}
                        />
                      </div>
                    )}
                    {draft.overlay.display_mode !== "original_only" && (
                      <p className="text-[13px] text-[var(--text-secondary)]">
                        一直在后台深呼吸，想着万一忘词了该怎么办。
                      </p>
                    )}
                  </div>
                  <Switch
                    checked={draft.overlay.show_furigana}
                    onChange={(show_furigana) =>
                      void updateAndSyncConfig({
                        ...draft,
                        overlay: { ...draft.overlay, show_furigana },
                      })
                    }
                    label="假名"
                  />
                </div>
              </ScrollArea>

              <div className="grid grid-cols-1 gap-3 border-t border-[var(--border-subtle)] pt-3 sm:grid-cols-2 lg:grid-cols-4">
                <label className="flex flex-col gap-1 text-xs">
                  <span className="kl-tabular flex items-center justify-between text-[var(--text-secondary)]">
                    <span>字幕字号</span>
                    <span className="kl-font-mono">{draft.overlay.font_size}px</span>
                  </span>
                  <input
                    type="range"
                    min={16}
                    max={40}
                    step={1}
                    value={draft.overlay.font_size}
                    onChange={(e) =>
                      void updateAndSyncConfig({
                        ...draft,
                        overlay: {
                          ...draft.overlay,
                          font_size: Number(e.target.value),
                        },
                      })
                    }
                    className="accent-[var(--accent-solid)]"
                  />
                </label>

                <label className="flex flex-col gap-1 text-xs">
                  <span className="kl-tabular flex items-center justify-between text-[var(--text-secondary)]">
                    <span>假名字号</span>
                    <span className="kl-font-mono">{draft.overlay.ruby_size}px</span>
                  </span>
                  <input
                    type="range"
                    min={9}
                    max={20}
                    step={1}
                    value={draft.overlay.ruby_size}
                    onChange={(e) =>
                      void updateAndSyncConfig({
                        ...draft,
                        overlay: {
                          ...draft.overlay,
                          ruby_size: Number(e.target.value),
                        },
                      })
                    }
                    className="accent-[var(--accent-solid)]"
                  />
                </label>

                <label className="flex flex-col gap-1 text-xs">
                  <span className="kl-tabular flex items-center justify-between text-[var(--text-secondary)]">
                    <span>背景不透明度</span>
                    <span className="kl-font-mono">
                      {Math.round(draft.overlay.opacity * 100)}%
                    </span>
                  </span>
                  <input
                    type="range"
                    min={0}
                    max={100}
                    step={2}
                    value={Math.round(draft.overlay.opacity * 100)}
                    onChange={(e) =>
                      void updateAndSyncConfig({
                        ...draft,
                        overlay: {
                          ...draft.overlay,
                          opacity: Number(e.target.value) / 100,
                        },
                      })
                    }
                    className="accent-[var(--accent-solid)]"
                  />
                </label>

                <Select
                  label="最大显示行数"
                  value={String(draft.overlay.max_lines)}
                  onChange={(e) =>
                    void updateAndSyncConfig({
                      ...draft,
                      overlay: {
                        ...draft.overlay,
                        max_lines: Number(e.target.value),
                      },
                    })
                  }
                  options={[
                    { value: "1", label: "1 行（精简专注）" },
                    { value: "2", label: "2 行（默认平衡）" },
                    { value: "3", label: "3 行（语言学习）" },
                  ]}
                />
              </div>

              <div className="grid grid-cols-1 items-end gap-3 sm:grid-cols-2 lg:grid-cols-4">
                <Select
                  label="字幕字体族"
                  value={draft.overlay.font_family ?? ""}
                  onChange={(e) =>
                    void updateAndSyncConfig({
                      ...draft,
                      overlay: {
                        ...draft.overlay,
                        font_family: e.target.value || null,
                      },
                    })
                  }
                  options={[
                    { value: "", label: "系统默认日文字体" },
                    { value: "Yu Gothic UI", label: "Yu Gothic UI" },
                    { value: "Meiryo", label: "Meiryo" },
                    { value: "BIZ UDPGothic", label: "BIZ UDPGothic" },
                    { value: "Microsoft YaHei UI", label: "Microsoft YaHei UI" },
                  ]}
                />

                <div className="flex flex-col gap-1 text-xs">
                  <span className="text-[var(--text-secondary)]">原文颜色</span>
                  <div className="flex items-center gap-1.5">
                    <input
                      type="color"
                      aria-label="自定义原文颜色"
                      value={normalizeHex(
                        draft.overlay.original_color ?? "#F6F8FD",
                      )}
                      onChange={(e) =>
                        void updateAndSyncConfig({
                          ...draft,
                          overlay: {
                            ...draft.overlay,
                            original_color: normalizeHex(e.target.value),
                          },
                        })
                      }
                      className="h-7 w-7 cursor-pointer rounded border border-[var(--border-subtle)] bg-transparent p-0.5"
                    />
                    <span className="kl-font-mono text-[11px] text-[var(--text-secondary)]">
                      {draft.overlay.original_color ?? "主题默认"}
                    </span>
                    {draft.overlay.original_color && (
                      <Button
                        size="sm"
                        variant="ghost"
                        onClick={() =>
                          void updateAndSyncConfig({
                            ...draft,
                            overlay: { ...draft.overlay, original_color: null },
                          })
                        }
                      >
                        重置
                      </Button>
                    )}
                  </div>
                </div>

                <div className="flex flex-col gap-1 text-xs">
                  <span className="text-[var(--text-secondary)]">译文颜色</span>
                  <div className="flex items-center gap-1.5">
                    <input
                      type="color"
                      aria-label="自定义译文颜色"
                      value={normalizeHex(
                        draft.overlay.translation_color ?? "#DAE1F4",
                      )}
                      onChange={(e) =>
                        void updateAndSyncConfig({
                          ...draft,
                          overlay: {
                            ...draft.overlay,
                            translation_color: normalizeHex(e.target.value),
                          },
                        })
                      }
                      className="h-7 w-7 cursor-pointer rounded border border-[var(--border-subtle)] bg-transparent p-0.5"
                    />
                    <span className="kl-font-mono text-[11px] text-[var(--text-secondary)]">
                      {draft.overlay.translation_color ?? "主题默认"}
                    </span>
                    {draft.overlay.translation_color && (
                      <Button
                        size="sm"
                        variant="ghost"
                        onClick={() =>
                          void updateAndSyncConfig({
                            ...draft,
                            overlay: {
                              ...draft.overlay,
                              translation_color: null,
                            },
                          })
                        }
                      >
                        重置
                      </Button>
                    )}
                  </div>
                </div>

                <Switch
                  checked={draft.overlay.use_accent_highlight}
                  onChange={(use_accent_highlight) =>
                    void updateAndSyncConfig({
                      ...draft,
                      overlay: { ...draft.overlay, use_accent_highlight },
                    })
                  }
                  label="推色高亮跟随"
                  description="点词悬停与微控制条跟随当前推色"
                />
              </div>

              {selectedToken && (
                <div className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--radius-control)] bg-[var(--bg-subtle)] px-3 py-2 text-xs">
                  <span className="text-[var(--text-secondary)]">
                    已选词条：
                    <strong className="ml-1 text-[var(--accent-text)]">
                      {selectedToken.lemma ?? selectedToken.surface}
                    </strong>
                    {selectedToken.reading ? `（${selectedToken.reading}）` : ""}
                    {selectedToken.pos ? ` · ${selectedToken.pos}` : ""}
                  </span>
                  <div className="flex items-center gap-1.5">
                    <Kbd>{draft.shortcuts.toggle_click_through_lock}</Kbd>
                    <Button
                      size="sm"
                      variant="primary"
                      leftIcon={
                        <Bookmark className="h-3.5 w-3.5" strokeWidth={1.5} />
                      }
                      onClick={() =>
                        setNotice(
                          `已验证收藏反馈：${selectedToken.lemma ?? selectedToken.surface}`,
                        )
                      }
                    >
                      收藏生词
                    </Button>
                  </div>
                </div>
              )}
            </div>
          </section>
        )}

        {activeTab === "primitives" && (
          <section className="flex flex-col gap-4">
            <div className="grid grid-cols-1 gap-3 rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-4 sm:grid-cols-2">
              <Input
                label="术语表名称（Input 原语）"
                value={demoInput}
                onChange={(e) => setDemoInput(e.target.value)}
                placeholder="输入偶像团或作品名"
              />
              <Select
                label="音频捕获源（Select 原语）"
                value={demoSource}
                onChange={(e) => setDemoSource(e.target.value)}
                options={[
                  { value: "process", label: "单应用进程回环 · Chrome" },
                  { value: "system", label: "整机系统音频回环" },
                  { value: "microphone", label: "麦克风输入" },
                ]}
              />
            </div>

            <div className="flex flex-wrap items-center gap-2 rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-4">
              <Button variant="primary">Primary 按钮</Button>
              <Button variant="secondary">Secondary 按钮</Button>
              <Button variant="ghost">Ghost 按钮</Button>
              <Button variant="danger">Danger 按钮</Button>
              <IconButton aria-label="音频示例" subtle>
                <Volume2 className="h-4 w-4" strokeWidth={1.5} />
              </IconButton>

              <Popover
                open={popoverOpen}
                onClose={() => setPopoverOpen(false)}
                trigger={
                  <Button
                    variant="secondary"
                    active={popoverOpen}
                    onClick={() => setPopoverOpen((v) => !v)}
                  >
                    打开 Popover
                  </Button>
                }
              >
                <div className="flex flex-col gap-1.5 text-xs">
                  <strong className="text-[var(--text-primary)]">
                    点词浮层原语（140ms 轻位移）
                  </strong>
                  <p className="text-[var(--text-secondary)]">
                    支持 Esc 键与外部点击自动收起，后续 T10 直接复用。
                  </p>
                </div>
              </Popover>

              <Button variant="secondary" onClick={() => setDialogOpen(true)}>
                打开 Dialog
              </Button>
              <Kbd>Alt+Shift+O</Kbd>
            </div>

            <Collapsible
              title="进阶参数折叠区（Collapsible 原语）"
              subtitle="默认收起，保持主界面清爽克制"
              badge={<Badge tone="accent">可选覆盖</Badge>}
            >
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-[var(--text-secondary)]">
                <span>
                  VAD 阈值：{draft.asr.vad.threshold} · 上下文句数：
                  {draft.translation.realtime_model.context_window_sentences}
                </span>
                <Badge tone="warn">仅展示配置契约</Badge>
              </div>
            </Collapsible>

            <EmptyState
              icon={<Radio className="h-4 w-4" strokeWidth={1.5} />}
              title="尚未开始实时字幕捕获（EmptyState 原语）"
              description="T13 将把此处替换为完整的实时会话工作台、三源控制坞与预设/术语管理中心。"
            />
          </section>
        )}

        {activeTab === "presets" && (
          <section className="flex flex-col gap-3 rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-4">
            <h2 className="text-sm font-semibold">
              内置场景预设（AppConfig.scene_presets）
            </h2>
            <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
              {draft.scene_presets.map((preset) => {
                const active = draft.active_scene_preset_id === preset.id;
                return (
                  <button
                    key={preset.id}
                    type="button"
                    onClick={() =>
                      void updateAndSyncConfig({
                        ...draft,
                        active_scene_preset_id: preset.id,
                        overlay: {
                          ...draft.overlay,
                          display_mode: preset.display_mode,
                          show_furigana: preset.show_furigana,
                          opacity: preset.overlay_opacity,
                          max_lines: preset.overlay_max_lines,
                          font_size: preset.overlay_font_size,
                          click_through_locked: preset.lock_click_through_on_start,
                        },
                      })
                    }
                    className={`flex flex-col items-start gap-1 rounded-[var(--radius-control)] border p-3 text-left transition-[border-color,background-color] duration-[130ms] cursor-pointer ${
                      active
                        ? "border-[var(--accent-border)] bg-[var(--accent-soft)]"
                        : "border-[var(--border-subtle)] bg-[var(--bg-window)] hover:border-[var(--border-strong)]"
                    }`}
                  >
                    <div className="flex w-full items-center justify-between">
                      <span className="text-[13px] font-semibold">
                        {preset.name}
                      </span>
                      <Badge tone={active ? "accent" : "neutral"}>
                        {preset.display_mode}
                      </Badge>
                    </div>
                    <span className="kl-tabular text-xs text-[var(--text-secondary)]">
                      透明 {Math.round(preset.overlay_opacity * 100)}% ·{" "}
                      {preset.overlay_max_lines} 行 · 假名
                      {preset.show_furigana ? "开启" : "关闭"}
                    </span>
                  </button>
                );
              })}
            </div>
          </section>
        )}
      </main>

      <Dialog
        open={dialogOpen}
        onClose={() => setDialogOpen(false)}
        title="Dialog 原语验证"
        description="供 Win10 降级知情确认、删除二次确认等保护焦点场景使用。"
        footer={
          <>
            <Button variant="ghost" onClick={() => setDialogOpen(false)}>
              取消
            </Button>
            <Button
              variant="primary"
              onClick={() => {
                setDialogOpen(false);
                setNotice("已确认 Dialog 交互");
              }}
            >
              确认
            </Button>
          </>
        }
      >
        所有颜色、圆角、阴影与焦点环均由单一数据源 tokens.css 与 OKLCH 推色引擎驱动。
      </Dialog>

      <Toast
        message={errorMessage ?? statusMessage}
        tone={errorMessage ? "danger" : "success"}
        onDismiss={() => setNotice(null, null)}
      />
    </div>
  );
}
