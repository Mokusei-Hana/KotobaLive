import { invoke } from "@tauri-apps/api/core";

export type ThemeMode = "system" | "light" | "dark";
export type SubtitleDisplayMode =
  | "original_only"
  | "translated_only"
  | "bilingual";
export type AsrProviderKind = "local_whisper" | "deepgram" | "openai_compat";
export type LocalComputeBackend = "auto" | "cuda" | "vulkan" | "cpu";
export type GlossaryFormat = "json" | "csv";

export interface AppHealthInfo {
  version: string;
  app_data_dir: string;
  os_name: string;
  os_version: string;
  os_build: number | null;
}

export interface AppearanceSettings {
  accent_preset: string;
  accent_custom_hex: string;
  reduced_motion: boolean;
  onboarding_completed: boolean;
}

export interface VadSettings {
  threshold: number;
  min_speech_ms: number;
  min_silence_ms: number;
  max_speech_ms: number;
}

export interface CloudAsrEndpoint {
  base_url: string;
  api_key: string;
  model: string;
}

export interface AsrSettings {
  provider: AsrProviderKind;
  local_backend: LocalComputeBackend;
  local_model: string;
  language: string;
  vad: VadSettings;
  deepgram: CloudAsrEndpoint;
  openai_compat: CloudAsrEndpoint;
}

export interface LlmProviderEndpoint {
  id: string;
  name: string;
  base_url: string;
  api_key: string;
  default_model: string;
}

export interface LlmProfileConfig {
  id: string;
  name: string;
  base_url: string;
  api_key: string;
  model: string;
  system_prompt: string;
  temperature: number;
  top_p: number | null;
  max_tokens: number | null;
  timeout_ms: number;
  context_window_sentences: number;
}

export interface TranslationSettings {
  enabled: boolean;
  target_language: string;
  realtime_model: LlmProfileConfig;
  explain_model: LlmProfileConfig;
  explain_follows_realtime: boolean;
  providers: LlmProviderEndpoint[];
}

export interface OverlaySettings {
  font_size: number;
  ruby_size: number;
  opacity: number;
  max_lines: number;
  show_furigana: boolean;
  display_mode: SubtitleDisplayMode;
  click_through_locked: boolean;
  font_family: string | null;
  original_color: string | null;
  translation_color: string | null;
  use_accent_highlight: boolean;
}

export interface ScenePreset {
  id: string;
  name: string;
  icon: string;
  is_builtin: boolean;
  preferred_audio_mode: string | null;
  glossary_profile_id: string | null;
  display_mode: SubtitleDisplayMode;
  show_furigana: boolean;
  translation_enabled: boolean;
  overlay_opacity: number;
  overlay_max_lines: number;
  overlay_font_size: number;
  lock_click_through_on_start: boolean;
  asr_provider_override: AsrProviderKind | null;
  source_language_override: string | null;
  target_language_override: string | null;
  translation_provider_override: string | null;
  translation_model_override: string | null;
  system_prompt_override: string | null;
}

export interface ShortcutSettings {
  toggle_overlay: string;
  toggle_click_through_lock: string;
  toggle_capture: string;
}

export interface StorageSettings {
  audio_cache_max_mb: number;
  retain_session_audio: boolean;
}

export interface AppConfig {
  theme: ThemeMode;
  appearance: AppearanceSettings;
  asr: AsrSettings;
  translation: TranslationSettings;
  overlay: OverlaySettings;
  shortcuts: ShortcutSettings;
  storage: StorageSettings;
  scene_presets: ScenePreset[];
  active_scene_preset_id: string;
}

export interface GlossaryProfile {
  id: string;
  name: string;
  description: string;
  is_active: boolean;
  created_at: number;
  updated_at: number;
}

export interface GlossaryEntry {
  id: string;
  profile_id: string;
  term: string;
  reading: string | null;
  translation: string;
  category: string | null;
  note: string | null;
  enabled: boolean;
}

export interface CreateGlossaryProfileInput {
  name: string;
  description?: string;
}

export interface UpdateGlossaryProfileInput {
  id: string;
  name: string;
  description?: string;
}

export interface UpsertGlossaryEntryInput {
  id?: string | null;
  profile_id: string;
  term: string;
  reading?: string | null;
  translation: string;
  category?: string | null;
  note?: string | null;
  enabled?: boolean;
}

export interface GlossaryImportResult {
  profile: GlossaryProfile;
  imported_entries: number;
}

export const ipc = {
  appPing: () => invoke<AppHealthInfo>("app_ping"),
  configGet: () => invoke<AppConfig>("config_get"),
  configUpdate: (config: AppConfig) =>
    invoke<AppConfig>("config_update", { config }),

  glossaryListProfiles: () =>
    invoke<GlossaryProfile[]>("glossary_list_profiles"),
  glossaryCreateProfile: (input: CreateGlossaryProfileInput) =>
    invoke<GlossaryProfile>("glossary_create_profile", { input }),
  glossaryUpdateProfile: (input: UpdateGlossaryProfileInput) =>
    invoke<GlossaryProfile>("glossary_update_profile", { input }),
  glossaryDeleteProfile: (id: string) =>
    invoke<void>("glossary_delete_profile", { id }),
  glossarySetActiveProfile: (profileId: string | null) =>
    invoke<void>("glossary_set_active_profile", { profileId }),

  glossaryListEntries: (profileId: string) =>
    invoke<GlossaryEntry[]>("glossary_list_entries", { profileId }),
  glossaryUpsertEntry: (input: UpsertGlossaryEntryInput) =>
    invoke<GlossaryEntry>("glossary_upsert_entry", { input }),
  glossaryDeleteEntry: (id: string) =>
    invoke<void>("glossary_delete_entry", { id }),

  glossaryExport: (profileId: string, format: GlossaryFormat) =>
    invoke<string>("glossary_export", { profileId, format }),
  glossaryImport: (
    payload: string,
    format: GlossaryFormat,
    profileId?: string | null,
  ) =>
    invoke<GlossaryImportResult>("glossary_import", {
      payload,
      format,
      profileId: profileId ?? null,
    }),

  overlayToggleVisibility: (visible: boolean) =>
    invoke<boolean>("overlay_toggle_visibility", { visible }),
};
