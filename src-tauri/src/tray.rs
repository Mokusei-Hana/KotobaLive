use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tauri::menu::{CheckMenuItemBuilder, Menu, MenuBuilder, MenuItemBuilder, SubmenuBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};
use tracing::{info, warn};

use crate::config::AppConfig;
use crate::AppState;

pub const TRAY_ID: &str = "kotobalive-tray";

const MENU_TOGGLE_MAIN: &str = "tray_toggle_main";
const MENU_TOGGLE_CAPTURE: &str = "tray_toggle_capture";
const MENU_TOGGLE_OVERLAY: &str = "tray_toggle_overlay";
const MENU_TOGGLE_LOCK: &str = "tray_toggle_lock";
const MENU_QUIT: &str = "tray_quit";
const MENU_PRESET_PREFIX: &str = "tray_preset:";

static SHUTDOWN_IN_PROGRESS: AtomicBool = AtomicBool::new(false);

pub fn init_tray(app: &AppHandle) -> tauri::Result<()> {
    let menu = build_tray_menu(app)?;
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip(resolve_tray_tooltip(app))
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| {
            handle_tray_menu_event(app, event.id().as_ref());
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click {
                button: MouseButton::Left,
                button_state: MouseButtonState::Up,
                ..
            } = event
            {
                show_and_focus_main_window(tray.app_handle());
            }
        });

    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }

    builder.build(app)?;
    info!("System tray icon initialized");
    Ok(())
}

pub fn refresh_tray_menu(app: &AppHandle) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    if let Ok(menu) = build_tray_menu(app) {
        if let Err(err) = tray.set_menu(Some(menu)) {
            warn!(error = %err, "Failed to update system tray menu");
        }
    }
    let _ = tray.set_tooltip(Some(resolve_tray_tooltip(app)));
}

pub fn show_and_focus_main_window(app: &AppHandle) {
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.unminimize();
        let _ = main.show();
        let _ = main.set_focus();
        refresh_tray_menu(app);
    }
}

pub fn hide_main_window_to_tray(app: &AppHandle) {
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.hide();
        refresh_tray_menu(app);
    }
}

/// Gracefully shuts down all active pipelines (overlay 30Hz loop, translation SSE,
/// AI explain, ASR, WASAPI capture, SQLite/audio cache writer) on a background task
/// and exits the process without stalling the Windows UI message loop.
pub fn graceful_shutdown_and_exit(app: AppHandle) {
    if SHUTDOWN_IN_PROGRESS.swap(true, Ordering::AcqRel) {
        return;
    }
    info!("Initiating graceful shutdown");
    if let Some(tray) = app.tray_by_id(TRAY_ID) {
        let _ = tray.set_visible(false);
    }
    if let Some(main) = app.get_webview_window("main") {
        let _ = main.hide();
    }
    if let Some(overlay) = app.get_webview_window("overlay") {
        let _ = overlay.hide();
    }

    tauri::async_runtime::spawn(async move {
        if let Some(state) = app.try_state::<AppState>() {
            state.overlay.shutdown();
            state.translation.cancel_all();
            state.dictionary.cancel_all_ai_explains();
            let _ = tokio::time::timeout(Duration::from_secs(4), state.asr.stop()).await;
            let audio = state.audio.clone();
            let _ = tokio::task::spawn_blocking(move || {
                let _ = audio.stop_capture();
            })
            .await;
            let storage = state.storage.clone();
            let _ = tokio::task::spawn_blocking(move || {
                storage.shutdown();
            })
            .await;
        }
        app.exit(0);
    });
}

fn resolve_tray_tooltip(app: &AppHandle) -> String {
    let running = app
        .try_state::<AppState>()
        .is_some_and(|s| s.audio.status().running);
    if running {
        "KotobaLive · 实时字幕运行中".to_string()
    } else {
        "KotobaLive · AI 实时字幕".to_string()
    }
}

fn build_tray_menu(app: &AppHandle) -> tauri::Result<Menu<tauri::Wry>> {
    let main_visible = app
        .get_webview_window("main")
        .and_then(|w| w.is_visible().ok())
        .unwrap_or(true);

    let (capture_running, overlay_visible, overlay_locked, cfg) =
        if let Some(state) = app.try_state::<AppState>() {
            let ov = state.overlay.get_state();
            let cfg = state.config.get().unwrap_or_default();
            (state.audio.status().running, ov.visible, ov.locked, cfg)
        } else {
            (false, false, false, AppConfig::default())
        };

    let toggle_main_item = MenuItemBuilder::with_id(
        MENU_TOGGLE_MAIN,
        if main_visible {
            "隐藏主控台"
        } else {
            "显示主控台"
        },
    )
    .build(app)?;

    let toggle_capture_item = MenuItemBuilder::with_id(
        MENU_TOGGLE_CAPTURE,
        if capture_running {
            "停止实时字幕"
        } else {
            "开始实时字幕"
        },
    )
    .build(app)?;

    let mut presets_submenu = SubmenuBuilder::new(app, "快速切换场景预设");
    for preset in &cfg.scene_presets {
        let item = CheckMenuItemBuilder::with_id(
            format!("{MENU_PRESET_PREFIX}{}", preset.id),
            &preset.name,
        )
        .checked(preset.id == cfg.active_scene_preset_id)
        .build(app)?;
        presets_submenu = presets_submenu.item(&item);
    }
    let presets_menu = presets_submenu.build()?;

    let toggle_overlay_item =
        CheckMenuItemBuilder::with_id(MENU_TOGGLE_OVERLAY, "显示悬浮字幕窗")
            .checked(overlay_visible)
            .build(app)?;

    let toggle_lock_item =
        CheckMenuItemBuilder::with_id(MENU_TOGGLE_LOCK, "锁定悬浮窗穿透")
            .checked(overlay_locked)
            .build(app)?;

    let quit_item = MenuItemBuilder::with_id(MENU_QUIT, "退出 KotobaLive").build(app)?;

    MenuBuilder::new(app)
        .item(&toggle_main_item)
        .separator()
        .item(&toggle_capture_item)
        .item(&presets_menu)
        .separator()
        .item(&toggle_overlay_item)
        .item(&toggle_lock_item)
        .separator()
        .item(&quit_item)
        .build()
}

fn handle_tray_menu_event(app: &AppHandle, id: &str) {
    match id {
        MENU_TOGGLE_MAIN => {
            let visible = app
                .get_webview_window("main")
                .and_then(|w| w.is_visible().ok())
                .unwrap_or(false);
            if visible {
                hide_main_window_to_tray(app);
            } else {
                show_and_focus_main_window(app);
            }
        }
        MENU_TOGGLE_CAPTURE => {
            let is_running = app
                .try_state::<AppState>()
                .is_some_and(|s| s.audio.status().running);
            if is_running {
                // Stop directly in Rust so stopping works immediately even if the hidden WebView is throttled.
                let app_handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(state) = app_handle.try_state::<AppState>() {
                        state.translation.cancel_all();
                        state.translation.clear_context();
                        let _ = state.asr.stop().await;
                        let audio = state.audio.clone();
                        let _ = tokio::task::spawn_blocking(move || {
                            let _ = audio.stop_capture();
                        })
                        .await;
                    }
                    refresh_tray_menu(&app_handle);
                });
            } else {
                // Delegate start to workbench runtime which holds the selected audio target & fallback flow.
                let _ = app.emit("shortcut:toggle-capture", ());
            }
        }
        MENU_TOGGLE_OVERLAY => {
            if let Some(state) = app.try_state::<AppState>() {
                if let Err(err) = state.overlay.toggle_visibility(app) {
                    warn!(error = %err, "Tray toggle_overlay failed");
                }
            }
            refresh_tray_menu(app);
        }
        MENU_TOGGLE_LOCK => {
            let app_handle = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Some(state) = app_handle.try_state::<AppState>() {
                    let overlay = state.overlay.clone();
                    let app_inner = app_handle.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        if let Err(err) = overlay.toggle_locked(&app_inner) {
                            warn!(error = %err, "Tray toggle_lock failed");
                        }
                    })
                    .await;
                }
                refresh_tray_menu(&app_handle);
            });
        }
        MENU_QUIT => {
            graceful_shutdown_and_exit(app.clone());
        }
        other => {
            if let Some(preset_id) = other.strip_prefix(MENU_PRESET_PREFIX) {
                apply_scene_preset_from_tray(app.clone(), preset_id.to_string());
            }
        }
    }
}

fn apply_scene_preset_from_tray(app: AppHandle, preset_id: String) {
    tauri::async_runtime::spawn(async move {
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        let Ok(mut cfg) = state.config.get() else {
            return;
        };
        let Some(preset) = cfg.scene_presets.iter().find(|p| p.id == preset_id).cloned() else {
            return;
        };

        cfg.active_scene_preset_id = preset.id.clone();
        cfg.translation.enabled = preset.translation_enabled;
        cfg.overlay.display_mode = preset.display_mode;
        cfg.overlay.show_furigana = preset.show_furigana;
        cfg.overlay.opacity = preset.overlay_opacity;
        cfg.overlay.max_lines = preset.overlay_max_lines;
        cfg.overlay.font_size = preset.overlay_font_size;
        cfg.overlay.click_through_locked = preset.lock_click_through_on_start;

        let store = state.config.clone();
        let updated = match tokio::task::spawn_blocking(move || store.update(cfg)).await {
            Ok(Ok(u)) => u,
            Ok(Err(err)) => {
                warn!(error = %err, "Failed to persist scene preset switch from tray");
                return;
            }
            Err(err) => {
                warn!(error = %err, "Scene preset persist task failed");
                return;
            }
        };

        state.overlay.on_config_updated(&app, &updated);
        state.translation.on_config_updated(&updated);

        let glossary = state.glossary.clone();
        let profile_id = preset.glossary_profile_id.clone();
        let _ = tokio::task::spawn_blocking(move || glossary.set_active_profile(profile_id)).await;
        state.asr.refresh_glossary_prompt(&state.glossary).await;

        let _ = app.emit("config:updated", &updated);
        let _ = app.emit("tray:scene-preset-applied", &preset.id);
        refresh_tray_menu(&app);
        info!(preset_id = %preset.id, name = %preset.name, "Applied scene preset from system tray");
    });
}
