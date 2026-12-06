use std::path::PathBuf;

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

use crate::asr::{parse_asr_provider_kind, ActiveBackendInfo, ConnectionTestResult, LocalModelInfo};
use crate::audio::{
    detect_os_info, AudioCaptureCapabilities, AudioInputDevice, AudioOutputDevice,
    AudioProcessSession, AudioRuntimeStatus, AudioSourceMode,
};
use crate::config::{AppConfig, AsrProviderKind};
use crate::dictionary::{AiExplainRequest, DictLookupResult, DictionaryInfo};
use crate::error::{AppError, AppResult};
use crate::glossary::{
    CreateGlossaryProfileInput, GlossaryEntry, GlossaryFormat, GlossaryImportResult,
    GlossaryProfile, UpdateGlossaryProfileInput, UpsertGlossaryEntryInput,
};
use crate::nlp::{analyze_japanese, SubtitleToken};
use crate::overlay::{LogicalRect, OverlayBounds, OverlayRuntimeState};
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
    app: AppHandle,
    state: State<'_, AppState>,
    config: AppConfig,
) -> AppResult<AppConfig> {
    let store = state.config.clone();
    let updated = tauri::async_runtime::spawn_blocking(move || store.update(config))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))??;
    state.overlay.on_config_updated(&app, &updated);
    state.translation.on_config_updated(&updated);
    state.storage.enqueue_enforce_quota();
    let _ = app.emit("config:updated", &updated);
    Ok(updated)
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
    tauri::async_runtime::spawn_blocking(move || store.delete_profile(&id))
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
        GlossaryFormat::Csv => {
            let target_id = match profile_id.filter(|id| !id.trim().is_empty()) {
                Some(id) => id,
                None => {
                    let created = store.create_profile(
                        "Imported CSV Glossary".to_string(),
                        "Imported from CSV".to_string(),
                    )?;
                    created.id
                }
            };
            store.import_profile_csv(&target_id, &payload)
        }
    })
    .await
    .map_err(|err| AppError::Internal(err.to_string()))??;
    state.asr.refresh_glossary_prompt(&state.glossary).await;
    Ok(result)
}

#[tauri::command]
pub async fn overlay_toggle_visibility(
    app: AppHandle,
    state: State<'_, AppState>,
    visible: bool,
) -> AppResult<bool> {
    state.overlay.set_visibility(&app, visible)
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
    tauri::async_runtime::spawn_blocking(move || overlay.set_locked(&app, locked, true))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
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
) -> AppResult<OverlayBounds> {
    let overlay = state.overlay.clone();
    tauri::async_runtime::spawn_blocking(move || overlay.save_bounds(&app, bounds))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn overlay_set_geometry(
    app: AppHandle,
    state: State<'_, AppState>,
    x: i32,
    y: i32,
    width: f64,
    height: f64,
) -> AppResult<OverlayBounds> {
    state.overlay.set_geometry(&app, x, y, width, height)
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
pub async fn asr_cancel_download(state: State<'_, AppState>, model_id: String) -> AppResult<bool> {
    state.asr.cancel_download(&model_id)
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
    app: AppHandle,
    state: State<'_, AppState>,
    preference: String,
) -> AppResult<ActiveBackendInfo> {
    let asr = state.asr.clone();
    let (info, updated_cfg) =
        tauri::async_runtime::spawn_blocking(move || asr.select_backend(&preference))
            .await
            .map_err(|err| AppError::Internal(err.to_string()))??;
    let _ = app.emit("config:updated", &updated_cfg);
    Ok(info)
}

#[tauri::command]
pub async fn asr_start_local(
    state: State<'_, AppState>,
    model_id: Option<String>,
) -> AppResult<ActiveBackendInfo> {
    let pcm_rx = state.audio.subscribe_pcm();
    state
        .asr
        .start_local(pcm_rx, &state.glossary, model_id, None)
        .await
}

#[tauri::command]
pub async fn asr_stop_local(state: State<'_, AppState>) -> AppResult<()> {
    state.translation.cancel_all();
    state.translation.clear_context();
    state.asr.stop_local().await
}

#[tauri::command]
pub async fn asr_start(
    state: State<'_, AppState>,
    provider: Option<String>,
    model_id: Option<String>,
) -> AppResult<AsrProviderKind> {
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
    state.translation.cancel_all();
    state.translation.clear_context();
    state.asr.stop().await
}

#[tauri::command]
pub async fn asr_switch_provider(
    app: AppHandle,
    state: State<'_, AppState>,
    provider: String,
) -> AppResult<AsrProviderKind> {
    let (active_kind, updated_cfg) = state
        .asr
        .switch_provider(&provider, state.audio.as_ref(), &state.glossary)
        .await?;
    let _ = app.emit("config:updated", &updated_cfg);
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
) -> AppResult<ExportSessionResult> {
    let storage = state.storage.clone();
    let path = PathBuf::from(output_path);
    tauri::async_runtime::spawn_blocking(move || {
        storage.export_session(&session_id, format, include_translation, &path)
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
