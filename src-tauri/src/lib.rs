pub mod asr;
pub mod audio;
pub mod commands;
pub mod config;
pub mod db;
pub mod error;
pub mod glossary;
pub mod nlp;
pub mod paths;

use std::path::Path;
use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Emitter, Manager, WindowEvent};
use tracing::info;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{fmt, EnvFilter};

use crate::asr::{
    ActiveBackendInfo, AsrConnectionStatusEvent, AsrEventSink, AsrManager, AsrOutputEvent,
    ModelDownloadProgressEvent,
};
use crate::audio::{
    create_audio_capture, AudioCapture, AudioEventSink, AudioLevelEvent, AudioRuntimeStatus,
};
use crate::config::ConfigStore;
use crate::db::Database;
use crate::glossary::GlossaryStore;
use crate::nlp::global_analyzer;
use crate::paths::AppPaths;

pub struct AppState {
    pub paths: AppPaths,
    pub config: Arc<ConfigStore>,
    pub db: Database,
    pub glossary: GlossaryStore,
    pub audio: Arc<dyn AudioCapture>,
    pub asr: Arc<AsrManager>,
    _log_guard: Mutex<Option<WorkerGuard>>,
}

struct TauriAudioEventSink {
    app: AppHandle,
}

impl AudioEventSink for TauriAudioEventSink {
    fn on_level(&self, level: AudioLevelEvent) {
        let _ = self.app.emit("audio:level", &level);
    }

    fn on_status(&self, status: AudioRuntimeStatus) {
        let _ = self.app.emit("audio:status", &status);
    }
}

struct TauriAsrEventSink {
    app: AppHandle,
}

impl AsrEventSink for TauriAsrEventSink {
    fn on_backend_status(&self, info: ActiveBackendInfo) {
        let _ = self.app.emit("asr:backend-status", &info);
    }

    fn on_model_download_progress(&self, progress: ModelDownloadProgressEvent) {
        let _ = self.app.emit("asr:model-download-progress", &progress);
    }

    fn on_output(&self, output: AsrOutputEvent) {
        let _ = self.app.emit("asr:output", &output);
    }

    fn on_connection_status(&self, status: AsrConnectionStatusEvent) {
        let _ = self.app.emit("asr:connection-status", &status);
    }
}

fn init_logging(logs_dir: &Path) -> WorkerGuard {
    let file_appender = tracing_appender::rolling::daily(logs_dir, "kotobalive.log");
    let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);

    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("kotobalive_lib=info,info"));

    let _ = tracing_subscriber::registry()
        .with(filter)
        .with(fmt::layer().compact())
        .with(fmt::layer().with_ansi(false).with_writer(non_blocking))
        .try_init();

    guard
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tauri::Builder::default()
        .setup(|app| {
            let data_dir = app.path().app_data_dir()?;
            let paths = AppPaths::from_data_dir(data_dir)?;
            let log_guard = init_logging(&paths.logs_dir);

            let config = Arc::new(ConfigStore::load_or_init(paths.config_file.clone())?);
            let db = Database::open(&paths.db_file)?;
            let glossary = GlossaryStore::new(db.clone());
            let audio_sink = Arc::new(TauriAudioEventSink {
                app: app.handle().clone(),
            });
            let audio = create_audio_capture(audio_sink);
            let asr_sink = Arc::new(TauriAsrEventSink {
                app: app.handle().clone(),
            });
            let asr = Arc::new(AsrManager::new(
                paths.models_dir.clone(),
                config.clone(),
                asr_sink,
            )?);
            let _ = global_analyzer()?;

            info!(
                data_dir = %paths.data_dir.display(),
                "KotobaLive backend initialized"
            );

            app.manage(AppState {
                paths,
                config,
                db,
                glossary,
                audio,
                asr,
                _log_guard: Mutex::new(Some(log_guard)),
            });

            Ok(())
        })
        .on_window_event(|window, event| {
            if window.label() == "main" {
                if let WindowEvent::CloseRequested { .. } = event {
                    if let Some(state) = window.try_state::<AppState>() {
                        let asr = state.asr.clone();
                        let _ = tauri::async_runtime::block_on(asr.stop());
                        let _ = state.audio.stop_capture();
                    }
                    window.app_handle().exit(0);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::app_ping,
            commands::config_get,
            commands::config_update,
            commands::glossary_list_profiles,
            commands::glossary_create_profile,
            commands::glossary_update_profile,
            commands::glossary_delete_profile,
            commands::glossary_set_active_profile,
            commands::glossary_list_entries,
            commands::glossary_upsert_entry,
            commands::glossary_delete_entry,
            commands::glossary_export,
            commands::glossary_import,
            commands::overlay_toggle_visibility,
            commands::audio_get_capabilities,
            commands::audio_list_devices,
            commands::audio_list_input_devices,
            commands::audio_list_processes,
            commands::audio_start_capture,
            commands::audio_stop_capture,
            commands::audio_get_status,
            commands::asr_list_local_models,
            commands::asr_download_model,
            commands::asr_cancel_download,
            commands::asr_delete_model,
            commands::asr_import_local_model,
            commands::asr_get_backend_info,
            commands::asr_select_backend,
            commands::asr_start_local,
            commands::asr_stop_local,
            commands::asr_start,
            commands::asr_stop,
            commands::asr_switch_provider,
            commands::asr_test_cloud_connection,
            commands::nlp_analyze_japanese,
        ])
        .run(tauri::generate_context!())
        .expect("error while running KotobaLive");
}
