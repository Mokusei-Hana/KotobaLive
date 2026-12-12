import {
  BookOpen,
  Gamepad2,
  Globe,
  Headphones,
  Mic,
  Music,
  Radio,
  Sparkles,
  Star,
  Tv,
  type LucideIcon,
} from "lucide-react";
import type { AppConfig, ScenePreset } from "@/lib/ipc";

export type MainNavTab = "live" | "media" | "review" | "presets" | "settings";

export type AudioSourceKind =
  | "process_loopback"
  | "system_device"
  | "microphone";

export const SCENE_ICON_OPTIONS: readonly {
  id: string;
  label: string;
  Icon: LucideIcon;
}[] = [
  { id: "sparkles", label: "星光", Icon: Sparkles },
  { id: "book-open", label: "学习", Icon: BookOpen },
  { id: "tv", label: "视频", Icon: Tv },
  { id: "gamepad-2", label: "游戏", Icon: Gamepad2 },
  { id: "music", label: "音乐", Icon: Music },
  { id: "mic", label: "麦克风", Icon: Mic },
  { id: "headphones", label: "监听", Icon: Headphones },
  { id: "radio", label: "电台", Icon: Radio },
  { id: "star", label: "收藏", Icon: Star },
  { id: "globe", label: "多语", Icon: Globe },
];

export function getScenePresetIcon(iconId: string): LucideIcon {
  return (
    SCENE_ICON_OPTIONS.find((item) => item.id === iconId)?.Icon ?? Sparkles
  );
}

export function preferredAudioModeToSourceKind(
  preferred: string | null | undefined,
): AudioSourceKind | null {
  switch (preferred) {
    case "process":
    case "process_loopback":
      return "process_loopback";
    case "system":
    case "system_device":
      return "system_device";
    case "microphone":
      return "microphone";
    default:
      return null;
  }
}

export function sourceKindToPreferredAudioMode(kind: AudioSourceKind): string {
  switch (kind) {
    case "process_loopback":
      return "process";
    case "system_device":
      return "system";
    case "microphone":
      return "microphone";
  }
}

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

/** Exact frontend mirror of Rust `default_scene_presets()` for restore-default & browser preview. */
export const DEFAULT_BUILTIN_SCENE_PRESETS: readonly ScenePreset[] = [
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
  {
    id: "language_study",
    name: "语言学习",
    icon: "book-open",
    is_builtin: true,
    preferred_audio_mode: "system",
    glossary_profile_id: null,
    display_mode: "bilingual",
    show_furigana: true,
    translation_enabled: true,
    overlay_opacity: 0.9,
    overlay_max_lines: 3,
    overlay_font_size: 24,
    lock_click_through_on_start: false,
    asr_provider_override: null,
    source_language_override: null,
    target_language_override: null,
    translation_provider_override: null,
    translation_model_override: null,
    system_prompt_override: null,
  },
  {
    id: "video",
    name: "视频 / 番剧",
    icon: "tv",
    is_builtin: true,
    preferred_audio_mode: "process",
    glossary_profile_id: null,
    display_mode: "bilingual",
    show_furigana: false,
    translation_enabled: true,
    overlay_opacity: 0.78,
    overlay_max_lines: 2,
    overlay_font_size: 22,
    lock_click_through_on_start: false,
    asr_provider_override: null,
    source_language_override: null,
    target_language_override: null,
    translation_provider_override: null,
    translation_model_override: null,
    system_prompt_override: null,
  },
  {
    id: "game",
    name: "游戏游玩",
    icon: "gamepad-2",
    is_builtin: true,
    preferred_audio_mode: "process",
    glossary_profile_id: null,
    display_mode: "translated_only",
    show_furigana: false,
    translation_enabled: true,
    overlay_opacity: 0.75,
    overlay_max_lines: 1,
    overlay_font_size: 22,
    lock_click_through_on_start: true,
    asr_provider_override: null,
    source_language_override: null,
    target_language_override: null,
    translation_provider_override: null,
    translation_model_override: null,
    system_prompt_override: null,
  },
];

export function cloneScenePreset(preset: ScenePreset): ScenePreset {
  return { ...preset };
}

export function getBuiltinPresetDefault(id: string): ScenePreset | null {
  const found = DEFAULT_BUILTIN_SCENE_PRESETS.find((p) => p.id === id);
  return found ? cloneScenePreset(found) : null;
}

export const FALLBACK_APP_CONFIG: AppConfig = {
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
      threshold: 0.42,
      min_speech_ms: 160,
      min_silence_ms: 600,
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
  scene_presets: DEFAULT_BUILTIN_SCENE_PRESETS.map(cloneScenePreset),
  active_scene_preset_id: "idol_live",
  minimize_to_tray: true,
  model_mirror: "official",
  custom_mirror_url: null,
  proxy_mode: "system",
  custom_proxy_url: null,
};
