use std::path::PathBuf;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, State};

use crate::asr::{parse_asr_provider_kind, ActiveBackendInfo, ConnectionTestResult, LocalModelInfo};
use crate::audio::{
    detect_os_info, AudioCaptureCapabilities, AudioInputDevice, AudioOutputDevice,
    AudioProcessSession, AudioRuntimeStatus, AudioSourceMode,
};
use crate::config::{
    AppConfig, AsrProviderKind, DeepgramAsrConfig, LlmProfileConfig, LlmProviderEndpoint,
    LocalComputeBackend, ModelMirrorMode, OpenAiAsrConfig, ProxyMode, ScenePreset,
    ShortcutSettings, SubtitleDisplayMode, ThemeMode, VadSettings,
};
use crate::dictionary::{AiExplainRequest, DictLookupResult, DictionaryInfo};
use crate::error::{AppError, AppResult};
use crate::glossary::{
    CreateGlossaryProfileInput, GlossaryEntry, GlossaryFormat, GlossaryImportResult,
    GlossaryProfile, UpdateGlossaryProfileInput, UpsertGlossaryEntryInput,
};
use crate::nlp::{analyze_japanese, LiveSubtitleSnapshot, SubtitleClearEvent, SubtitleToken};
use crate::overlay::{
    LogicalRect, OverlayAnchorCandidate, OverlayAnchorOptionsPatch, OverlayAnchorRequest,
    OverlayAnchorState, OverlayBounds, OverlayRuntimeState, ShortcutSyncFailure,
};
use crate::storage::{
    AudioCacheStats, AudioClipData, ExportFormat, ExportSessionResult, SessionSummary,
    UtteranceRecord, UtteranceSearchHit,
};
use crate::translate::{list_llm_presets, parse_translation_role, LlmPreset};
use crate::vocab::{
    AnkiConnectInfo, AnkiPushOptions, AnkiPushResult, CreateVocabInput, ExportTsvResult,
    ReviewQueueResponse, ReviewRating, UpdateVocabInput, VocabItem, VocabListFilter, VocabStats,
};
use crate::AppState;

#[derive(Debug, Clone, Serialize)]
pub struct AppHealthInfo {
    pub version: String,
    pub app_data_dir: String,
    pub is_portable: bool,
    pub os_name: String,
    pub os_version: String,
    pub os_build: Option<u32>,
}

#[tauri::command]
pub async fn app_ping(state: State<'_, AppState>) -> AppResult<AppHealthInfo> {
    let (os_name, os_version, os_build) = detect_os_info();
    Ok(AppHealthInfo {
        version: env!("CARGO_PKG_VERSION").to_string(),
        app_data_dir: state.paths.data_dir.to_string_lossy().to_string(),
        is_portable: state.paths.is_portable,
        os_name,
        os_version,
        os_build,
    })
}

#[tauri::command]
pub async fn config_get(state: State<'_, AppState>) -> AppResult<AppConfig> {
    state.config.get()
}

#[tauri::command]
pub async fn config_update(
    state: State<'_, AppState>,
    config: AppConfig,
) -> AppResult<AppConfig> {
    let store = state.config.clone();
    tauri::async_runtime::spawn_blocking(move || store.update(config))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: serde::Deserializer<'de>,
{
    Deserialize::deserialize(deserializer).map(Some)
}

fn normalize_optional_trimmed(val: Option<String>) -> Option<String> {
    val.map(|s| s.trim().to_string()).filter(|s| !s.is_empty())
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AppearanceSettingsPatch {
    pub accent_preset: Option<String>,
    pub accent_custom_hex: Option<String>,
    pub reduced_motion: Option<bool>,
    pub onboarding_completed: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct AsrSettingsPatch {
    pub provider: Option<AsrProviderKind>,
    pub local_model: Option<String>,
    pub local_backend: Option<LocalComputeBackend>,
    pub language: Option<String>,
    pub deepgram: Option<DeepgramAsrConfig>,
    pub openai_compat: Option<OpenAiAsrConfig>,
    pub vad: Option<VadSettings>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct TranslationSettingsPatch {
    pub enabled: Option<bool>,
    pub target_language: Option<String>,
    pub explain_follows_realtime: Option<bool>,
    pub realtime_model: Option<LlmProfileConfig>,
    pub explain_model: Option<LlmProfileConfig>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct StorageSettingsPatch {
    pub audio_cache_max_mb: Option<u64>,
    pub retain_session_audio: Option<bool>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct ConfigPatch {
    pub theme: Option<ThemeMode>,
    pub appearance: Option<AppearanceSettingsPatch>,
    pub asr: Option<AsrSettingsPatch>,
    pub translation: Option<TranslationSettingsPatch>,
    pub overlay: Option<OverlaySettingsPatch>,
    pub storage: Option<StorageSettingsPatch>,
    pub minimize_to_tray: Option<bool>,
    pub model_mirror: Option<ModelMirrorMode>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub custom_mirror_url: Option<Option<String>>,
    pub proxy_mode: Option<ProxyMode>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub custom_proxy_url: Option<Option<String>>,
    pub github: Option<crate::releases::Network>,
}

#[derive(Debug, Clone, Serialize)]
pub struct ShortcutUpdateResult {
    pub config: AppConfig,
    pub failures: Vec<ShortcutSyncFailure>,
}

fn apply_overlay_patch_to_config(cfg: &mut AppConfig, patch: OverlaySettingsPatch) -> bool {
    let mut changed = false;
    if let Some(mode) = patch.display_mode {
        if cfg.overlay.display_mode != mode {
            cfg.overlay.display_mode = mode;
            changed = true;
        }
    }
    if let Some(furigana) = patch.show_furigana {
        if cfg.overlay.show_furigana != furigana {
            cfg.overlay.show_furigana = furigana;
            changed = true;
        }
    }
    if let Some(locked) = patch.click_through_locked {
        if cfg.overlay.click_through_locked != locked {
            cfg.overlay.click_through_locked = locked;
            changed = true;
        }
    }
    if let Some(opacity) = patch.opacity {
        let clamped = opacity.clamp(0.0, 1.0);
        if (cfg.overlay.opacity - clamped).abs() > f32::EPSILON {
            cfg.overlay.opacity = clamped;
            changed = true;
        }
    }
    if let Some(max_lines) = patch.max_lines {
        let clamped = max_lines.clamp(1, 3);
        if cfg.overlay.max_lines != clamped {
            cfg.overlay.max_lines = clamped;
            changed = true;
        }
    }
    if let Some(font_size) = patch.font_size {
        let clamped = font_size.clamp(14, 48);
        if cfg.overlay.font_size != clamped {
            cfg.overlay.font_size = clamped;
            changed = true;
        }
    }
    if let Some(ruby_size) = patch.ruby_size {
        let clamped = ruby_size.clamp(8, 24);
        if cfg.overlay.ruby_size != clamped {
            cfg.overlay.ruby_size = clamped;
            changed = true;
        }
    }
    if let Some(font_family) = patch.font_family {
        let normalized = normalize_optional_trimmed(font_family);
        if cfg.overlay.font_family != normalized {
            cfg.overlay.font_family = normalized;
            changed = true;
        }
    }
    if let Some(original_color) = patch.original_color {
        let normalized = normalize_optional_trimmed(original_color);
        if cfg.overlay.original_color != normalized {
            cfg.overlay.original_color = normalized;
            changed = true;
        }
    }
    if let Some(translation_color) = patch.translation_color {
        let normalized = normalize_optional_trimmed(translation_color);
        if cfg.overlay.translation_color != normalized {
            cfg.overlay.translation_color = normalized;
            changed = true;
        }
    }
    if let Some(use_accent_highlight) = patch.use_accent_highlight {
        if cfg.overlay.use_accent_highlight != use_accent_highlight {
            cfg.overlay.use_accent_highlight = use_accent_highlight;
            changed = true;
        }
    }
    changed
}

/// Atomically patches selected config domains against the latest persisted config (avoids full-config Lost Updates).
#[tauri::command]
pub async fn config_patch(state: State<'_, AppState>, patch: ConfigPatch) -> AppResult<AppConfig> {
    if let Some(network) = &patch.github {
        network.resolve("")?;
    }
    let store = state.config.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let updated = store.update_with_if_changed(|cfg| {
            let mut changed = false;

            if let Some(theme) = patch.theme {
                if cfg.theme != theme {
                    cfg.theme = theme;
                    changed = true;
                }
            }
            if let Some(app) = patch.appearance {
                if let Some(preset) = app.accent_preset {
                    if cfg.appearance.accent_preset != preset {
                        cfg.appearance.accent_preset = preset;
                        changed = true;
                    }
                }
                if let Some(hex) = app.accent_custom_hex {
                    if cfg.appearance.accent_custom_hex != hex {
                        cfg.appearance.accent_custom_hex = hex;
                        changed = true;
                    }
                }
                if let Some(reduced) = app.reduced_motion {
                    if cfg.appearance.reduced_motion != reduced {
                        cfg.appearance.reduced_motion = reduced;
                        changed = true;
                    }
                }
                if let Some(done) = app.onboarding_completed {
                    if cfg.appearance.onboarding_completed != done {
                        cfg.appearance.onboarding_completed = done;
                        changed = true;
                    }
                }
            }
            if let Some(asr) = patch.asr {
                if let Some(provider) = asr.provider {
                    if cfg.asr.provider != provider {
                        cfg.asr.provider = provider;
                        changed = true;
                    }
                }
                if let Some(model) = asr.local_model {
                    if cfg.asr.local_model != model {
                        cfg.asr.local_model = model;
                        changed = true;
                    }
                }
                if let Some(backend) = asr.local_backend {
                    if cfg.asr.local_backend != backend {
                        cfg.asr.local_backend = backend;
                        changed = true;
                    }
                }
                if let Some(lang) = asr.language {
                    if cfg.asr.language != lang {
                        cfg.asr.language = lang;
                        changed = true;
                    }
                }
                if let Some(dg) = asr.deepgram {
                    if cfg.asr.deepgram != dg {
                        cfg.asr.deepgram = dg;
                        changed = true;
                    }
                }
                if let Some(oa) = asr.openai_compat {
                    if cfg.asr.openai_compat != oa {
                        cfg.asr.openai_compat = oa;
                        changed = true;
                    }
                }
                if let Some(vad) = asr.vad {
                    if cfg.asr.vad != vad {
                        cfg.asr.vad = vad;
                        changed = true;
                    }
                }
            }
            if let Some(tr) = patch.translation {
                if let Some(enabled) = tr.enabled {
                    if cfg.translation.enabled != enabled {
                        cfg.translation.enabled = enabled;
                        changed = true;
                    }
                }
                if let Some(lang) = tr.target_language {
                    if cfg.translation.target_language != lang {
                        cfg.translation.target_language = lang;
                        changed = true;
                    }
                }
                if let Some(follows) = tr.explain_follows_realtime {
                    if cfg.translation.explain_follows_realtime != follows {
                        cfg.translation.explain_follows_realtime = follows;
                        changed = true;
                    }
                }
                if let Some(realtime) = tr.realtime_model {
                    if cfg.translation.realtime_model != realtime {
                        cfg.translation.realtime_model = realtime;
                        changed = true;
                    }
                }
                if let Some(explain) = tr.explain_model {
                    if cfg.translation.explain_model != explain {
                        cfg.translation.explain_model = explain;
                        changed = true;
                    }
                }
            }
            if let Some(ov) = patch.overlay {
                if apply_overlay_patch_to_config(cfg, ov) {
                    changed = true;
                }
            }
            if let Some(storage) = patch.storage {
                if let Some(max_mb) = storage.audio_cache_max_mb {
                    let clamped = max_mb.clamp(64, 4096);
                    if cfg.storage.audio_cache_max_mb != clamped {
                        cfg.storage.audio_cache_max_mb = clamped;
                        changed = true;
                    }
                }
                if let Some(retain) = storage.retain_session_audio {
                    if cfg.storage.retain_session_audio != retain {
                        cfg.storage.retain_session_audio = retain;
                        changed = true;
                    }
                }
            }
            if let Some(minimize) = patch.minimize_to_tray {
                if cfg.minimize_to_tray != minimize {
                    cfg.minimize_to_tray = minimize;
                    changed = true;
                }
            }
            if let Some(mirror) = patch.model_mirror {
                if cfg.model_mirror != mirror {
                    cfg.model_mirror = mirror;
                    changed = true;
                }
            }
            if let Some(url) = patch.custom_mirror_url {
                let normalized = normalize_optional_trimmed(url);
                if cfg.custom_mirror_url != normalized {
                    cfg.custom_mirror_url = normalized;
                    changed = true;
                }
            }
            if let Some(proxy_mode) = patch.proxy_mode {
                if cfg.proxy_mode != proxy_mode {
                    cfg.proxy_mode = proxy_mode;
                    changed = true;
                }
            }
            if let Some(network) = patch.github {
                if cfg.github != network {
                    cfg.github = network;
                    changed = true;
                }
            }
            if let Some(proxy_url) = patch.custom_proxy_url {
                let normalized = normalize_optional_trimmed(proxy_url);
                if cfg.custom_proxy_url != normalized {
                    cfg.custom_proxy_url = normalized;
                    changed = true;
                }
            }

            changed
        })?;
        match updated {
            Some(cfg) => Ok(cfg),
            None => store.get(),
        }
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

/// Atomically upserts a provider endpoint in `translation.providers` without touching role drafts.
#[tauri::command]
pub async fn translation_upsert_provider(
    state: State<'_, AppState>,
    endpoint: LlmProviderEndpoint,
) -> AppResult<AppConfig> {
    let store = state.config.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let name = endpoint.name.trim().to_string();
        let base_url = endpoint.base_url.trim().to_string();
        let default_model = endpoint.default_model.trim().to_string();
        let id = endpoint.id.trim().to_string();
        if id.is_empty() || name.is_empty() || base_url.is_empty() || default_model.is_empty() {
            return Err(AppError::InvalidInput(
                "端点 ID、名称、Base URL 与默认模型均不能为空".to_string(),
            ));
        }
        let sanitized = LlmProviderEndpoint {
            id,
            name,
            base_url,
            api_key: endpoint.api_key.trim().to_string(),
            default_model,
        };
        store.update_with(|cfg| {
            if let Some(slot) = cfg
                .translation
                .providers
                .iter_mut()
                .find(|p| p.id == sanitized.id)
            {
                *slot = sanitized.clone();
            } else {
                cfg.translation.providers.push(sanitized.clone());
            }
        })
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

/// Atomically deletes a provider endpoint and clears any `scene_presets[].translation_provider_override`
/// referencing it in a single `ConfigStore::update_with` transaction.
#[tauri::command]
pub async fn translation_delete_provider(
    state: State<'_, AppState>,
    id: String,
) -> AppResult<AppConfig> {
    let store = state.config.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let updated = store.update_with_if_changed(|cfg| {
            let before = cfg.translation.providers.len();
            cfg.translation.providers.retain(|p| p.id != id);
            let mut changed = cfg.translation.providers.len() != before;
            for preset in &mut cfg.scene_presets {
                if preset.translation_provider_override.as_deref() == Some(id.as_str()) {
                    preset.translation_provider_override = None;
                    changed = true;
                }
            }
            changed
        })?;
        match updated {
            Some(cfg) => Ok(cfg),
            None => store.get(),
        }
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

/// Atomically marks first-run onboarding completed and activates an existing scene preset by ID
/// WITHOUT mutating the preset template itself; optional `force_original_only` applies only to
/// the active live config.
#[tauri::command]
pub async fn onboarding_complete(
    state: State<'_, AppState>,
    scene_preset_id: Option<String>,
    force_original_only: bool,
) -> AppResult<AppConfig> {
    let store = state.config.clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.update_with(|cfg| {
            cfg.appearance.onboarding_completed = true;
            if let Some(target_id) = scene_preset_id.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                if let Some(preset) = cfg.scene_presets.iter().find(|p| p.id == target_id).cloned() {
                    cfg.active_scene_preset_id = preset.id;
                    cfg.overlay.show_furigana = preset.show_furigana;
                    cfg.overlay.opacity = preset.overlay_opacity.clamp(0.0, 1.0);
                    cfg.overlay.max_lines = preset.overlay_max_lines.clamp(1, 3);
                    cfg.overlay.font_size = preset.overlay_font_size.clamp(14, 48);
                    if force_original_only {
                        cfg.translation.enabled = false;
                        cfg.overlay.display_mode = SubtitleDisplayMode::OriginalOnly;
                    } else {
                        cfg.translation.enabled = preset.translation_enabled;
                        cfg.overlay.display_mode = preset.display_mode;
                    }
                }
            } else if force_original_only {
                cfg.translation.enabled = false;
                cfg.overlay.display_mode = SubtitleDisplayMode::OriginalOnly;
            }
        })
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

/// Atomically reconciles OS global shortcuts and persists only successfully registered bindings.
#[tauri::command]
pub async fn shortcuts_update(
    state: State<'_, AppState>,
    shortcuts: ShortcutSettings,
) -> AppResult<ShortcutUpdateResult> {
    let (config, failures) = state.overlay.update_shortcuts(shortcuts).await?;
    Ok(ShortcutUpdateResult { config, failures })
}

/// Atomically updates only `config.theme` against the latest persisted config (avoids full-config Lost Update).
#[tauri::command]
pub async fn config_set_theme(
    state: State<'_, AppState>,
    theme: ThemeMode,
) -> AppResult<AppConfig> {
    let store = state.config.clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.update_with(|cfg| {
            cfg.theme = theme;
        })
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

/// Atomically upserts a scene preset against the latest persisted config and optionally activates it.
/// Preserves `overlay.click_through_locked` (which is only triggered on capture start).
#[tauri::command]
pub async fn scene_preset_upsert(
    state: State<'_, AppState>,
    preset: ScenePreset,
    activate: bool,
) -> AppResult<AppConfig> {
    let store = state.config.clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.update_with(|cfg| {
            if let Some(slot) = cfg.scene_presets.iter_mut().find(|p| p.id == preset.id) {
                *slot = preset.clone();
            } else {
                cfg.scene_presets.push(preset.clone());
            }
            if activate || cfg.active_scene_preset_id == preset.id {
                cfg.active_scene_preset_id = preset.id.clone();
                cfg.translation.enabled = preset.translation_enabled;
                cfg.overlay.display_mode = preset.display_mode;
                cfg.overlay.show_furigana = preset.show_furigana;
                cfg.overlay.opacity = preset.overlay_opacity.clamp(0.0, 1.0);
                cfg.overlay.max_lines = preset.overlay_max_lines.clamp(1, 3);
                cfg.overlay.font_size = preset.overlay_font_size.clamp(14, 48);
            }
        })
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

/// Atomically deletes a custom scene preset against the latest persisted config, falling back
/// cleanly to `idol_live` (or the first remaining preset) if the deleted preset was active.
#[tauri::command]
pub async fn scene_preset_delete(state: State<'_, AppState>, id: String) -> AppResult<AppConfig> {
    let store = state.config.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let mut validation_err: Option<AppError> = None;
        let updated = store.update_with_if_changed(|cfg| {
            let Some(target) = cfg.scene_presets.iter().find(|p| p.id == id) else {
                validation_err = Some(AppError::NotFound(format!("scene preset not found: {id}")));
                return false;
            };
            if target.is_builtin {
                validation_err = Some(AppError::InvalidInput(
                    "内置场景预设不允许删除，请使用「恢复默认」".to_string(),
                ));
                return false;
            }
            let remaining: Vec<ScenePreset> = cfg
                .scene_presets
                .iter()
                .filter(|p| p.id != id)
                .cloned()
                .collect();
            let Some(fallback) = remaining
                .iter()
                .find(|p| p.id == "idol_live")
                .or_else(|| remaining.first())
                .cloned()
            else {
                validation_err = Some(AppError::InvalidInput(
                    "至少需保留一个场景预设".to_string(),
                ));
                return false;
            };

            let was_active = cfg.active_scene_preset_id == id;
            cfg.scene_presets = remaining;
            if was_active {
                cfg.active_scene_preset_id = fallback.id.clone();
                cfg.translation.enabled = fallback.translation_enabled;
                cfg.overlay.display_mode = fallback.display_mode;
                cfg.overlay.show_furigana = fallback.show_furigana;
                cfg.overlay.opacity = fallback.overlay_opacity.clamp(0.0, 1.0);
                cfg.overlay.max_lines = fallback.overlay_max_lines.clamp(1, 3);
                cfg.overlay.font_size = fallback.overlay_font_size.clamp(14, 48);
            }
            true
        })?;
        if let Some(err) = validation_err {
            return Err(err);
        }
        match updated {
            Some(cfg) => Ok(cfg),
            None => store.get(),
        }
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn glossary_list_profiles(
    state: State<'_, AppState>,
) -> AppResult<Vec<GlossaryProfile>> {
    let store = state.glossary.clone();
    tauri::async_runtime::spawn_blocking(move || store.list_profiles())
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn glossary_create_profile(
    state: State<'_, AppState>,
    input: CreateGlossaryProfileInput,
) -> AppResult<GlossaryProfile> {
    let store = state.glossary.clone();
    tauri::async_runtime::spawn_blocking(move || store.create_profile(input.name, input.description))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn glossary_update_profile(
    state: State<'_, AppState>,
    input: UpdateGlossaryProfileInput,
) -> AppResult<GlossaryProfile> {
    let store = state.glossary.clone();
    tauri::async_runtime::spawn_blocking(move || {
        store.update_profile(input.id, input.name, input.description)
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn glossary_delete_profile(state: State<'_, AppState>, id: String) -> AppResult<()> {
    let store = state.glossary.clone();
    let config_store = state.config.clone();
    let id_for_delete = id.clone();
    tauri::async_runtime::spawn_blocking(move || -> AppResult<()> {
        store.delete_profile(&id_for_delete)?;
        // Atomically clear dangling `glossary_profile_id` references against the latest config.
        let _ = config_store.update_with_if_changed(|cfg| {
            let mut changed = false;
            for preset in &mut cfg.scene_presets {
                if preset.glossary_profile_id.as_deref() == Some(id_for_delete.as_str()) {
                    preset.glossary_profile_id = None;
                    changed = true;
                }
            }
            changed
        })?;
        Ok(())
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))??;
    state.asr.refresh_glossary_prompt(&state.glossary).await;
    Ok(())
}

#[tauri::command]
pub async fn glossary_set_active_profile(
    state: State<'_, AppState>,
    profile_id: Option<String>,
) -> AppResult<()> {
    let store = state.glossary.clone();
    tauri::async_runtime::spawn_blocking(move || store.set_active_profile(profile_id))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))??;
    state.asr.refresh_glossary_prompt(&state.glossary).await;
    Ok(())
}

#[tauri::command]
pub async fn glossary_list_entries(
    state: State<'_, AppState>,
    profile_id: String,
) -> AppResult<Vec<GlossaryEntry>> {
    let store = state.glossary.clone();
    tauri::async_runtime::spawn_blocking(move || store.list_entries(&profile_id))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn glossary_upsert_entry(
    state: State<'_, AppState>,
    input: UpsertGlossaryEntryInput,
) -> AppResult<GlossaryEntry> {
    let store = state.glossary.clone();
    let entry = tauri::async_runtime::spawn_blocking(move || store.upsert_entry(input))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))??;
    state.asr.refresh_glossary_prompt(&state.glossary).await;
    Ok(entry)
}

#[tauri::command]
pub async fn glossary_delete_entry(state: State<'_, AppState>, id: String) -> AppResult<()> {
    let store = state.glossary.clone();
    tauri::async_runtime::spawn_blocking(move || store.delete_entry(&id))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))??;
    state.asr.refresh_glossary_prompt(&state.glossary).await;
    Ok(())
}

#[tauri::command]
pub async fn glossary_export(
    state: State<'_, AppState>,
    profile_id: String,
    format: GlossaryFormat,
) -> AppResult<String> {
    let store = state.glossary.clone();
    tauri::async_runtime::spawn_blocking(move || match format {
        GlossaryFormat::Json => store.export_profile_json(&profile_id),
        GlossaryFormat::Csv => store.export_profile_csv(&profile_id),
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn glossary_import(
    state: State<'_, AppState>,
    payload: String,
    format: GlossaryFormat,
    profile_id: Option<String>,
) -> AppResult<GlossaryImportResult> {
    let store = state.glossary.clone();
    let result = tauri::async_runtime::spawn_blocking(move || match format {
        GlossaryFormat::Json => store.import_profile_json(&payload),
        GlossaryFormat::Csv => store.import_profile_csv_or_create(
            profile_id.as_deref(),
            "Imported CSV Glossary",
            "Imported from CSV",
            &payload,
        ),
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))??;
    state.asr.refresh_glossary_prompt(&state.glossary).await;
    Ok(result)
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct OverlaySettingsPatch {
    pub display_mode: Option<SubtitleDisplayMode>,
    pub show_furigana: Option<bool>,
    pub click_through_locked: Option<bool>,
    pub opacity: Option<f32>,
    pub max_lines: Option<u8>,
    pub font_size: Option<u32>,
    pub ruby_size: Option<u32>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub font_family: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub original_color: Option<Option<String>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    pub translation_color: Option<Option<String>>,
    pub use_accent_highlight: Option<bool>,
}

#[tauri::command]
pub async fn overlay_patch_settings(
    state: State<'_, AppState>,
    patch: OverlaySettingsPatch,
) -> AppResult<AppConfig> {
    let store = state.config.clone();
    tauri::async_runtime::spawn_blocking(move || {
        let updated = store.update_with_if_changed(|cfg| apply_overlay_patch_to_config(cfg, patch))?;
        match updated {
            Some(cfg) => Ok(cfg),
            None => store.get(),
        }
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn overlay_toggle_visibility(
    app: AppHandle,
    state: State<'_, AppState>,
    visible: bool,
) -> AppResult<bool> {
    let overlay = state.overlay.clone();
    let app_for_task = app.clone();
    let actual =
        tauri::async_runtime::spawn_blocking(move || overlay.set_visibility(&app_for_task, visible))
            .await
            .map_err(|err| AppError::Internal(err.to_string()))??;
    Ok(actual)
}

#[tauri::command]
pub async fn overlay_set_interactive_rects(
    state: State<'_, AppState>,
    rects: Vec<LogicalRect>,
) -> AppResult<()> {
    state.overlay.set_interactive_rects(rects);
    Ok(())
}

#[tauri::command]
pub async fn overlay_set_locked(
    app: AppHandle,
    state: State<'_, AppState>,
    locked: bool,
) -> AppResult<bool> {
    let overlay = state.overlay.clone();
    let app_for_task = app.clone();
    let actual =
        tauri::async_runtime::spawn_blocking(move || overlay.set_locked(&app_for_task, locked, true))
            .await
            .map_err(|err| AppError::Internal(err.to_string()))??;
    Ok(actual)
}

#[tauri::command]
pub async fn overlay_get_state(state: State<'_, AppState>) -> AppResult<OverlayRuntimeState> {
    Ok(state.overlay.get_state())
}

#[tauri::command]
pub async fn overlay_save_bounds(
    app: AppHandle,
    state: State<'_, AppState>,
    bounds: OverlayBounds,
    manual_width_resize: Option<bool>,
    expected_anchor_gen: Option<u64>,
) -> AppResult<OverlayBounds> {
    let overlay = state.overlay.clone();
    let is_manual_width = manual_width_resize.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        overlay.save_bounds(&app, bounds, is_manual_width, expected_anchor_gen)
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
#[allow(clippy::too_many_arguments)]
pub async fn overlay_set_geometry(
    app: AppHandle,
    state: State<'_, AppState>,
    x: i32,
    y: i32,
    width: f64,
    height: f64,
    manual_width_resize: Option<bool>,
    expected_anchor_gen: Option<u64>,
) -> AppResult<OverlayBounds> {
    let overlay = state.overlay.clone();
    let is_manual_width = manual_width_resize.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || {
        overlay.set_geometry(
            &app,
            x,
            y,
            width,
            height,
            is_manual_width,
            expected_anchor_gen,
        )
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn overlay_set_lookup_expanded(
    app: AppHandle,
    state: State<'_, AppState>,
    expanded: bool,
    restore_height: Option<f64>,
    expected_anchor_gen: Option<u64>,
) -> AppResult<OverlayBounds> {
    let overlay = state.overlay.clone();
    tauri::async_runtime::spawn_blocking(move || {
        overlay.set_lookup_expanded(&app, expanded, restore_height, expected_anchor_gen)
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn overlay_list_anchor_windows(
    state: State<'_, AppState>,
) -> AppResult<Vec<OverlayAnchorCandidate>> {
    let overlay = state.overlay.clone();
    tauri::async_runtime::spawn_blocking(move || overlay.list_anchor_windows())
        .await
        .map_err(|err| AppError::Internal(err.to_string()))
}

#[tauri::command]
pub async fn overlay_get_anchor_state(
    state: State<'_, AppState>,
) -> AppResult<OverlayAnchorState> {
    Ok(state.overlay.get_anchor_state())
}

#[tauri::command]
pub async fn overlay_set_anchor(
    app: AppHandle,
    state: State<'_, AppState>,
    request: Option<OverlayAnchorRequest>,
) -> AppResult<OverlayAnchorState> {
    let overlay = state.overlay.clone();
    tauri::async_runtime::spawn_blocking(move || overlay.set_anchor(&app, request))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn overlay_update_anchor_options(
    app: AppHandle,
    state: State<'_, AppState>,
    patch: OverlayAnchorOptionsPatch,
) -> AppResult<OverlayAnchorState> {
    let overlay = state.overlay.clone();
    tauri::async_runtime::spawn_blocking(move || overlay.update_anchor_options(&app, patch))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn audio_get_capabilities(
    state: State<'_, AppState>,
) -> AppResult<AudioCaptureCapabilities> {
    Ok(state.audio.capabilities())
}

#[tauri::command]
pub async fn audio_list_devices(
    state: State<'_, AppState>,
) -> AppResult<Vec<AudioOutputDevice>> {
    let audio = state.audio.clone();
    tauri::async_runtime::spawn_blocking(move || audio.list_output_devices())
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn audio_list_input_devices(
    state: State<'_, AppState>,
) -> AppResult<Vec<AudioInputDevice>> {
    let audio = state.audio.clone();
    tauri::async_runtime::spawn_blocking(move || audio.list_input_devices())
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn audio_list_processes(
    state: State<'_, AppState>,
) -> AppResult<Vec<AudioProcessSession>> {
    let audio = state.audio.clone();
    tauri::async_runtime::spawn_blocking(move || audio.list_processes())
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn audio_start_capture(
    state: State<'_, AppState>,
    source: AudioSourceMode,
    degraded_from_process: Option<bool>,
) -> AppResult<AudioRuntimeStatus> {
    let _session = crate::update::session_guard().await?;
    let audio = state.audio.clone();
    let degraded = degraded_from_process.unwrap_or(false);
    tauri::async_runtime::spawn_blocking(move || audio.start_capture(source, degraded))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn audio_stop_capture(state: State<'_, AppState>) -> AppResult<AudioRuntimeStatus> {
    let audio = state.audio.clone();
    tauri::async_runtime::spawn_blocking(move || audio.stop_capture())
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn audio_get_status(state: State<'_, AppState>) -> AppResult<AudioRuntimeStatus> {
    Ok(state.audio.status())
}

static PREVIEW_CAPTURE_GATE: OnceLock<Arc<tokio::sync::Semaphore>> = OnceLock::new();

fn preview_capture_gate() -> &'static Arc<tokio::sync::Semaphore> {
    PREVIEW_CAPTURE_GATE.get_or_init(|| Arc::new(tokio::sync::Semaphore::new(1)))
}

#[tauri::command]
pub async fn preview_capture_window(
    pid: u32,
    window_hwnd: Option<u64>,
    max_width: Option<u32>,
) -> AppResult<tauri::ipc::Response> {
    // Single-flight gate prevents hung/slow PrintWindow calls from piling up spawn_blocking
    // threads and GDI handles when toggling preview or switching targets rapidly.
    let gate = preview_capture_gate().clone();
    let Ok(Ok(permit)) = tokio::time::timeout(Duration::from_millis(80), gate.acquire_owned()).await
    else {
        let busy = crate::preview::encode_preview_packet(
            crate::preview::STATUS_CAPTURE_FAILED,
            0,
            0,
            "",
            &[],
        );
        return Ok(tauri::ipc::Response::new(busy));
    };

    let width = max_width.unwrap_or(480);
    let payload = tauri::async_runtime::spawn_blocking(move || {
        let _permit = permit;
        crate::preview::capture_process_window_preview(pid, window_hwnd, width)
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?;
    Ok(tauri::ipc::Response::new(payload))
}

#[tauri::command]
pub async fn asr_list_local_models(state: State<'_, AppState>) -> AppResult<Vec<LocalModelInfo>> {
    let asr = state.asr.clone();
    tauri::async_runtime::spawn_blocking(move || asr.list_local_models())
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn asr_download_model(
    state: State<'_, AppState>,
    model_id: String,
) -> AppResult<LocalModelInfo> {
    state.asr.download_model(&model_id).await
}

#[tauri::command]
pub async fn asr_cancel_download(
    state: State<'_, AppState>,
    model_id: String,
    keep_partial: Option<bool>,
) -> AppResult<bool> {
    state
        .asr
        .cancel_download_with_options(&model_id, keep_partial.unwrap_or(false))
}

#[tauri::command]
pub async fn asr_delete_model(state: State<'_, AppState>, model_id: String) -> AppResult<()> {
    let asr = state.asr.clone();
    tauri::async_runtime::spawn_blocking(move || asr.delete_model(&model_id))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn asr_import_local_model(
    state: State<'_, AppState>,
    path: String,
    name: String,
) -> AppResult<LocalModelInfo> {
    let asr = state.asr.clone();
    tauri::async_runtime::spawn_blocking(move || asr.import_local_model(&path, &name))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn asr_get_backend_info(state: State<'_, AppState>) -> AppResult<ActiveBackendInfo> {
    Ok(state.asr.get_backend_info())
}

#[tauri::command]
pub async fn asr_select_backend(
    state: State<'_, AppState>,
    preference: String,
) -> AppResult<ActiveBackendInfo> {
    let _session = crate::update::session_guard().await?;
    state.asr.apply_backend(preference, state.audio.as_ref(), &state.glossary).await
}

#[tauri::command]
pub async fn asr_start_local(
    state: State<'_, AppState>,
    model_id: Option<String>,
) -> AppResult<ActiveBackendInfo> {
    let _session = crate::update::session_guard().await?;
    let pcm_rx = state.audio.subscribe_pcm();
    state
        .asr
        .start_local(pcm_rx, &state.glossary, model_id, None)
        .await
}

#[tauri::command]
pub async fn asr_stop_local(state: State<'_, AppState>) -> AppResult<()> {
    let stop_res = state.asr.stop_local().await;
    let _ = state
        .translation
        .drain_in_flight(std::time::Duration::from_secs(3))
        .await;
    state.translation.cancel_all();
    state.translation.clear_context();
    stop_res
}

#[tauri::command]
pub async fn asr_start(
    state: State<'_, AppState>,
    provider: Option<String>,
    model_id: Option<String>,
) -> AppResult<AsrProviderKind> {
    let _session = crate::update::session_guard().await?;
    let provider_override = match provider.filter(|s| !s.trim().is_empty()) {
        Some(raw) => Some(parse_asr_provider_kind(&raw)?),
        None => None,
    };
    let pcm_rx = state.audio.subscribe_pcm();
    state
        .asr
        .start(pcm_rx, &state.glossary, provider_override, model_id, None)
        .await
}

#[tauri::command]
pub async fn asr_stop(state: State<'_, AppState>) -> AppResult<()> {
    let stop_res = state.asr.stop().await;
    let _ = state
        .translation
        .drain_in_flight(std::time::Duration::from_secs(3))
        .await;
    state.translation.cancel_all();
    state.translation.clear_context();
    stop_res
}

#[tauri::command]
pub async fn asr_switch_provider(
    state: State<'_, AppState>,
    provider: String,
) -> AppResult<AsrProviderKind> {
    let _session = crate::update::session_guard().await?;
    let (active_kind, _updated_cfg) = state
        .asr
        .switch_provider(&provider, state.audio.as_ref(), &state.glossary)
        .await?;
    Ok(active_kind)
}

#[tauri::command]
pub async fn asr_test_cloud_connection(
    state: State<'_, AppState>,
    provider: String,
) -> AppResult<ConnectionTestResult> {
    state
        .asr
        .test_cloud_connection(&provider, &state.glossary)
        .await
}

#[tauri::command]
pub async fn nlp_analyze_japanese(text: String) -> AppResult<Vec<SubtitleToken>> {
    tauri::async_runtime::spawn_blocking(move || analyze_japanese(&text))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn subtitle_get_live_snapshot(
    state: State<'_, AppState>,
) -> AppResult<LiveSubtitleSnapshot> {
    Ok(state.live_subtitles.snapshot())
}

#[tauri::command]
pub async fn subtitle_clear_live(
    app: AppHandle,
    state: State<'_, AppState>,
) -> AppResult<SubtitleClearEvent> {
    let cleared = state.live_subtitles.clear();
    let _ = app.emit("subtitle:cleared", &cleared);
    Ok(cleared)
}

/// Atomically switches subtitle display mode (`original_only` / `bilingual` / `translated_only`)
/// together with `translation.enabled` so both windows and the backend translation service stay
/// strictly synchronized. When translation turns on, automatically backfills the latest finalized
/// untranslated utterance so users see immediate feedback.
#[tauri::command]
pub async fn subtitle_set_translation_mode(
    state: State<'_, AppState>,
    display_mode: SubtitleDisplayMode,
) -> AppResult<AppConfig> {
    let should_enable_translation = !matches!(display_mode, SubtitleDisplayMode::OriginalOnly);
    let store = state.config.clone();
    let config = tauri::async_runtime::spawn_blocking(move || {
        let updated = store.update_with_if_changed(|cfg| {
            let mut changed = false;
            if cfg.overlay.display_mode != display_mode {
                cfg.overlay.display_mode = display_mode;
                changed = true;
            }
            if cfg.translation.enabled != should_enable_translation {
                cfg.translation.enabled = should_enable_translation;
                changed = true;
            }
            changed
        })?;
        match updated {
            Some(cfg) => Ok(cfg),
            None => store.get(),
        }
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))??;

    if should_enable_translation {
        if let Some((utterance_id, text_ja)) = state.live_subtitles.latest_untranslated_final() {
            state
                .translation
                .enqueue_final_utterance(utterance_id, text_ja);
        }
    }

    Ok(config)
}

#[tauri::command]
pub async fn main_open_settings_section(app: AppHandle, section: String) -> AppResult<()> {
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
    }
    let _ = app.emit("main:open-settings-section", section);
    Ok(())
}

#[tauri::command]
pub async fn translate_test_profile(
    state: State<'_, AppState>,
    role: String,
) -> AppResult<ConnectionTestResult> {
    let parsed_role = parse_translation_role(&role)?;
    state.translation.test_profile(parsed_role).await
}

#[tauri::command]
pub async fn translate_list_presets() -> AppResult<Vec<LlmPreset>> {
    Ok(list_llm_presets())
}

#[tauri::command]
pub async fn translate_sentence_manual(
    state: State<'_, AppState>,
    utterance_id: String,
    text_ja: String,
) -> AppResult<String> {
    state
        .translation
        .translate_sentence_manual(utterance_id, text_ja)
        .await
}

#[tauri::command]
pub async fn translate_test_endpoint(
    state: State<'_, AppState>,
    endpoint: LlmProviderEndpoint,
) -> AppResult<ConnectionTestResult> {
    Ok(state.translation.test_endpoint(&endpoint).await)
}

#[tauri::command]
pub async fn dict_lookup(
    state: State<'_, AppState>,
    surface: String,
    lemma: String,
    reading: Option<String>,
) -> AppResult<DictLookupResult> {
    let dictionary = state.dictionary.clone();
    tauri::async_runtime::spawn_blocking(move || {
        dictionary.lookup(&surface, &lemma, reading.as_deref())
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn dict_list(state: State<'_, AppState>) -> AppResult<Vec<DictionaryInfo>> {
    let dictionary = state.dictionary.clone();
    tauri::async_runtime::spawn_blocking(move || dictionary.list_dictionaries())
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn dict_import_yomitan(
    state: State<'_, AppState>,
    zip_path: String,
) -> AppResult<DictionaryInfo> {
    let dictionary = state.dictionary.clone();
    let path = PathBuf::from(zip_path);
    tauri::async_runtime::spawn_blocking(move || dictionary.import_yomitan(&path))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn dict_set_enabled(
    state: State<'_, AppState>,
    dict_id: String,
    enabled: bool,
) -> AppResult<()> {
    let dictionary = state.dictionary.clone();
    tauri::async_runtime::spawn_blocking(move || dictionary.set_enabled(&dict_id, enabled))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn dict_reorder(
    state: State<'_, AppState>,
    ordered_ids: Vec<String>,
) -> AppResult<()> {
    let dictionary = state.dictionary.clone();
    tauri::async_runtime::spawn_blocking(move || dictionary.reorder(&ordered_ids))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn dict_delete(state: State<'_, AppState>, dict_id: String) -> AppResult<()> {
    let dictionary = state.dictionary.clone();
    tauri::async_runtime::spawn_blocking(move || dictionary.delete(&dict_id))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn dict_ai_explain_stream(
    state: State<'_, AppState>,
    req: AiExplainRequest,
) -> AppResult<()> {
    state.dictionary.start_ai_explain_stream(req)
}

#[tauri::command]
pub async fn dict_ai_explain_cancel(
    state: State<'_, AppState>,
    request_id: String,
) -> AppResult<()> {
    state.dictionary.cancel_ai_explain(&request_id);
    Ok(())
}

#[tauri::command]
pub async fn history_list_sessions(
    state: State<'_, AppState>,
    limit: u32,
    offset: u32,
) -> AppResult<Vec<SessionSummary>> {
    let storage = state.storage.clone();
    tauri::async_runtime::spawn_blocking(move || storage.list_sessions(limit, offset))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn history_get_session(
    state: State<'_, AppState>,
    session_id: String,
) -> AppResult<Option<SessionSummary>> {
    let storage = state.storage.clone();
    tauri::async_runtime::spawn_blocking(move || storage.get_session(&session_id))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn history_get_session_utterances(
    state: State<'_, AppState>,
    session_id: String,
    limit: u32,
    offset: u32,
) -> AppResult<Vec<UtteranceRecord>> {
    let storage = state.storage.clone();
    tauri::async_runtime::spawn_blocking(move || {
        storage.get_session_utterances(&session_id, limit, offset)
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn history_search(
    state: State<'_, AppState>,
    query: String,
    session_id: Option<String>,
    limit: u32,
) -> AppResult<Vec<UtteranceSearchHit>> {
    let storage = state.storage.clone();
    tauri::async_runtime::spawn_blocking(move || {
        storage.search(&query, session_id.as_deref(), limit)
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn history_rename_session(
    state: State<'_, AppState>,
    session_id: String,
    title: String,
) -> AppResult<SessionSummary> {
    let storage = state.storage.clone();
    tauri::async_runtime::spawn_blocking(move || storage.rename_session(&session_id, &title))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn history_delete_session(
    state: State<'_, AppState>,
    session_id: String,
) -> AppResult<()> {
    let storage = state.storage.clone();
    tauri::async_runtime::spawn_blocking(move || storage.delete_session(&session_id))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn history_play_audio_clip(
    state: State<'_, AppState>,
    utterance_id: String,
) -> AppResult<()> {
    let storage = state.storage.clone();
    tauri::async_runtime::spawn_blocking(move || storage.play_audio_clip(&utterance_id))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn history_stop_audio_clip(state: State<'_, AppState>) -> AppResult<()> {
    let storage = state.storage.clone();
    tauri::async_runtime::spawn_blocking(move || storage.stop_audio_clip())
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn history_read_audio_clip(
    state: State<'_, AppState>,
    utterance_id: String,
) -> AppResult<AudioClipData> {
    let storage = state.storage.clone();
    tauri::async_runtime::spawn_blocking(move || storage.read_audio_clip(&utterance_id))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn history_export_session(
    state: State<'_, AppState>,
    session_id: String,
    format: ExportFormat,
    include_translation: bool,
    output_path: String,
    content_mode: Option<SubtitleDisplayMode>,
) -> AppResult<ExportSessionResult> {
    let storage = state.storage.clone();
    let path = PathBuf::from(output_path);
    let mode = content_mode.unwrap_or(if include_translation {
        SubtitleDisplayMode::Bilingual
    } else {
        SubtitleDisplayMode::OriginalOnly
    });
    tauri::async_runtime::spawn_blocking(move || {
        storage.export_session_with_mode(&session_id, format, mode, &path)
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn audio_cache_get_stats(state: State<'_, AppState>) -> AppResult<AudioCacheStats> {
    let storage = state.storage.clone();
    tauri::async_runtime::spawn_blocking(move || storage.get_audio_cache_stats())
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn audio_cache_clear_all(state: State<'_, AppState>) -> AppResult<u64> {
    let storage = state.storage.clone();
    tauri::async_runtime::spawn_blocking(move || storage.clear_audio_cache())
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn vocab_add(
    state: State<'_, AppState>,
    input: CreateVocabInput,
) -> AppResult<VocabItem> {
    let vocab = state.vocab.clone();
    tauri::async_runtime::spawn_blocking(move || vocab.add(input))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn vocab_list(
    state: State<'_, AppState>,
    filter: Option<VocabListFilter>,
) -> AppResult<Vec<VocabItem>> {
    let vocab = state.vocab.clone();
    tauri::async_runtime::spawn_blocking(move || vocab.list(filter.unwrap_or_default()))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn vocab_list_ids(
    state: State<'_, AppState>,
    filter: Option<VocabListFilter>,
) -> AppResult<Vec<String>> {
    let vocab = state.vocab.clone();
    tauri::async_runtime::spawn_blocking(move || {
        vocab.list_matching_ids(filter.unwrap_or_default())
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn vocab_list_tags(state: State<'_, AppState>) -> AppResult<Vec<String>> {
    let vocab = state.vocab.clone();
    tauri::async_runtime::spawn_blocking(move || vocab.list_tags())
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn vocab_update(
    state: State<'_, AppState>,
    id: String,
    patch: UpdateVocabInput,
) -> AppResult<VocabItem> {
    let vocab = state.vocab.clone();
    tauri::async_runtime::spawn_blocking(move || vocab.update(&id, patch))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn vocab_delete(state: State<'_, AppState>, id: String) -> AppResult<()> {
    let vocab = state.vocab.clone();
    tauri::async_runtime::spawn_blocking(move || vocab.delete(&id))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn vocab_exists(
    state: State<'_, AppState>,
    lemma: String,
) -> AppResult<Option<VocabItem>> {
    let vocab = state.vocab.clone();
    tauri::async_runtime::spawn_blocking(move || vocab.exists(&lemma))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn vocab_get_review_queue(
    state: State<'_, AppState>,
    limit: u32,
) -> AppResult<ReviewQueueResponse> {
    let vocab = state.vocab.clone();
    tauri::async_runtime::spawn_blocking(move || vocab.get_review_queue(limit))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn vocab_submit_review(
    state: State<'_, AppState>,
    vocab_id: String,
    rating: ReviewRating,
) -> AppResult<VocabItem> {
    let vocab = state.vocab.clone();
    tauri::async_runtime::spawn_blocking(move || vocab.submit_review(&vocab_id, rating))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn vocab_get_stats(state: State<'_, AppState>) -> AppResult<VocabStats> {
    let vocab = state.vocab.clone();
    tauri::async_runtime::spawn_blocking(move || vocab.get_stats())
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn vocab_play_audio(state: State<'_, AppState>, vocab_id: String) -> AppResult<()> {
    let vocab = state.vocab.clone();
    tauri::async_runtime::spawn_blocking(move || vocab.play_vocab_audio(&vocab_id))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn vocab_stop_audio(state: State<'_, AppState>) -> AppResult<()> {
    let vocab = state.vocab.clone();
    tauri::async_runtime::spawn_blocking(move || vocab.stop_vocab_audio())
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn vocab_read_audio(
    state: State<'_, AppState>,
    vocab_id: String,
) -> AppResult<AudioClipData> {
    let vocab = state.vocab.clone();
    tauri::async_runtime::spawn_blocking(move || vocab.read_vocab_audio(&vocab_id))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn anki_test_connection(
    state: State<'_, AppState>,
    endpoint: Option<String>,
) -> AppResult<AnkiConnectInfo> {
    state.vocab.anki_test_connection(endpoint.as_deref()).await
}

#[tauri::command]
pub async fn anki_get_model_fields(
    state: State<'_, AppState>,
    endpoint: Option<String>,
    model_name: String,
) -> AppResult<Vec<String>> {
    state
        .vocab
        .anki_get_model_fields(endpoint.as_deref(), &model_name)
        .await
}

#[tauri::command]
pub async fn anki_push_vocab(
    state: State<'_, AppState>,
    vocab_ids: Vec<String>,
    mapping: AnkiPushOptions,
) -> AppResult<AnkiPushResult> {
    state.vocab.anki_push_vocab(&vocab_ids, &mapping).await
}

#[tauri::command]
pub async fn vocab_export_tsv(
    state: State<'_, AppState>,
    output_path: String,
    filter: Option<VocabListFilter>,
) -> AppResult<ExportTsvResult> {
    let vocab = state.vocab.clone();
    let path = PathBuf::from(output_path);
    tauri::async_runtime::spawn_blocking(move || vocab.export_tsv(&path, filter))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn system_open_data_dir(state: State<'_, AppState>) -> AppResult<()> {
    let dir = state.paths.data_dir.clone();
    std::fs::create_dir_all(&dir)?;
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("explorer")
            .arg(&dir)
            .spawn()
            .map_err(|err| AppError::Internal(format!("无法打开数据目录: {err}")))?;
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open")
            .arg(&dir)
            .spawn()
            .map_err(|err| AppError::Internal(format!("无法打开数据目录: {err}")))?;
        Ok(())
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos")))]
    {
        std::process::Command::new("xdg-open")
            .arg(&dir)
            .spawn()
            .map_err(|err| AppError::Internal(format!("无法打开数据目录: {err}")))?;
        Ok(())
    }
}

#[cfg(target_os = "windows")]
fn encode_utf16_null(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

#[cfg(target_os = "windows")]
fn build_win_file_filter(extensions: &[String]) -> Vec<u16> {
    let cleaned: Vec<String> = extensions
        .iter()
        .map(|ext| ext.trim().trim_start_matches('.').to_ascii_lowercase())
        .filter(|ext| !ext.is_empty())
        .collect();
    let mut filter = Vec::new();
    if !cleaned.is_empty() {
        let patterns: Vec<String> = cleaned.iter().map(|ext| format!("*.{ext}")).collect();
        let label = format!("支持的文件 ({})", patterns.join(", "));
        let pattern = patterns.join(";");
        filter.extend(label.encode_utf16());
        filter.push(0);
        filter.extend(pattern.encode_utf16());
        filter.push(0);
    }
    filter.extend("所有文件 (*.*)".encode_utf16());
    filter.push(0);
    filter.extend("*.*".encode_utf16());
    filter.push(0);
    filter.push(0);
    filter
}

#[cfg(target_os = "windows")]
fn decode_utf16_z(buf: &[u16]) -> String {
    let end = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..end])
}

#[cfg(target_os = "windows")]
#[repr(C)]
struct WinOpenFileNameW {
    l_struct_size: u32,
    hwnd_owner: isize,
    h_instance: isize,
    lpstr_filter: *const u16,
    lpstr_custom_filter: *mut u16,
    n_max_cust_filter: u32,
    n_filter_index: u32,
    lpstr_file: *mut u16,
    n_max_file: u32,
    lpstr_file_title: *mut u16,
    n_max_file_title: u32,
    lpstr_initial_dir: *const u16,
    lpstr_title: *const u16,
    flags: u32,
    n_file_offset: u16,
    n_file_extension: u16,
    lpstr_def_ext: *const u16,
    l_cust_data: isize,
    lpfn_hook: isize,
    lp_template_name: *const u16,
    pv_reserved: *mut std::ffi::c_void,
    dw_reserved: u32,
    flags_ex: u32,
}

#[cfg(target_os = "windows")]
#[link(name = "comdlg32")]
extern "system" {
    fn GetOpenFileNameW(lpofn: *mut WinOpenFileNameW) -> i32;
    fn GetSaveFileNameW(lpofn: *mut WinOpenFileNameW) -> i32;
}

#[cfg(target_os = "windows")]
const WIN_OFN_OVERWRITEPROMPT: u32 = 0x0000_0002;
#[cfg(target_os = "windows")]
const WIN_OFN_NOCHANGEDIR: u32 = 0x0000_0008;
#[cfg(target_os = "windows")]
const WIN_OFN_PATHMUSTEXIST: u32 = 0x0000_0800;
#[cfg(target_os = "windows")]
const WIN_OFN_FILEMUSTEXIST: u32 = 0x0000_1000;
#[cfg(target_os = "windows")]
const WIN_OFN_EXPLORER: u32 = 0x0008_0000;

#[tauri::command]
pub async fn dialog_pick_open_file(
    title: Option<String>,
    extensions: Option<Vec<String>>,
) -> AppResult<Option<String>> {
    #[cfg(target_os = "windows")]
    {
        let title_text = title.unwrap_or_else(|| "选择文件".to_string());
        let exts = extensions.unwrap_or_default();
        tauri::async_runtime::spawn_blocking(move || {
            let mut file_buf = vec![0u16; 4096];
            let title_w = encode_utf16_null(&title_text);
            let filter_w = build_win_file_filter(&exts);

            let mut ofn = WinOpenFileNameW {
                l_struct_size: std::mem::size_of::<WinOpenFileNameW>() as u32,
                hwnd_owner: 0,
                h_instance: 0,
                lpstr_filter: filter_w.as_ptr(),
                lpstr_custom_filter: std::ptr::null_mut(),
                n_max_cust_filter: 0,
                n_filter_index: 1,
                lpstr_file: file_buf.as_mut_ptr(),
                n_max_file: file_buf.len() as u32,
                lpstr_file_title: std::ptr::null_mut(),
                n_max_file_title: 0,
                lpstr_initial_dir: std::ptr::null(),
                lpstr_title: title_w.as_ptr(),
                flags: WIN_OFN_EXPLORER
                    | WIN_OFN_FILEMUSTEXIST
                    | WIN_OFN_PATHMUSTEXIST
                    | WIN_OFN_NOCHANGEDIR,
                n_file_offset: 0,
                n_file_extension: 0,
                lpstr_def_ext: std::ptr::null(),
                l_cust_data: 0,
                lpfn_hook: 0,
                lp_template_name: std::ptr::null(),
                pv_reserved: std::ptr::null_mut(),
                dw_reserved: 0,
                flags_ex: 0,
            };

            let accepted = unsafe { GetOpenFileNameW(&mut ofn) != 0 };
            if accepted {
                let path = decode_utf16_z(&file_buf);
                Ok(if path.is_empty() { None } else { Some(path) })
            } else {
                Ok(None)
            }
        })
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (title, extensions);
        Ok(None)
    }
}

#[tauri::command]
pub async fn dialog_pick_save_file(
    default_name: Option<String>,
    extension: Option<String>,
) -> AppResult<Option<String>> {
    #[cfg(target_os = "windows")]
    {
        let name = default_name.unwrap_or_default();
        let ext = extension
            .unwrap_or_default()
            .trim()
            .trim_start_matches('.')
            .to_string();
        tauri::async_runtime::spawn_blocking(move || {
            let mut file_buf = vec![0u16; 4096];
            for (idx, code_unit) in name.encode_utf16().take(file_buf.len() - 1).enumerate() {
                file_buf[idx] = code_unit;
            }
            let exts = if ext.is_empty() {
                Vec::new()
            } else {
                vec![ext.clone()]
            };
            let filter_w = build_win_file_filter(&exts);
            let def_ext_w = if ext.is_empty() {
                None
            } else {
                Some(encode_utf16_null(&ext))
            };
            let title_w = encode_utf16_null("选择保存位置");

            let mut ofn = WinOpenFileNameW {
                l_struct_size: std::mem::size_of::<WinOpenFileNameW>() as u32,
                hwnd_owner: 0,
                h_instance: 0,
                lpstr_filter: filter_w.as_ptr(),
                lpstr_custom_filter: std::ptr::null_mut(),
                n_max_cust_filter: 0,
                n_filter_index: 1,
                lpstr_file: file_buf.as_mut_ptr(),
                n_max_file: file_buf.len() as u32,
                lpstr_file_title: std::ptr::null_mut(),
                n_max_file_title: 0,
                lpstr_initial_dir: std::ptr::null(),
                lpstr_title: title_w.as_ptr(),
                flags: WIN_OFN_EXPLORER
                    | WIN_OFN_OVERWRITEPROMPT
                    | WIN_OFN_PATHMUSTEXIST
                    | WIN_OFN_NOCHANGEDIR,
                n_file_offset: 0,
                n_file_extension: 0,
                lpstr_def_ext: def_ext_w
                    .as_ref()
                    .map_or(std::ptr::null(), |v| v.as_ptr()),
                l_cust_data: 0,
                lpfn_hook: 0,
                lp_template_name: std::ptr::null(),
                pv_reserved: std::ptr::null_mut(),
                dw_reserved: 0,
                flags_ex: 0,
            };

            let accepted = unsafe { GetSaveFileNameW(&mut ofn) != 0 };
            if accepted {
                let path = decode_utf16_z(&file_buf);
                Ok(if path.is_empty() { None } else { Some(path) })
            } else {
                Ok(None)
            }
        })
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (default_name, extension);
        Ok(None)
    }
}
