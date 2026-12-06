pub mod hit_test;
pub mod platform;
pub mod shortcuts;

use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use tauri_plugin_global_shortcut::Shortcut;
use tokio::sync::Notify;
use tokio::time::{interval, MissedTickBehavior};
use tracing::{debug, info, warn};

use crate::config::{AppConfig, ConfigStore};
use crate::db::{now_unix_ms, Database};
use crate::error::{AppError, AppResult};

pub use hit_test::{
    clamp_bounds_to_monitors, default_bounds_for_monitor, point_in_logical_rects,
    HoverStateMachine, LogicalRect, MonitorRect, OverlayBounds, DEFAULT_OVERLAY_HEIGHT,
    DEFAULT_OVERLAY_WIDTH, LEAVE_DEBOUNCE, MAX_OVERLAY_HEIGHT, MAX_OVERLAY_WIDTH,
    MIN_OVERLAY_HEIGHT, MIN_OVERLAY_WIDTH,
};
pub use shortcuts::{handle_global_shortcut_event, ShortcutAction};

const APP_META_OVERLAY_BOUNDS_KEY: &str = "overlay_bounds";
const HIT_TEST_INTERVAL: Duration = Duration::from_millis(33); // ~30Hz
const BOUNDS_PERSIST_DEBOUNCE: Duration = Duration::from_millis(400);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OverlayRuntimeState {
    pub visible: bool,
    pub locked: bool,
    pub hovered: bool,
    pub bounds: OverlayBounds,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverlayHoverEvent {
    pub hovered: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverlayLockEvent {
    pub locked: bool,
}

struct OverlayInner {
    visible: bool,
    locked: bool,
    hovered: bool,
    initialized: bool,
    applying_bounds: bool,
    shutdown: bool,
    persist_seq: u64,
    bounds: OverlayBounds,
    rects: Vec<LogicalRect>,
    shortcuts: shortcuts::RegisteredShortcuts,
}

pub struct OverlayManager {
    db: Database,
    config: Arc<ConfigStore>,
    inner: Arc<Mutex<OverlayInner>>,
    wake: Arc<Notify>,
}

impl OverlayManager {
    pub fn new(db: Database, config: Arc<ConfigStore>) -> Self {
        let initial_locked = config
            .get()
            .map(|c| c.overlay.click_through_locked)
            .unwrap_or(false);

        Self {
            db,
            config,
            inner: Arc::new(Mutex::new(OverlayInner {
                visible: false,
                locked: initial_locked,
                hovered: false,
                initialized: false,
                applying_bounds: false,
                shutdown: false,
                persist_seq: 0,
                bounds: OverlayBounds::default(),
                rects: Vec::new(),
                shortcuts: shortcuts::RegisteredShortcuts::default(),
            })),
            wake: Arc::new(Notify::new()),
        }
    }

    /// Restores persisted overlay bounds (clamped to current monitors), configures initial
    /// click-through state, registers global shortcuts, and starts the idle-safe 30Hz loop.
    pub fn init_window_and_loop(self: &Arc<Self>, app: AppHandle) {
        if let Some(overlay) = app.get_webview_window("overlay") {
            let (monitors, primary_idx) = collect_monitors(&overlay);
            let loaded = load_bounds_from_db(&self.db);
            let resolved = match loaded {
                Some(saved) => clamp_bounds_to_monitors(&saved, &monitors, primary_idx),
                None => monitors
                    .get(primary_idx)
                    .map(default_bounds_for_monitor)
                    .unwrap_or_default(),
            };

            if let Ok(mut guard) = self.inner.lock() {
                guard.applying_bounds = true;
                guard.bounds = resolved.clone();
                guard.visible = overlay.is_visible().unwrap_or(false);
            }

            if let Err(err) = apply_bounds_to_window(&overlay, &resolved) {
                warn!(error = %err, "Failed to apply initial overlay bounds");
            }
            if let Err(err) = overlay.set_ignore_cursor_events(true) {
                warn!(error = %err, "Failed to set initial overlay click-through");
            }

            if let Ok(mut guard) = self.inner.lock() {
                guard.applying_bounds = false;
                guard.initialized = true;
            }

            info!(
                x = resolved.x,
                y = resolved.y,
                width = resolved.width,
                height = resolved.height,
                scale = resolved.scale_factor,
                "Overlay window initialized"
            );
        }

        if let Ok(cfg) = self.config.get() {
            if let Ok(mut guard) = self.inner.lock() {
                guard.shortcuts.sync(&app, &cfg.shortcuts);
            }
        }

        let manager = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            manager.run_hit_test_loop(app).await;
        });
    }

    pub fn resolve_shortcut(&self, shortcut: &Shortcut) -> Option<ShortcutAction> {
        self.inner
            .lock()
            .ok()
            .and_then(|guard| guard.shortcuts.resolve(shortcut))
    }

    pub fn set_interactive_rects(&self, rects: Vec<LogicalRect>) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.rects = rects;
        }
    }

    pub fn get_state(&self) -> OverlayRuntimeState {
        self.inner
            .lock()
            .map(|g| OverlayRuntimeState {
                visible: g.visible,
                locked: g.locked,
                hovered: g.hovered,
                bounds: g.bounds.clone(),
            })
            .unwrap_or_else(|_| OverlayRuntimeState {
                visible: false,
                locked: false,
                hovered: false,
                bounds: OverlayBounds::default(),
            })
    }

    pub fn set_visibility(&self, app: &AppHandle, visible: bool) -> AppResult<bool> {
        let overlay = app
            .get_webview_window("overlay")
            .ok_or_else(|| AppError::NotFound("overlay window".to_string()))?;

        if visible {
            let (monitors, primary_idx) = collect_monitors(&overlay);
            let clamped = {
                let mut guard = self
                    .inner
                    .lock()
                    .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
                let next = clamp_bounds_to_monitors(&guard.bounds, &monitors, primary_idx);
                guard.bounds = next.clone();
                guard.applying_bounds = true;
                next
            };

            let _ = apply_bounds_to_window(&overlay, &clamped);
            let _ = overlay.set_ignore_cursor_events(true);
            overlay.show()?;

            if let Ok(mut guard) = self.inner.lock() {
                guard.applying_bounds = false;
                guard.visible = true;
                guard.hovered = false;
            }
        } else {
            overlay.hide()?;
            let _ = overlay.set_ignore_cursor_events(true);

            let was_hovered = {
                let mut guard = self
                    .inner
                    .lock()
                    .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
                guard.visible = false;
                let prev = guard.hovered;
                guard.hovered = false;
                prev
            };
            if was_hovered {
                let _ = app.emit("overlay:hover-state", OverlayHoverEvent { hovered: false });
            }
        }

        self.wake.notify_one();
        let _ = app.emit("overlay:visibility", visible);
        Ok(visible)
    }

    pub fn toggle_visibility(&self, app: &AppHandle) -> AppResult<bool> {
        let current = self
            .inner
            .lock()
            .map(|g| g.visible)
            .unwrap_or(false);
        self.set_visibility(app, !current)
    }

    pub fn set_locked(
        &self,
        app: &AppHandle,
        locked: bool,
        sync_config: bool,
    ) -> AppResult<bool> {
        let was_hovered = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
            guard.locked = locked;
            let prev = guard.hovered;
            if locked {
                guard.hovered = false;
            }
            prev
        };

        if locked {
            if let Some(overlay) = app.get_webview_window("overlay") {
                let _ = overlay.set_ignore_cursor_events(true);
            }
            if was_hovered {
                let _ = app.emit("overlay:hover-state", OverlayHoverEvent { hovered: false });
            }
        }

        self.wake.notify_one();
        let _ = app.emit("overlay:lock-state", OverlayLockEvent { locked });

        if sync_config {
            if let Ok(mut cfg) = self.config.get() {
                if cfg.overlay.click_through_locked != locked {
                    cfg.overlay.click_through_locked = locked;
                    if let Ok(updated) = self.config.update(cfg) {
                        let _ = app.emit("config:updated", &updated);
                    }
                }
            }
        }

        info!(locked, "Updated overlay click-through lock state");
        Ok(locked)
    }

    pub fn toggle_locked(&self, app: &AppHandle) -> AppResult<bool> {
        let current = self.inner.lock().map(|g| g.locked).unwrap_or(false);
        self.set_locked(app, !current, true)
    }

    /// Applies and updates overlay geometry in memory without immediate disk write
    /// (used for smooth live left/right edge resizing).
    pub fn set_geometry(
        &self,
        app: &AppHandle,
        x: i32,
        y: i32,
        width: f64,
        height: f64,
    ) -> AppResult<OverlayBounds> {
        let overlay = app
            .get_webview_window("overlay")
            .ok_or_else(|| AppError::NotFound("overlay window".to_string()))?;

        let (monitors, primary_idx) = collect_monitors(&overlay);
        let scale = overlay.scale_factor().unwrap_or(1.0);
        let candidate = OverlayBounds {
            x,
            y,
            width,
            height,
            scale_factor: scale,
        };
        let clamped = clamp_bounds_to_monitors(&candidate, &monitors, primary_idx);

        if let Ok(mut guard) = self.inner.lock() {
            guard.applying_bounds = true;
            guard.bounds = clamped.clone();
        }
        let apply_res = apply_bounds_to_window(&overlay, &clamped);
        if let Ok(mut guard) = self.inner.lock() {
            guard.applying_bounds = false;
        }
        apply_res?;

        Ok(clamped)
    }

    /// Clamps, applies if needed, and persists overlay bounds to SQLite `app_meta`.
    pub fn save_bounds(&self, app: &AppHandle, bounds: OverlayBounds) -> AppResult<OverlayBounds> {
        let clamped = if let Some(overlay) = app.get_webview_window("overlay") {
            let (monitors, primary_idx) = collect_monitors(&overlay);
            let next = clamp_bounds_to_monitors(&bounds, &monitors, primary_idx);
            let should_apply = self
                .inner
                .lock()
                .map(|g| g.bounds != next)
                .unwrap_or(true);

            if let Ok(mut guard) = self.inner.lock() {
                guard.applying_bounds = true;
                guard.bounds = next.clone();
                guard.persist_seq = guard.persist_seq.wrapping_add(1);
            }
            if should_apply {
                let _ = apply_bounds_to_window(&overlay, &next);
            }
            if let Ok(mut guard) = self.inner.lock() {
                guard.applying_bounds = false;
            }
            next
        } else {
            let next = clamp_bounds_to_monitors(&bounds, &[], 0);
            if let Ok(mut guard) = self.inner.lock() {
                guard.bounds = next.clone();
                guard.persist_seq = guard.persist_seq.wrapping_add(1);
            }
            next
        };

        save_bounds_to_db(&self.db, &clamped)?;
        Ok(clamped)
    }

    /// Tracks native window moves/resizes (e.g., `startDragging()` or monitor DPI changes)
    /// and schedules a debounced SQLite persist.
    pub fn on_window_moved_or_resized(self: &Arc<Self>, window: &WebviewWindow) {
        let Ok(pos) = window.inner_position() else {
            return;
        };
        let Ok(size) = window.inner_size() else {
            return;
        };
        let scale = window.scale_factor().unwrap_or(1.0).max(0.5);

        let next_bounds = OverlayBounds {
            x: pos.x,
            y: pos.y,
            width: (f64::from(size.width) / scale).clamp(MIN_OVERLAY_WIDTH, MAX_OVERLAY_WIDTH),
            height: (f64::from(size.height) / scale).clamp(MIN_OVERLAY_HEIGHT, MAX_OVERLAY_HEIGHT),
            scale_factor: scale,
        };

        let seq = {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            if !guard.initialized || guard.applying_bounds || !guard.visible {
                return;
            }
            guard.bounds = next_bounds;
            guard.persist_seq = guard.persist_seq.wrapping_add(1);
            guard.persist_seq
        };

        let manager = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(BOUNDS_PERSIST_DEBOUNCE).await;
            let snapshot = {
                let Ok(guard) = manager.inner.lock() else {
                    return;
                };
                if guard.persist_seq != seq || guard.shutdown {
                    return;
                }
                guard.bounds.clone()
            };
            let db = manager.db.clone();
            let _ = tauri::async_runtime::spawn_blocking(move || save_bounds_to_db(&db, &snapshot))
                .await;
        });
    }

    /// Synchronizes overlay lock state and global shortcuts whenever `AppConfig` changes.
    pub fn on_config_updated(&self, app: &AppHandle, config: &AppConfig) {
        let locked_changed = self
            .inner
            .lock()
            .map(|g| g.locked != config.overlay.click_through_locked)
            .unwrap_or(false);
        if locked_changed {
            let _ = self.set_locked(app, config.overlay.click_through_locked, false);
        }

        if let Ok(mut guard) = self.inner.lock() {
            guard.shortcuts.sync(app, &config.shortcuts);
        }
    }

    pub fn shutdown(&self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.shutdown = true;
            guard.visible = false;
        }
        self.wake.notify_waiters();
    }

    async fn run_hit_test_loop(&self, app: AppHandle) {
        let mut sm = HoverStateMachine::new(LEAVE_DEBOUNCE);
        let mut ticker = interval(HIT_TEST_INTERVAL);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

        loop {
            let (should_poll, shutdown) = self
                .inner
                .lock()
                .map(|g| (g.visible && !g.locked && !g.shutdown, g.shutdown))
                .unwrap_or((false, true));

            if shutdown {
                break;
            }

            if !should_poll {
                if let Some(false) = sm.reset() {
                    if let Ok(mut guard) = self.inner.lock() {
                        guard.hovered = false;
                    }
                    if let Some(overlay) = app.get_webview_window("overlay") {
                        let _ = overlay.set_ignore_cursor_events(true);
                    }
                    let _ = app.emit("overlay:hover-state", OverlayHoverEvent { hovered: false });
                }
                self.wake.notified().await;
                ticker.reset();
                continue;
            }

            tokio::select! {
                biased;
                _ = self.wake.notified() => {
                    continue;
                }
                _ = ticker.tick() => {}
            }

            let Some(overlay) = app.get_webview_window("overlay") else {
                continue;
            };
            let Some(cursor_phys) = platform::cursor_position_physical() else {
                continue;
            };
            let Ok(win_pos) = overlay.inner_position() else {
                continue;
            };
            let scale = overlay.scale_factor().unwrap_or(1.0);

            let (rects, active) = match self.inner.lock() {
                Ok(guard) => (guard.rects.clone(), guard.visible && !guard.locked && !guard.shutdown),
                Err(_) => break,
            };
            if !active {
                continue;
            }

            let is_hit = point_in_logical_rects(cursor_phys, (win_pos.x, win_pos.y), scale, &rects);
            let button_down = platform::is_primary_mouse_button_down();
            if let Some(next_hovered) = sm.update(is_hit, button_down, Instant::now()) {
                if let Ok(mut guard) = self.inner.lock() {
                    // Guard against concurrent hide/lock between sample and transition.
                    if !guard.visible || guard.locked {
                        let _ = sm.reset();
                        guard.hovered = false;
                        let _ = overlay.set_ignore_cursor_events(true);
                        continue;
                    }
                    guard.hovered = next_hovered;
                }

                let ignore = !next_hovered;
                if let Err(err) = overlay.set_ignore_cursor_events(ignore) {
                    debug!(error = %err, ignore, "set_ignore_cursor_events failed");
                }
                let _ = app.emit(
                    "overlay:hover-state",
                    OverlayHoverEvent {
                        hovered: next_hovered,
                    },
                );
            }
        }
    }
}

fn collect_monitors(window: &WebviewWindow) -> (Vec<MonitorRect>, usize) {
    let primary = window.primary_monitor().ok().flatten();
    let available = window.available_monitors().unwrap_or_default();

    let mut monitors = Vec::with_capacity(available.len());
    let mut primary_idx = 0_usize;

    for (idx, mon) in available.iter().enumerate() {
        let pos = mon.position();
        let size = mon.size();
        let rect = MonitorRect {
            x: pos.x,
            y: pos.y,
            width: size.width,
            height: size.height,
            scale_factor: mon.scale_factor(),
        };
        if let Some(ref p) = primary {
            if p.position() == pos && p.size() == size {
                primary_idx = idx;
            }
        }
        monitors.push(rect);
    }

    if monitors.is_empty() {
        if let Some(p) = primary {
            let pos = p.position();
            let size = p.size();
            monitors.push(MonitorRect {
                x: pos.x,
                y: pos.y,
                width: size.width,
                height: size.height,
                scale_factor: p.scale_factor(),
            });
        }
    }

    (monitors, primary_idx)
}

fn apply_bounds_to_window(window: &WebviewWindow, bounds: &OverlayBounds) -> AppResult<()> {
    let scale = if bounds.scale_factor.is_finite() && bounds.scale_factor >= 0.5 {
        bounds.scale_factor
    } else {
        window.scale_factor().unwrap_or(1.0)
    };
    let width_phys = (bounds.width * scale).round() as i32;
    let height_phys = (bounds.height * scale).round() as i32;
    platform::set_window_bounds_atomic(window, bounds.x, bounds.y, width_phys, height_phys)
}

fn load_bounds_from_db(db: &Database) -> Option<OverlayBounds> {
    let raw: Option<String> = db
        .with_conn(|conn| {
            let value = conn
                .query_row(
                    "SELECT value FROM app_meta WHERE key = ?1",
                    params![APP_META_OVERLAY_BOUNDS_KEY],
                    |row| row.get::<_, String>(0),
                )
                .optional()?;
            Ok(value)
        })
        .ok()
        .flatten();

    raw.and_then(|json| serde_json::from_str::<OverlayBounds>(&json).ok())
}

fn save_bounds_to_db(db: &Database, bounds: &OverlayBounds) -> AppResult<()> {
    let json = serde_json::to_string(bounds)?;
    let now = now_unix_ms();
    db.with_conn(|conn| {
        conn.execute(
            "INSERT INTO app_meta (key, value, updated_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value, updated_at = excluded.updated_at",
            params![APP_META_OVERLAY_BOUNDS_KEY, json, now],
        )?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn overlay_bounds_roundtrip_via_app_meta() {
        let db = Database::open_in_memory().expect("open in-memory db");
        assert!(load_bounds_from_db(&db).is_none());

        let saved = OverlayBounds {
            x: 320,
            y: 780,
            width: 900.0,
            height: 240.0,
            scale_factor: 1.25,
        };
        save_bounds_to_db(&db, &saved).expect("save bounds");
        let loaded = load_bounds_from_db(&db).expect("load bounds");
        assert_eq!(loaded, saved);

        // Overwrite works via UPSERT
        let updated = OverlayBounds {
            x: 120,
            y: 640,
            width: 740.0,
            height: 210.0,
            scale_factor: 1.5,
        };
        save_bounds_to_db(&db, &updated).expect("update bounds");
        assert_eq!(load_bounds_from_db(&db).expect("reload"), updated);
    }
}
