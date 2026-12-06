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
pub mod preview;
pub mod storage;
pub mod translate;
pub mod tray;
pub mod vocab;

use std::path::Path;
use std::sync::{Arc, Mutex};

use tauri::{AppHandle, Emitter, Manager, WindowEvent};
use tracing::info;
use tracing_appender::non_blocking::WorkerGuard;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;
use tracing_subscriber::{fmt, EnvFilter};
use uuid::Uuid;

use crate::asr::{
    ActiveBackendInfo, AsrConnectionState, AsrConnectionStatusEvent, AsrEventSink, AsrManager,
    AsrOutput, AsrOutputEvent, AsrStage, ModelDownloadProgressEvent,
};
use crate::audio::{
    create_audio_capture, AudioCapture, AudioEventSink, AudioLevelEvent, AudioRuntimeStatus,
    AudioSourceMode,
};
use crate::config::{AsrProviderKind, ConfigStore};
use crate::db::{now_unix_ms, Database};
use crate::dictionary::{
    AiExplainDeltaEvent, DictImportProgressEvent, DictionaryEventSink, DictionaryService,
};
use crate::glossary::GlossaryStore;
use crate::nlp::{build_subtitle_event, global_analyzer};
use crate::overlay::OverlayManager;
use crate::paths::AppPaths;
use crate::storage::{NewSessionInput, NewUtteranceInput, StorageService};
use crate::translate::{TranslationDeltaEvent, TranslationEventSink, TranslationService};
use crate::vocab::VocabService;

pub struct AppState {
    pub paths: AppPaths,
    pub config: Arc<ConfigStore>,
    pub db: Database,
    pub glossary: GlossaryStore,
    pub storage: Arc<StorageService>,
    pub vocab: Arc<VocabService>,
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
        tray::refresh_tray_menu(&self.app);
    }
}

struct TauriTranslationEventSink {
    app: AppHandle,
    storage: Arc<StorageService>,
}

impl TranslationEventSink for TauriTranslationEventSink {
    fn on_delta(&self, event: TranslationDeltaEvent) {
        let _ = self.app.emit("subtitle:translation", &event);
        if event.is_done && event.error.is_none() && !event.full_text.trim().is_empty() {
            self.storage
                .enqueue_translation_update(event.utterance_id, event.full_text);
        }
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
    active_session_id: Mutex<Option<String>>,
    config: Arc<ConfigStore>,
    audio: Arc<dyn AudioCapture>,
    glossary: GlossaryStore,
    storage: Arc<StorageService>,
    translation: Arc<TranslationService>,
}

impl TauriAsrEventSink {
    fn new(
        app: AppHandle,
        config: Arc<ConfigStore>,
        audio: Arc<dyn AudioCapture>,
        glossary: GlossaryStore,
        storage: Arc<StorageService>,
        translation: Arc<TranslationService>,
    ) -> Self {
        Self {
            app,
            active_session_id: Mutex::new(None),
            config,
            audio,
            glossary,
            storage,
            translation,
        }
    }

    fn ensure_active_session(&self, provider_hint: Option<&str>) -> String {
        let mut guard = match self.active_session_id.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(existing) = guard.as_ref() {
            return existing.clone();
        }

        let session_id = Uuid::new_v4().to_string();
        let started_at = now_unix_ms();
        let audio_status = self.audio.status();
        let source_mode = match audio_status.active_mode.as_ref() {
            Some(AudioSourceMode::ProcessLoopback { .. }) => "process_loopback",
            Some(AudioSourceMode::SystemDevice { .. }) => "system_device",
            Some(AudioSourceMode::Microphone { .. }) => "microphone",
            None => "unknown",
        }
        .to_string();
        let source_label = audio_status
            .target_label
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| match source_mode.as_str() {
                "process_loopback" => "单应用音频".to_string(),
                "system_device" => "系统音频".to_string(),
                "microphone" => "麦克风".to_string(),
                _ => "实时会话".to_string(),
            });
        let asr_provider = provider_hint
            .filter(|s| !s.trim().is_empty())
            .map(str::to_string)
            .unwrap_or_else(|| match self.config.get().map(|c| c.asr.provider) {
                Ok(AsrProviderKind::LocalWhisper) => "local_whisper".to_string(),
                Ok(AsrProviderKind::Deepgram) => "deepgram".to_string(),
                Ok(AsrProviderKind::OpenaiCompat) => "openai_compat".to_string(),
                Err(_) => "unknown".to_string(),
            });
        let glossary_profile_id = self
            .glossary
            .list_profiles()
            .ok()
            .and_then(|profiles| profiles.into_iter().find(|p| p.is_active).map(|p| p.id));

        self.storage.enqueue_begin_session(NewSessionInput {
            id: session_id.clone(),
            title: source_label.clone(),
            source_label,
            source_mode,
            asr_provider,
            glossary_profile_id,
            started_at,
        });

        *guard = Some(session_id.clone());
        session_id
    }

    fn finish_active_session(&self) {
        let ended = {
            let mut guard = match self.active_session_id.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            guard.take()
        };
        if let Some(session_id) = ended {
            self.storage.enqueue_end_session(session_id, now_unix_ms());
        }
    }

    fn handle_output(&self, event: AsrOutputEvent, audio_pcm_16k: Option<Vec<f32>>) {
        let _ = self.app.emit("asr:output", &event);
        if !event.text_ja.trim().is_empty() {
            let session_id = self.ensure_active_session(None);
            let subtitle = build_subtitle_event(session_id.clone(), &event);
            let _ = self.app.emit("subtitle:update", &subtitle);
            if event.stage == AsrStage::Final {
                self.storage.enqueue_final_utterance(
                    NewUtteranceInput {
                        id: event.utterance_id.clone(),
                        session_id,
                        timestamp_ms: event.timestamp_ms,
                        duration_ms: event.duration_ms,
                        text_ja: event.text_ja.clone(),
                        tokens: subtitle.tokens,
                        translation: None,
                        created_at: now_unix_ms(),
                    },
                    audio_pcm_16k,
                );
                self.translation
                    .enqueue_final_utterance(event.utterance_id, event.text_ja);
            }
        }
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
        self.handle_output(output, None);
    }

    fn on_output_with_audio(&self, output: AsrOutput) {
        let event = AsrOutputEvent::from(&output);
        self.handle_output(event, output.audio_pcm_16k);
    }

    fn on_connection_status(&self, status: AsrConnectionStatusEvent) {
        if status.state == AsrConnectionState::Connected {
            let _ = self.ensure_active_session(Some(&status.provider));
        } else if status.state == AsrConnectionState::Stopped {
            self.finish_active_session();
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
    let mut context = tauri::generate_context!();
    let portable_data_dir = paths::detect_portable_data_dir();
    if let Some(ref data_dir) = portable_data_dir {
        let webview2_dir = data_dir.join("webview2");
        if let Err(err) = std::fs::create_dir_all(&webview2_dir) {
            eprintln!(
                "Warning: failed to create portable WebView2 directory {}: {err}",
                webview2_dir.display()
            );
        }
        for window in &mut context.config_mut().app.windows {
            window.data_directory = Some(webview2_dir.clone());
        }
    }

    tauri::Builder::default()
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(overlay::handle_global_shortcut_event)
                .build(),
        )
        .setup(move |app| {
            let paths = if let Some(data_dir) = portable_data_dir {
                AppPaths::from_data_dir_with_mode(data_dir, true)?
            } else {
                let data_dir = app.path().app_data_dir()?;
                AppPaths::from_data_dir_with_mode(data_dir, false)?
            };
            let log_guard = init_logging(&paths.logs_dir);

            let config = Arc::new(ConfigStore::load_or_init(paths.config_file.clone())?);
            let db = Database::open(&paths.db_file)?;
            let glossary = GlossaryStore::new(db.clone());
            let storage = Arc::new(StorageService::new(
                db.clone(),
                paths.clone(),
                config.clone(),
            )?);
            let vocab = Arc::new(VocabService::new(
                db.clone(),
                paths.clone(),
                storage.clone(),
            ));
            let audio_sink = Arc::new(TauriAudioEventSink {
                app: app.handle().clone(),
            });
            let audio = create_audio_capture(audio_sink);
            let translation_sink = Arc::new(TauriTranslationEventSink {
                app: app.handle().clone(),
                storage: storage.clone(),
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
                config.clone(),
                audio.clone(),
                glossary.clone(),
                storage.clone(),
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
                is_portable = paths.is_portable,
                "KotobaLive backend initialized"
            );

            app.manage(AppState {
                paths,
                config,
                db,
                glossary,
                storage,
                vocab,
                audio,
                asr,
                translation,
                dictionary,
                overlay: overlay.clone(),
                _log_guard: Mutex::new(Some(log_guard)),
            });

            overlay.init_window_and_loop(app.handle().clone());
            if let Err(err) = tray::init_tray(app.handle()) {
                tracing::warn!(error = %err, "Failed to initialize system tray icon");
            }

            Ok(())
        })
        .on_window_event(|window, event| match window.label() {
            "main" => {
                if let WindowEvent::CloseRequested { api, .. } = event {
                    api.prevent_close();
                    let minimize_to_tray = window
                        .try_state::<AppState>()
                        .and_then(|s| s.config.get().ok())
                        .map(|c| c.minimize_to_tray)
                        .unwrap_or(true);
                    if minimize_to_tray {
                        info!("Main window hidden to system tray");
                        tray::hide_main_window_to_tray(window.app_handle());
                    } else {
                        tray::graceful_shutdown_and_exit(window.app_handle().clone());
                    }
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
            commands::preview_capture_window,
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
            commands::translate_test_endpoint,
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
            commands::history_list_sessions,
            commands::history_get_session_utterances,
            commands::history_search,
            commands::history_rename_session,
            commands::history_delete_session,
            commands::history_play_audio_clip,
            commands::history_stop_audio_clip,
            commands::history_read_audio_clip,
            commands::history_export_session,
            commands::audio_cache_get_stats,
            commands::audio_cache_clear_all,
            commands::vocab_add,
            commands::vocab_list,
            commands::vocab_update,
            commands::vocab_delete,
            commands::vocab_exists,
            commands::vocab_get_review_queue,
            commands::vocab_submit_review,
            commands::vocab_get_stats,
            commands::vocab_play_audio,
            commands::vocab_stop_audio,
            commands::vocab_read_audio,
            commands::anki_test_connection,
            commands::anki_get_model_fields,
            commands::anki_push_vocab,
            commands::vocab_export_tsv,
            commands::system_open_data_dir,
            commands::dialog_pick_open_file,
            commands::dialog_pick_save_file,
        ])
        .run(context)
        .expect("error while running KotobaLive");
}
