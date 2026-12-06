pub mod asr;
pub mod audio;
pub mod commands;
pub mod config;
pub mod db;
pub mod dictionary;
pub mod error;
pub mod glossary;
pub mod nlp;
pub mod overlay;
pub mod paths;
pub mod translate;

use std::path::Path;
use std::sync::{Arc, Mutex, RwLock};

use tauri::{AppHandle, Emitter, Manager, WindowEvent};
use tracing::info;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{fmt, EnvFilter};
use uuid::Uuid;

use crate::asr::{
    ActiveBackendInfo, AsrConnectionState, AsrConnectionStatusEvent, AsrEventSink, AsrManager,
    AsrOutputEvent, AsrStage, ModelDownloadProgressEvent,
};
use crate::audio::{
    create_audio_capture, AudioCapture, AudioEventSink, AudioLevelEvent, AudioRuntimeStatus,
};
use crate::config::ConfigStore;
use crate::db::Database;
use crate::dictionary::{
    AiExplainDeltaEvent, DictImportProgressEvent, DictionaryEventSink, DictionaryService,
};
use crate::glossary::GlossaryStore;
use crate::nlp::{build_subtitle_event, global_analyzer};
use crate::overlay::OverlayManager;
use crate::paths::AppPaths;
use crate::translate::{TranslationDeltaEvent, TranslationEventSink, TranslationService};

pub struct AppState {
    pub paths: AppPaths,
    pub config: Arc<ConfigStore>,
    pub db: Database,
    pub glossary: GlossaryStore,
    pub audio: Arc<dyn AudioCapture>,
    pub asr: Arc<AsrManager>,
    pub translation: Arc<TranslationService>,
    pub dictionary: Arc<DictionaryService>,
    pub overlay: Arc<OverlayManager>,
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

struct TauriTranslationEventSink {
    app: AppHandle,
}

impl TranslationEventSink for TauriTranslationEventSink {
    fn on_delta(&self, event: TranslationDeltaEvent) {
        let _ = self.app.emit("subtitle:translation", &event);
    }
}

struct TauriDictionaryEventSink {
    app: AppHandle,
}

impl DictionaryEventSink for TauriDictionaryEventSink {
    fn on_import_progress(&self, event: DictImportProgressEvent) {
        let _ = self.app.emit("dict:import-progress", &event);
    }

    fn on_ai_explain_delta(&self, event: AiExplainDeltaEvent) {
        let _ = self.app.emit("dict:ai-explain-delta", &event);
    }
}

struct TauriAsrEventSink {
    app: AppHandle,
    session_id: RwLock<String>,
    translation: Arc<TranslationService>,
}

impl TauriAsrEventSink {
    fn new(app: AppHandle, translation: Arc<TranslationService>) -> Self {
        Self {
            app,
            session_id: RwLock::new(Uuid::new_v4().to_string()),
            translation,
        }
    }

    fn current_session_id(&self) -> String {
        self.session_id
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| "session-default".to_string())
    }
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
        if !output.text_ja.trim().is_empty() {
            let subtitle = build_subtitle_event(self.current_session_id(), &output);
            let _ = self.app.emit("subtitle:update", &subtitle);
            if output.stage == AsrStage::Final {
                self.translation
                    .enqueue_final_utterance(output.utterance_id, output.text_ja);
            }
        }
    }

    fn on_connection_status(&self, status: AsrConnectionStatusEvent) {
        if status.state == AsrConnectionState::Connected {
            if let Ok(mut guard) = self.session_id.write() {
                *guard = Uuid::new_v4().to_string();
            }
        } else if status.state == AsrConnectionState::Stopped {
            self.translation.cancel_all();
            self.translation.clear_context();
        }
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
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(overlay::handle_global_shortcut_event)
                .build(),
        )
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
            let translation_sink = Arc::new(TauriTranslationEventSink {
                app: app.handle().clone(),
            });
            let translation = Arc::new(TranslationService::new(
                config.clone(),
                glossary.clone(),
                translation_sink,
            )?);
            let dictionary_sink = Arc::new(TauriDictionaryEventSink {
                app: app.handle().clone(),
            });
            let dictionary = Arc::new(DictionaryService::open(
                &paths.dict_db_file,
                config.clone(),
                glossary.clone(),
                translation.llm_client(),
                dictionary_sink,
            )?);
            let asr_sink = Arc::new(TauriAsrEventSink::new(
                app.handle().clone(),
                translation.clone(),
            ));
            let asr = Arc::new(AsrManager::new(
                paths.models_dir.clone(),
                config.clone(),
                asr_sink,
            )?);
            let overlay = Arc::new(OverlayManager::new(db.clone(), config.clone()));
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
                translation,
                dictionary,
                overlay: overlay.clone(),
                _log_guard: Mutex::new(Some(log_guard)),
            });

            overlay.init_window_and_loop(app.handle().clone());

            Ok(())
        })
        .on_window_event(|window, event| match window.label() {
            "main" => {
                if let WindowEvent::CloseRequested { .. } = event {
                    if let Some(state) = window.try_state::<AppState>() {
                        state.overlay.shutdown();
                        state.translation.cancel_all();
                        state.dictionary.cancel_all_ai_explains();
                        let asr = state.asr.clone();
                        let _ = tauri::async_runtime::block_on(asr.stop());
                        let _ = state.audio.stop_capture();
                    }
                    window.app_handle().exit(0);
                }
            }
            "overlay" => match event {
                WindowEvent::Moved(_)
                | WindowEvent::Resized(_)
                | WindowEvent::ScaleFactorChanged { .. } => {
                    if let Some(state) = window.try_state::<AppState>() {
                        if let Some(ov) = window.app_handle().get_webview_window("overlay") {
                            state.overlay.on_window_moved_or_resized(&ov);
                        }
                    }
                }
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    if let Some(state) = window.try_state::<AppState>() {
                        let _ = state.overlay.set_visibility(window.app_handle(), false);
                    }
                }
                _ => {}
            },
            _ => {}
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
            commands::overlay_set_interactive_rects,
            commands::overlay_set_locked,
            commands::overlay_get_state,
            commands::overlay_save_bounds,
            commands::overlay_set_geometry,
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
            commands::translate_test_profile,
            commands::translate_list_presets,
            commands::translate_sentence_manual,
            commands::dict_lookup,
            commands::dict_list,
            commands::dict_import_yomitan,
            commands::dict_set_enabled,
            commands::dict_reorder,
            commands::dict_delete,
            commands::dict_ai_explain_stream,
            commands::dict_ai_explain_cancel,
        ])
        .run(tauri::generate_context!())
        .expect("error while running KotobaLive");
}
