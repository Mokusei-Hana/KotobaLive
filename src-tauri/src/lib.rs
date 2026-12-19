pub mod asr;
pub mod audio;
pub mod commands;
pub mod config;
pub mod db;
mod diagnostics;
pub mod dictionary;
pub mod error;
pub mod glossary;
mod media;
pub mod nlp;
pub mod overlay;
pub mod paths;
pub mod preview;
mod releases;
mod speed_test;
pub mod storage;
pub mod translate;
pub mod tray;
mod update;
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
    ActiveBackendInfo, AsrConnectionStatusEvent, AsrEventSink, AsrManager, AsrOutput,
    AsrOutputEvent, AsrStage, ModelDownloadProgressEvent,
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
use crate::nlp::{build_subtitle_event, global_analyzer, LiveSubtitleStore};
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
    pub live_subtitles: Arc<LiveSubtitleStore>,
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
    live_subtitles: Arc<LiveSubtitleStore>,
}

impl TranslationEventSink for TauriTranslationEventSink {
    fn on_delta(&self, event: TranslationDeltaEvent) {
        if let Some(versioned) = self.live_subtitles.apply_translation(&event) {
            let _ = self.app.emit("subtitle:translation", &versioned);
        }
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
    storage: Arc<StorageService>,
    translation: Arc<TranslationService>,
    live_subtitles: Arc<LiveSubtitleStore>,
}

impl TauriAsrEventSink {
    fn new(
        app: AppHandle,
        config: Arc<ConfigStore>,
        audio: Arc<dyn AudioCapture>,
        storage: Arc<StorageService>,
        translation: Arc<TranslationService>,
        live_subtitles: Arc<LiveSubtitleStore>,
    ) -> Self {
        Self {
            app,
            active_session_id: Mutex::new(None),
            config,
            audio,
            storage,
            translation,
            live_subtitles,
        }
    }

    fn start_session(&self, provider_hint: Option<&str>, started_at_ms: i64) -> String {
        let mut guard = match self.active_session_id.lock() {
            Ok(g) => g,
            Err(poisoned) => poisoned.into_inner(),
        };
        if let Some(prev_id) = guard.take() {
            self.storage.clear_live_session(&prev_id);
            self.storage.enqueue_end_session(prev_id, now_unix_ms());
        }

        let session_id = Uuid::new_v4().to_string();
        let started_at = if started_at_ms > 0 {
            started_at_ms
        } else {
            now_unix_ms()
        };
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
        self.storage.set_live_session(Some(session_id.clone()));
        self.storage
            .enqueue_begin_session_auto_glossary(NewSessionInput {
                id: session_id.clone(),
                title: source_label.clone(),
                source_label,
                source_mode,
                asr_provider,
                glossary_profile_id: None,
                started_at,
            });

        *guard = Some(session_id.clone());
        drop(guard);
        let cleared = self.live_subtitles.begin_session(session_id.clone());
        let _ = self.app.emit("subtitle:cleared", &cleared);
        session_id
    }

    fn ensure_active_session(&self, provider_hint: Option<&str>) -> String {
        {
            let guard = match self.active_session_id.lock() {
                Ok(g) => g,
                Err(poisoned) => poisoned.into_inner(),
            };
            if let Some(existing) = guard.as_ref() {
                return existing.clone();
            }
        }
        self.start_session(provider_hint, now_unix_ms())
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
            self.storage.clear_live_session(&session_id);
            self.storage.enqueue_end_session(session_id, now_unix_ms());
        }
    }

    fn handle_output(&self, event: AsrOutputEvent, audio_pcm_16k: Option<Vec<f32>>) {
        let _ = self.app.emit("asr:output", &event);
        if !event.text_ja.trim().is_empty() {
            let session_id = self.ensure_active_session(None);
            let subtitle = build_subtitle_event(session_id.clone(), &event);
            let tokens_for_storage = subtitle.tokens.clone();
            if let Some(committed) = self.live_subtitles.upsert_subtitle(subtitle) {
                let _ = self.app.emit("subtitle:update", &committed);
            }
            if event.stage == AsrStage::Final {
                self.storage.enqueue_final_utterance(
                    NewUtteranceInput {
                        id: event.utterance_id.clone(),
                        session_id,
                        timestamp_ms: event.timestamp_ms,
                        duration_ms: event.duration_ms,
                        text_ja: event.text_ja.clone(),
                        tokens: tokens_for_storage,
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
        let _ = self.app.emit("asr:connection-status", &status);
    }

    fn on_session_started(&self, provider: &str, started_at_ms: i64) {
        let _ = self.start_session(Some(provider), started_at_ms);
    }

    fn on_session_drained(&self, _provider: &str) {
        self.finish_active_session();
    }
}

fn init_logging(logs_dir: &Path) -> Option<WorkerGuard> {
    let filter = EnvFilter::try_from_default_env()
        .unwrap_or_else(|_| EnvFilter::new("kotobalive_lib=info,info"));

    match tracing_appender::rolling::RollingFileAppender::builder()
        .rotation(tracing_appender::rolling::Rotation::DAILY)
        .filename_prefix("kotobalive.log")
        .build(logs_dir)
    {
        Ok(file_appender) => {
            let (non_blocking, guard) = tracing_appender::non_blocking(file_appender);
            let _ = tracing_subscriber::registry()
                .with(filter)
                .with(fmt::layer().compact())
                .with(fmt::layer().with_ansi(false).with_writer(non_blocking))
                .try_init();
            Some(guard)
        }
        Err(err) => {
            eprintln!(
                "Warning: failed to initialize file logging in {}: {err}; falling back to console logging",
                logs_dir.display()
            );
            let _ = tracing_subscriber::registry()
                .with(filter)
                .with(fmt::layer().compact())
                .try_init();
            None
        }
    }
}

#[cfg(target_os = "windows")]
fn apply_windows_window_icons(window: &tauri::WebviewWindow) {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{HINSTANCE, HWND, LPARAM, WPARAM};
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::UI::WindowsAndMessaging::{
        LoadImageW, SendMessageW, ICON_BIG, ICON_SMALL, IMAGE_ICON, LR_DEFAULTCOLOR, LR_SHARED,
        WM_SETICON,
    };

    // Matches `tauri_utils::platform::WINDOWS_APP_ICON_RESOURCE_ID` embedded by `tauri-build`.
    const APP_ICON_RESOURCE_ID: usize = 32512;

    let Ok(raw_hwnd) = window.hwnd() else {
        return;
    };
    let hwnd = HWND(raw_hwnd.0);
    let scale = window.scale_factor().unwrap_or(1.0);
    let small_px = match (16.0 * scale).round() as i32 {
        ..=20 => 16,
        21..=28 => 24,
        29..=40 => 32,
        41..=56 => 48,
        _ => 64,
    };

    // SAFETY: Loads OS-owned shared HICON handles (`LR_SHARED`) from the executable's embedded
    // multi-layer `icon.ico` resource and binds `ICON_BIG` (256x256 for crisp taskbar / Alt+Tab
    // rendering across all DPI scales) plus DPI-matched `ICON_SMALL` (for the title bar).
    unsafe {
        let Ok(hmodule) = GetModuleHandleW(None) else {
            return;
        };
        let hinstance = HINSTANCE(hmodule.0);
        let res_id = PCWSTR(APP_ICON_RESOURCE_ID as *const u16);

        if let Ok(big_icon) = LoadImageW(
            Some(hinstance),
            res_id,
            IMAGE_ICON,
            256,
            256,
            LR_DEFAULTCOLOR | LR_SHARED,
        ) {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_BIG as usize)),
                Some(LPARAM(big_icon.0 as isize)),
            );
        }

        if let Ok(small_icon) = LoadImageW(
            Some(hinstance),
            res_id,
            IMAGE_ICON,
            small_px,
            small_px,
            LR_DEFAULTCOLOR | LR_SHARED,
        ) {
            let _ = SendMessageW(
                hwnd,
                WM_SETICON,
                Some(WPARAM(ICON_SMALL as usize)),
                Some(LPARAM(small_icon.0 as isize)),
            );
        }
    }
}

#[cfg(target_os = "windows")]
fn show_windows_warning_dialog(title: &str, message: &str) {
    use std::iter::once;
    use windows::core::PCWSTR;
    use windows::Win32::UI::WindowsAndMessaging::{MessageBoxW, MB_ICONWARNING, MB_OK};

    let title_wide: Vec<u16> = title.encode_utf16().chain(once(0)).collect();
    let message_wide: Vec<u16> = message.encode_utf16().chain(once(0)).collect();
    // SAFETY: Both UTF-16 buffers are NUL-terminated and remain valid for the duration of the call.
    unsafe {
        let _ = MessageBoxW(
            None,
            PCWSTR(message_wide.as_ptr()),
            PCWSTR(title_wide.as_ptr()),
            MB_OK | MB_ICONWARNING,
        );
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    match update::bootstrap() {
        Ok(false) => (),
        Ok(true) => return,
        Err(err) => {
            eprintln!("Update failed: {err}");
            return;
        }
    }
    let mut context = tauri::generate_context!();
    let portable_paths = match paths::probe_portable_startup() {
        paths::PortableStartupProbe::Installed => None,
        paths::PortableStartupProbe::PortableReady(p) => {
            if let Some(ref webview2_dir) = p.webview2_dir {
                // Explicitly set process-level WEBVIEW2_USER_DATA_FOLDER before Tauri/WebView2
                // initializes so an inherited environment variable cannot override portable isolation.
                std::env::set_var("WEBVIEW2_USER_DATA_FOLDER", webview2_dir);
                for window in &mut context.config_mut().app.windows {
                    window.data_directory = Some(webview2_dir.clone());
                }
            }
            Some(*p)
        }
        paths::PortableStartupProbe::PortableUnavailable { target_dir, reason } => {
            let msg = format!(
                "检测到便携模式标记，但便携目录不可访问或不可写：\n{}\n\n原因：{}\n\nKotobaLive 将回退到当前用户的默认数据目录运行（本次不启用便携隔离）。\n如需便携模式，请将程序移至具有写入权限的目录后重新启动。",
                target_dir.display(),
                reason
            );
            eprintln!("Warning: {msg}");
            #[cfg(target_os = "windows")]
            show_windows_warning_dialog("KotobaLive - 便携目录不可写", &msg);
            None
        }
    };

    let app = match tauri::Builder::default()
        .manage(releases::ComponentDownload::default())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(overlay::handle_global_shortcut_event)
                .build(),
        )
        .setup(move |app| {
            let paths = if let Some(portable) = portable_paths {
                portable
            } else {
                let data_dir = app.path().app_data_dir()?;
                AppPaths::from_data_dir_with_mode(data_dir, false)?
            };
            releases::init(&paths.data_dir);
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
            let live_subtitles = Arc::new(LiveSubtitleStore::new());
            let translation_sink = Arc::new(TauriTranslationEventSink {
                app: app.handle().clone(),
                storage: storage.clone(),
                live_subtitles: live_subtitles.clone(),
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
                storage.clone(),
                translation.clone(),
                live_subtitles.clone(),
            ));
            let asr = Arc::new(AsrManager::new(
                paths.models_dir.clone(),
                config.clone(),
                asr_sink,
            )?);
            let overlay = Arc::new(OverlayManager::new(db.clone(), config.clone()));
            let _ = global_analyzer()?;

            {
                let app_handle = app.handle().clone();
                let overlay_for_commit = overlay.clone();
                let translation_for_commit = translation.clone();
                let storage_for_commit = storage.clone();
                config.set_on_commit(Arc::new(move |updated| {
                    overlay_for_commit.on_config_updated(&app_handle, updated);
                    translation_for_commit.on_config_updated(updated);
                    storage_for_commit.enqueue_enforce_quota();
                    let _ = app_handle.emit("config:updated", updated);
                    tray::refresh_tray_menu(&app_handle);
                }));
            }

            info!(
                data_dir = %paths.data_dir.display(),
                is_portable = paths.is_portable,
                "KotobaLive backend initialized"
            );

            app.manage(media::Service::new(&db)?);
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
                live_subtitles,
                _log_guard: Mutex::new(log_guard),
            });

            #[cfg(target_os = "windows")]
            if let Some(main) = app.get_webview_window("main") {
                apply_windows_window_icons(&main);
            }

            update::init(app.handle())?;
            media::component::init(app.handle());
            overlay.init_window_and_loop(app.handle().clone());
            if let Err(err) = tray::init_tray(app.handle()) {
                tracing::warn!(error = %err, "Failed to initialize system tray icon");
            }

            Ok(())
        })
        .on_window_event(|window, event| match window.label() {
            "main" => match event {
                WindowEvent::CloseRequested { api, .. } => {
                    api.prevent_close();
                    let minimize_to_tray = window
                        .try_state::<AppState>()
                        .and_then(|s| s.config.get().ok())
                        .map(|c| c.minimize_to_tray)
                        .unwrap_or(true);
                    if minimize_to_tray && window.app_handle().tray_by_id(tray::TRAY_ID).is_some() {
                        info!("Main window hidden to system tray");
                        tray::hide_main_window_to_tray(window.app_handle());
                    } else {
                        tray::graceful_shutdown_and_exit(window.app_handle().clone());
                    }
                }
                #[cfg(target_os = "windows")]
                WindowEvent::ScaleFactorChanged { .. } => {
                    if let Some(main) = window.app_handle().get_webview_window("main") {
                        apply_windows_window_icons(&main);
                    }
                    tray::refresh_tray_icon(window.app_handle());
                }
                _ => {}
            },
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
                        let overlay = state.overlay.clone();
                        let app_handle = window.app_handle().clone();
                        tauri::async_runtime::spawn_blocking(move || {
                            let _ = overlay.set_visibility(&app_handle, false);
                        });
                    }
                }
                _ => {}
            },
            _ => {}
        })
        .invoke_handler(tauri::generate_handler![
            media::component::media_component_status,
            media::component::media_component_action,
            media::media_import,
            media::media_capabilities,
            media::media_audio_clip,
            media::media_info,
            media::media_open,
            media::media_control,
            media::media_viewport,
            media::media_start,
            media::media_jobs,
            media::media_job_control,
            media::media_subtitles,
            media::media_subtitle_snapshot,
            media::media_export,
            commands::app_ping,
            commands::config_get,
            commands::config_update,
            commands::config_patch,
            commands::config_set_theme,
            commands::translation_upsert_provider,
            commands::translation_delete_provider,
            commands::onboarding_complete,
            commands::shortcuts_update,
            commands::scene_preset_upsert,
            commands::scene_preset_delete,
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
            commands::overlay_patch_settings,
            commands::overlay_toggle_visibility,
            commands::overlay_set_interactive_rects,
            commands::overlay_set_locked,
            commands::overlay_get_state,
            commands::overlay_save_bounds,
            commands::overlay_set_geometry,
            commands::overlay_set_lookup_expanded,
            commands::overlay_list_anchor_windows,
            commands::overlay_get_anchor_state,
            commands::overlay_set_anchor,
            commands::overlay_update_anchor_options,
            commands::audio_get_capabilities,
            commands::audio_list_devices,
            commands::audio_list_input_devices,
            commands::audio_list_processes,
            commands::audio_start_capture,
            commands::audio_stop_capture,
            commands::audio_get_status,
            commands::preview_capture_window,
            commands::asr_list_local_models,
            update::update_status,
            update::update_check,
            update::update_configure,
            update::update_download,
            update::update_defer,
            update::update_discard,
            update::update_restart,
            releases::component_status,
            releases::github_test,
            speed_test::github_speed_test,
            speed_test::asr_model_source_speed_test,
            releases::component_action,
            diagnostics::export_logs,
            diagnostics::open_issue,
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
            commands::subtitle_get_live_snapshot,
            commands::subtitle_clear_live,
            commands::subtitle_set_translation_mode,
            commands::main_open_settings_section,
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
            commands::history_get_session,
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
            commands::vocab_list_ids,
            commands::vocab_list_tags,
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
        .build(context)
    {
        Ok(app) => app,
        Err(err) => {
            let msg = format!("KotobaLive 启动初始化失败：\n{err}");
            eprintln!("{msg}");
            #[cfg(target_os = "windows")]
            show_windows_warning_dialog("KotobaLive - 启动失败", &msg);
            return;
        }
    };

    app.run(|app, event| {
        if let tauri::RunEvent::Ready = event {
            update::healthy(app);
        }
        if let tauri::RunEvent::ExitRequested { code, api, .. } = event {
            if !tray::is_shutdown_completed() {
                api.prevent_exit();
                tray::graceful_shutdown_and_exit_with_code(app.clone(), code.unwrap_or(0));
            }
        }
    });
}
