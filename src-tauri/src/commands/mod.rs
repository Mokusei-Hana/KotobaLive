use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager, State};

use crate::config::AppConfig;
use crate::error::{AppError, AppResult};
use crate::glossary::{
    CreateGlossaryProfileInput, GlossaryEntry, GlossaryFormat, GlossaryImportResult,
    GlossaryProfile, UpdateGlossaryProfileInput, UpsertGlossaryEntryInput,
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
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn glossary_set_active_profile(
    state: State<'_, AppState>,
    profile_id: Option<String>,
) -> AppResult<()> {
    let store = state.glossary.clone();
    tauri::async_runtime::spawn_blocking(move || store.set_active_profile(profile_id))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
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
    tauri::async_runtime::spawn_blocking(move || store.upsert_entry(input))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn glossary_delete_entry(state: State<'_, AppState>, id: String) -> AppResult<()> {
    let store = state.glossary.clone();
    tauri::async_runtime::spawn_blocking(move || store.delete_entry(&id))
        .await
        .map_err(|err| AppError::Internal(err.to_string()))?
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
    tauri::async_runtime::spawn_blocking(move || match format {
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
    .map_err(|err| AppError::Internal(err.to_string()))?
}

#[tauri::command]
pub async fn overlay_toggle_visibility(app: AppHandle, visible: bool) -> AppResult<bool> {
    let overlay = app
        .get_webview_window("overlay")
        .ok_or_else(|| AppError::NotFound("overlay window".to_string()))?;

    if visible {
        overlay.show()?;
    } else {
        overlay.hide()?;
    }

    let _ = app.emit("overlay:visibility", visible);
    Ok(visible)
}

#[cfg(target_os = "windows")]
fn detect_os_info() -> (String, String, Option<u32>) {
    #[repr(C)]
    struct OsVersionInfoW {
        dw_os_version_info_size: u32,
        dw_major_version: u32,
        dw_minor_version: u32,
        dw_build_number: u32,
        dw_platform_id: u32,
        sz_csd_version: [u16; 128],
    }

    #[link(name = "ntdll")]
    extern "system" {
        fn RtlGetVersion(lp_version_information: *mut OsVersionInfoW) -> i32;
    }

    let mut info = OsVersionInfoW {
        dw_os_version_info_size: std::mem::size_of::<OsVersionInfoW>() as u32,
        dw_major_version: 0,
        dw_minor_version: 0,
        dw_build_number: 0,
        dw_platform_id: 0,
        sz_csd_version: [0; 128],
    };

    // SAFETY: `info` is validly initialized with its exact byte size per RtlGetVersion contract.
    let status = unsafe { RtlGetVersion(&mut info) };
    if status == 0 {
        let name = if info.dw_major_version == 10 && info.dw_build_number >= 22000 {
            "Windows 11"
        } else {
            "Windows"
        };
        let version = format!(
            "{}.{}.{}",
            info.dw_major_version, info.dw_minor_version, info.dw_build_number
        );
        (name.to_string(), version, Some(info.dw_build_number))
    } else {
        ("Windows".to_string(), "unknown".to_string(), None)
    }
}

#[cfg(not(target_os = "windows"))]
fn detect_os_info() -> (String, String, Option<u32>) {
    (
        std::env::consts::OS.to_string(),
        std::env::consts::ARCH.to_string(),
        None,
    )
}
