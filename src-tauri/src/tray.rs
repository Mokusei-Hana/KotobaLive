use std::sync::atomic::{AtomicBool, AtomicU64, AtomicU8, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use tauri::image::Image;
use tauri::menu::{CheckMenuItemBuilder, Menu, MenuBuilder, MenuItemBuilder, SubmenuBuilder};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::Mutex as AsyncMutex;
use tracing::{info, warn};

const TRAY_ICON_MASTER_PNG: &[u8] = include_bytes!("../icons/128x128@2x.png");

use crate::config::AppConfig;
use crate::AppState;

pub const TRAY_ID: &str = "kotobalive-tray";

const MENU_TOGGLE_MAIN: &str = "tray_toggle_main";
const MENU_TOGGLE_CAPTURE: &str = "tray_toggle_capture";
const MENU_TOGGLE_OVERLAY: &str = "tray_toggle_overlay";
const MENU_TOGGLE_LOCK: &str = "tray_toggle_lock";
const MENU_QUIT: &str = "tray_quit";
const MENU_PRESET_PREFIX: &str = "tray_preset:";

const SHUTDOWN_IDLE: u8 = 0;
const SHUTDOWN_IN_PROGRESS: u8 = 1;
const SHUTDOWN_COMPLETED: u8 = 2;

static SHUTDOWN_STATE: AtomicU8 = AtomicU8::new(SHUTDOWN_IDLE);
static TRAY_REFRESH_PENDING: AtomicBool = AtomicBool::new(false);
static PRESET_SWITCH_SEQ: AtomicU64 = AtomicU64::new(0);
static PRESET_SWITCH_LOCK: OnceLock<AsyncMutex<()>> = OnceLock::new();

fn preset_switch_lock() -> &'static AsyncMutex<()> {
    PRESET_SWITCH_LOCK.get_or_init(|| AsyncMutex::new(()))
}

pub fn is_shutdown_completed() -> bool {
    SHUTDOWN_STATE.load(Ordering::Acquire) == SHUTDOWN_COMPLETED
}

pub fn init_tray(app: &AppHandle) -> tauri::Result<()> {
    let snapshot = capture_tray_snapshot(app);
    let menu = build_tray_menu_from_snapshot(app, &snapshot)?;
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .menu(&menu)
        .tooltip(tooltip_for_capture_state(snapshot.capture_running))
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

    if let Some(icon) = load_tray_icon(app) {
        builder = builder.icon(icon);
    }

    builder.build(app)?;
    info!("System tray icon initialized");
    Ok(())
}

pub fn refresh_tray_icon(app: &AppHandle) {
    let Some(tray) = app.tray_by_id(TRAY_ID) else {
        return;
    };
    if let Some(icon) = load_tray_icon(app) {
        if let Err(err) = tray.set_icon(Some(icon)) {
            warn!(error = %err, "Failed to refresh system tray icon");
        }
    }
}

fn load_tray_icon(app: &AppHandle) -> Option<Image<'static>> {
    #[cfg(target_os = "windows")]
    {
        if let Some((target_w, target_h)) = resolve_windows_tray_icon_size() {
            match Image::from_bytes(TRAY_ICON_MASTER_PNG) {
                Ok(master) => {
                    let resized = downsample_rgba_lanczos2(
                        master.rgba(),
                        master.width(),
                        master.height(),
                        target_w,
                        target_h,
                    );
                    return Some(Image::new_owned(resized, target_w, target_h));
                }
                Err(err) => {
                    warn!(error = %err, "Failed to decode master tray PNG; falling back to default icon");
                }
            }
        }
    }

    app.default_window_icon()
        .map(|icon| Image::new_owned(icon.rgba().to_vec(), icon.width(), icon.height()))
}

#[cfg(target_os = "windows")]
fn resolve_windows_tray_icon_size() -> Option<(u32, u32)> {
    use windows::core::{w, PCWSTR};
    use windows::Win32::UI::HiDpi::{GetDpiForWindow, GetSystemMetricsForDpi};
    use windows::Win32::UI::WindowsAndMessaging::{
        FindWindowW, GetSystemMetrics, SM_CXSMICON, SM_CYSMICON,
    };

    // SAFETY: Standard Win32 read-only queries against the shell taskbar window and DPI-aware metrics.
    let (cx, cy) = unsafe {
        let dpi_metrics = FindWindowW(w!("Shell_TrayWnd"), PCWSTR::null())
            .ok()
            .filter(|hwnd| !hwnd.0.is_null())
            .map(|hwnd| GetDpiForWindow(hwnd))
            .filter(|&dpi| dpi > 0)
            .map(|dpi| {
                (
                    GetSystemMetricsForDpi(SM_CXSMICON, dpi),
                    GetSystemMetricsForDpi(SM_CYSMICON, dpi),
                )
            })
            .filter(|&(w, h)| w > 0 && h > 0);

        dpi_metrics
            .unwrap_or_else(|| (GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON)))
    };
    if cx <= 0 || cy <= 0 {
        return None;
    }
    Some(((cx as u32).clamp(16, 128), (cy as u32).clamp(16, 128)))
}

#[cfg(any(target_os = "windows", test))]
fn lanczos2_kernel(x: f64) -> f64 {
    const A: f64 = 2.0;
    let ax = x.abs();
    if ax < 1e-9 {
        1.0
    } else if ax < A {
        let px = std::f64::consts::PI * ax;
        (px.sin() / px) * ((px / A).sin() / (px / A))
    } else {
        0.0
    }
}

/// High-quality separable Lanczos-2 downsampler in premultiplied alpha space so
/// small tray icons (16px-48px) stay crisp with minimal ringing around rounded corners.
#[cfg(any(target_os = "windows", test))]
fn downsample_rgba_lanczos2(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    if src_w == 0 || src_h == 0 || dst_w == 0 || dst_h == 0 {
        return Vec::new();
    }
    if src_w == dst_w && src_h == dst_h {
        return src.to_vec();
    }

    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;

    // Convert source to premultiplied [0.0, 1.0] RGBA floats.
    let mut premul = vec![0.0_f64; sw * sh * 4];
    for i in 0..(sw * sh) {
        let a = f64::from(src[i * 4 + 3]) / 255.0;
        premul[i * 4] = (f64::from(src[i * 4]) / 255.0) * a;
        premul[i * 4 + 1] = (f64::from(src[i * 4 + 1]) / 255.0) * a;
        premul[i * 4 + 2] = (f64::from(src[i * 4 + 2]) / 255.0) * a;
        premul[i * 4 + 3] = a;
    }

    // Horizontal pass: sw x sh -> dw x sh
    let scale_x = (sw as f64) / (dw as f64);
    let support_x = 2.0 * scale_x.max(1.0);
    let mut horiz = vec![0.0_f64; dw * sh * 4];

    for dx in 0..dw {
        let center = (dx as f64 + 0.5) * scale_x - 0.5;
        let left = (center - support_x).floor().max(0.0) as usize;
        let right = (center + support_x).ceil().min((sw - 1) as f64) as usize;
        let filter_scale = scale_x.max(1.0);

        let mut weights = Vec::with_capacity(right - left + 1);
        let mut weight_sum = 0.0;
        for sx in left..=right {
            let w = lanczos2_kernel((sx as f64 - center) / filter_scale);
            weights.push(w);
            weight_sum += w;
        }
        if weight_sum.abs() < 1e-12 {
            weight_sum = 1.0;
        }

        for y in 0..sh {
            let mut acc = [0.0_f64; 4];
            for (k, &w) in weights.iter().enumerate() {
                let sx = left + k;
                let idx = (y * sw + sx) * 4;
                acc[0] += premul[idx] * w;
                acc[1] += premul[idx + 1] * w;
                acc[2] += premul[idx + 2] * w;
                acc[3] += premul[idx + 3] * w;
            }
            let out_idx = (y * dw + dx) * 4;
            horiz[out_idx] = acc[0] / weight_sum;
            horiz[out_idx + 1] = acc[1] / weight_sum;
            horiz[out_idx + 2] = acc[2] / weight_sum;
            horiz[out_idx + 3] = acc[3] / weight_sum;
        }
    }

    // Vertical pass: dw x sh -> dw x dh
    let scale_y = (sh as f64) / (dh as f64);
    let support_y = 2.0 * scale_y.max(1.0);
    let mut out = vec![0u8; dw * dh * 4];

    for dy in 0..dh {
        let center = (dy as f64 + 0.5) * scale_y - 0.5;
        let top = (center - support_y).floor().max(0.0) as usize;
        let bottom = (center + support_y).ceil().min((sh - 1) as f64) as usize;
        let filter_scale = scale_y.max(1.0);

        let mut weights = Vec::with_capacity(bottom - top + 1);
        let mut weight_sum = 0.0;
        for sy in top..=bottom {
            let w = lanczos2_kernel((sy as f64 - center) / filter_scale);
            weights.push(w);
            weight_sum += w;
        }
        if weight_sum.abs() < 1e-12 {
            weight_sum = 1.0;
        }

        for dx in 0..dw {
            let mut acc = [0.0_f64; 4];
            for (k, &w) in weights.iter().enumerate() {
                let sy = top + k;
                let idx = (sy * dw + dx) * 4;
                acc[0] += horiz[idx] * w;
                acc[1] += horiz[idx + 1] * w;
                acc[2] += horiz[idx + 2] * w;
                acc[3] += horiz[idx + 3] * w;
            }
            let a = (acc[3] / weight_sum).clamp(0.0, 1.0);
            let (r, g, b) = if a > 1e-6 {
                (
                    ((acc[0] / weight_sum) / a).clamp(0.0, 1.0),
                    ((acc[1] / weight_sum) / a).clamp(0.0, 1.0),
                    ((acc[2] / weight_sum) / a).clamp(0.0, 1.0),
                )
            } else {
                (0.0, 0.0, 0.0)
            };
            let out_idx = (dy * dw + dx) * 4;
            out[out_idx] = (r * 255.0).round() as u8;
            out[out_idx + 1] = (g * 255.0).round() as u8;
            out[out_idx + 2] = (b * 255.0).round() as u8;
            out[out_idx + 3] = (a * 255.0).round() as u8;
        }
    }

    out
}

pub fn refresh_tray_menu(app: &AppHandle) {
    if SHUTDOWN_STATE.load(Ordering::Acquire) != SHUTDOWN_IDLE {
        return;
    }
    if TRAY_REFRESH_PENDING.swap(true, Ordering::AcqRel) {
        return;
    }
    let app_handle = app.clone();
    if let Err(err) = app.run_on_main_thread(move || {
        // Clear pending before reading state so any concurrent state mutation arriving
        // during this main-thread update schedules one follow-up refresh pass.
        TRAY_REFRESH_PENDING.store(false, Ordering::Release);
        if SHUTDOWN_STATE.load(Ordering::Acquire) != SHUTDOWN_IDLE {
            return;
        }
        let Some(tray) = app_handle.tray_by_id(TRAY_ID) else {
            return;
        };
        let snapshot = capture_tray_snapshot(&app_handle);
        match build_tray_menu_from_snapshot(&app_handle, &snapshot) {
            Ok(menu) => {
                if let Err(err) = tray.set_menu(Some(menu)) {
                    warn!(error = %err, "Failed to update system tray menu");
                }
            }
            Err(err) => {
                warn!(error = %err, "Failed to build system tray menu");
            }
        }
        if let Err(err) =
            tray.set_tooltip(Some(tooltip_for_capture_state(snapshot.capture_running)))
        {
            warn!(error = %err, "Failed to update system tray tooltip");
        }
    }) {
        TRAY_REFRESH_PENDING.store(false, Ordering::Release);
        warn!(error = %err, "Failed to dispatch tray menu refresh onto main thread");
    }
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

/// Shared ordered teardown for live audio capture, ASR drain, and in-flight translation flush:
/// `stop_capture` -> `asr.stop` -> `drain_in_flight` -> `cancel_all` -> `clear_context`.
async fn stop_capture_pipeline(state: &AppState) {
    // 1. Stop audio capture first so no new PCM frames enter ASR during drain.
    let audio = state.audio.clone();
    match tokio::time::timeout(
        Duration::from_secs(2),
        tokio::task::spawn_blocking(move || audio.stop_capture()),
    )
    .await
    {
        Ok(Ok(Ok(_))) => {}
        Ok(Ok(Err(err))) => {
            warn!(error = %err, "Failed to stop audio capture");
        }
        Ok(Err(err)) => {
            warn!(error = %err, "Audio stop_capture task panicked");
        }
        Err(_) => {
            warn!("Timed out stopping audio capture");
        }
    }

    // 2. Drain ASR trailing Final utterances and ensure active recording session is closed.
    match tokio::time::timeout(Duration::from_secs(4), state.asr.stop()).await {
        Ok(Ok(())) => {}
        Ok(Err(err)) => {
            warn!(
                error = %err,
                "ASR stop returned error; ending active session record"
            );
            state.storage.end_live_session_if_any();
        }
        Err(_) => {
            warn!("Timed out stopping ASR; ending active session record");
            state.storage.end_live_session_if_any();
        }
    }

    // 3. Give in-flight trailing Final translations a bounded window to commit before cancelling.
    let _ = state
        .translation
        .drain_in_flight(Duration::from_millis(2500))
        .await;
    state.translation.cancel_all();
    state.translation.clear_context();
}

/// Gracefully shuts down all active pipelines (overlay 30Hz loop, translation SSE,
/// AI explain, ASR, WASAPI capture, SQLite/audio cache writer) on a background task
/// and exits the process without stalling the Windows UI message loop.
pub fn graceful_shutdown_and_exit(app: AppHandle) {
    graceful_shutdown_and_exit_with_code(app, 0);
}

pub fn graceful_shutdown_and_exit_with_code(app: AppHandle, exit_code: i32) {
    if SHUTDOWN_STATE
        .compare_exchange(
            SHUTDOWN_IDLE,
            SHUTDOWN_IN_PROGRESS,
            Ordering::AcqRel,
            Ordering::Acquire,
        )
        .is_err()
    {
        return;
    }
    info!(exit_code, "Initiating graceful shutdown");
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
        // libmpv and the native video host must shut down while the UI loop
        // can still dispatch window messages. Never join them on RunEvent::Exit.
        let media_app = app.clone();
        let _ = tokio::task::spawn_blocking(move || {
            if let Some(media) = media_app.try_state::<crate::media::Service>() {
                media.shutdown();
            }
        })
        .await;
        if let Some(state) = app.try_state::<AppState>() {
            state.overlay.shutdown();
            state.dictionary.shutdown();
            stop_capture_pipeline(&state).await;

            // Flush all queued utterances, translations, and session-end updates before exiting.
            let storage = state.storage.clone();
            let _ = tokio::task::spawn_blocking(move || {
                storage.shutdown();
            })
            .await;
        }
        SHUTDOWN_STATE.store(SHUTDOWN_COMPLETED, Ordering::Release);
        app.exit(exit_code);
    });
}

struct TrayStateSnapshot {
    main_visible: bool,
    capture_running: bool,
    overlay_visible: bool,
    overlay_locked: bool,
    cfg: AppConfig,
}

fn capture_tray_snapshot(app: &AppHandle) -> TrayStateSnapshot {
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

    TrayStateSnapshot {
        main_visible,
        capture_running,
        overlay_visible,
        overlay_locked,
        cfg,
    }
}

fn tooltip_for_capture_state(running: bool) -> &'static str {
    if running {
        "KotobaLive · 实时字幕运行中"
    } else {
        "KotobaLive · AI 实时字幕"
    }
}

fn build_tray_menu_from_snapshot(
    app: &AppHandle,
    snapshot: &TrayStateSnapshot,
) -> tauri::Result<Menu<tauri::Wry>> {
    let toggle_main_item = MenuItemBuilder::with_id(
        MENU_TOGGLE_MAIN,
        if snapshot.main_visible {
            "隐藏主控台"
        } else {
            "显示主控台"
        },
    )
    .build(app)?;

    let toggle_capture_item = MenuItemBuilder::with_id(
        MENU_TOGGLE_CAPTURE,
        if snapshot.capture_running {
            "停止实时字幕"
        } else {
            "开始实时字幕"
        },
    )
    .build(app)?;

    let mut presets_submenu = SubmenuBuilder::new(app, "快速切换场景预设");
    for preset in &snapshot.cfg.scene_presets {
        let item = CheckMenuItemBuilder::with_id(
            format!("{MENU_PRESET_PREFIX}{}", preset.id),
            &preset.name,
        )
        .checked(preset.id == snapshot.cfg.active_scene_preset_id)
        .build(app)?;
        presets_submenu = presets_submenu.item(&item);
    }
    let presets_menu = presets_submenu.build()?;

    let toggle_overlay_item =
        CheckMenuItemBuilder::with_id(MENU_TOGGLE_OVERLAY, "显示悬浮字幕窗")
            .checked(snapshot.overlay_visible)
            .build(app)?;

    let toggle_lock_item =
        CheckMenuItemBuilder::with_id(MENU_TOGGLE_LOCK, "锁定悬浮窗穿透")
            .checked(snapshot.overlay_locked)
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
                // Stop directly in Rust using the same ordered drain sequence as graceful shutdown
                // so stopping works immediately even if the hidden WebView is throttled.
                let app_handle = app.clone();
                tauri::async_runtime::spawn(async move {
                    if let Some(state) = app_handle.try_state::<AppState>() {
                        stop_capture_pipeline(&state).await;
                    }
                    refresh_tray_menu(&app_handle);
                });
            } else {
                // Emit an idempotent start event so concurrent main-window start can never toggle off.
                let _ = app.emit("tray:start-capture", ());
            }
        }
        MENU_TOGGLE_OVERLAY => {
            if let Some(state) = app.try_state::<AppState>() {
                let overlay = state.overlay.clone();
                let app_handle = app.clone();
                tauri::async_runtime::spawn_blocking(move || {
                    if let Err(err) = overlay.toggle_visibility(&app_handle) {
                        warn!(error = %err, "Tray toggle_overlay failed");
                    }
                });
            }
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
    let seq = PRESET_SWITCH_SEQ.fetch_add(1, Ordering::AcqRel) + 1;
    tauri::async_runtime::spawn(async move {
        let _switch_guard = preset_switch_lock().lock().await;
        if PRESET_SWITCH_SEQ.load(Ordering::Acquire) != seq {
            return;
        }
        let Some(state) = app.try_state::<AppState>() else {
            return;
        };
        let store = state.config.clone();
        let target_preset_id = preset_id.clone();
        let applied_preset = match tokio::task::spawn_blocking(move || {
            let mut matched = None;
            store.update_with_if_changed(|cfg| {
                let Some(preset) = cfg
                    .scene_presets
                    .iter()
                    .find(|p| p.id == target_preset_id)
                    .cloned()
                else {
                    return false;
                };
                cfg.active_scene_preset_id = preset.id.clone();
                cfg.translation.enabled = preset.translation_enabled;
                cfg.overlay.display_mode = preset.display_mode;
                cfg.overlay.show_furigana = preset.show_furigana;
                cfg.overlay.opacity = preset.overlay_opacity;
                cfg.overlay.max_lines = preset.overlay_max_lines;
                cfg.overlay.font_size = preset.overlay_font_size;
                matched = Some(preset);
                true
            })?;
            Ok::<_, crate::error::AppError>(matched)
        })
        .await
        {
            Ok(Ok(Some(preset))) => preset,
            Ok(Ok(None)) => return,
            Ok(Err(err)) => {
                warn!(error = %err, "Failed to persist scene preset switch from tray");
                return;
            }
            Err(err) => {
                warn!(error = %err, "Scene preset persist task failed");
                return;
            }
        };

        if PRESET_SWITCH_SEQ.load(Ordering::Acquire) != seq {
            return;
        }

        let glossary = state.glossary.clone();
        let profile_id = applied_preset.glossary_profile_id.clone();
        match tokio::task::spawn_blocking(move || glossary.set_active_profile(profile_id)).await {
            Ok(Ok(())) => {}
            Ok(Err(err)) => {
                warn!(
                    preset_id = %applied_preset.id,
                    error = %err,
                    "Failed to activate linked glossary profile from tray preset switch"
                );
                return;
            }
            Err(err) => {
                warn!(
                    preset_id = %applied_preset.id,
                    error = %err,
                    "Glossary activation task failed during tray preset switch"
                );
                return;
            }
        }

        if PRESET_SWITCH_SEQ.load(Ordering::Acquire) != seq {
            return;
        }

        state.asr.refresh_glossary_prompt(&state.glossary).await;

        if PRESET_SWITCH_SEQ.load(Ordering::Acquire) != seq {
            return;
        }

        let _ = app.emit("tray:scene-preset-applied", &applied_preset.id);
        info!(preset_id = %applied_preset.id, name = %applied_preset.name, "Applied scene preset from system tray");
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn downsamples_master_tray_png_to_exact_hidpi_tray_dimensions() {
        let master = Image::from_bytes(TRAY_ICON_MASTER_PNG).expect("valid master PNG");
        assert_eq!(master.width(), 256);
        assert_eq!(master.height(), 256);

        for size in [16u32, 20, 24, 28, 32, 48] {
            let resized = downsample_rgba_lanczos2(
                master.rgba(),
                master.width(),
                master.height(),
                size,
                size,
            );
            assert_eq!(resized.len(), (size * size * 4) as usize);
            // Outer corner pixel must stay transparent (rounded icon corners).
            assert!(
                resized[3] <= 4,
                "top-left corner should stay transparent at {size}px, got alpha={}",
                resized[3]
            );
            // Center pixel must be opaque.
            let mid = ((size / 2) * size + (size / 2)) as usize * 4;
            assert_eq!(resized[mid + 3], 255, "center pixel should stay opaque at {size}px");
        }
    }
}
