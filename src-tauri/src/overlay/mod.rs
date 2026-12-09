pub mod hit_test;
pub mod platform;
pub mod shortcuts;

use std::collections::HashSet;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};

use rusqlite::{params, OptionalExtension};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter, Manager, WebviewWindow};
use tauri_plugin_global_shortcut::Shortcut;
use tokio::sync::{mpsc, oneshot, Mutex as AsyncMutex, Notify};
use tokio::time::{interval, MissedTickBehavior};
use tracing::{debug, info, warn};

use crate::config::{AppConfig, ConfigStore, ShortcutSettings};
use crate::db::{now_unix_ms, Database};
use crate::error::{AppError, AppResult};

pub use hit_test::{
    clamp_bounds_to_monitors, default_bounds_for_monitor, point_in_logical_rects,
    HoverStateMachine, LogicalRect, MonitorRect, OverlayBounds, DEFAULT_OVERLAY_HEIGHT,
    DEFAULT_OVERLAY_WIDTH, LEAVE_DEBOUNCE, MAX_OVERLAY_HEIGHT, MAX_OVERLAY_WIDTH,
    MIN_OVERLAY_HEIGHT, MIN_OVERLAY_WIDTH,
};
pub use shortcuts::{handle_global_shortcut_event, ShortcutAction, ShortcutSyncFailure};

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
    applying_bounds_count: u32,
    shutdown: bool,
    hover_epoch: u64,
    persist_seq: u64,
    bounds_dirty: bool,
    lock_persist_seq: u64,
    bounds: OverlayBounds,
    rects: Vec<LogicalRect>,
}

/// RAII decrement guard for `applying_bounds_count` so early errors never leave
/// programmatic move/resize suppression permanently stuck.
struct ApplyingBoundsGuard<'a> {
    inner: &'a Mutex<OverlayInner>,
}

impl<'a> ApplyingBoundsGuard<'a> {
    fn enter(inner: &'a Mutex<OverlayInner>) -> Self {
        if let Ok(mut guard) = inner.lock() {
            guard.applying_bounds_count = guard.applying_bounds_count.saturating_add(1);
        }
        Self { inner }
    }
}

impl Drop for ApplyingBoundsGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.applying_bounds_count = guard.applying_bounds_count.saturating_sub(1);
        }
    }
}

enum ShortcutSyncMsg {
    Sync {
        settings: ShortcutSettings,
        reply: Option<oneshot::Sender<Vec<ShortcutSyncFailure>>>,
    },
    Shutdown,
}

pub struct OverlayManager {
    db: Database,
    config: Arc<ConfigStore>,
    /// Serializes native overlay window operations (`show`/`hide`, `set_ignore_cursor_events`,
    /// `set_geometry`, `save_bounds` window apply) so 30Hz hit-testing never races with
    /// explicit lock/hide/resize calls. Lock order: `window_op_lock` -> `inner`.
    window_op_lock: Arc<Mutex<()>>,
    /// Serializes SQLite `overlay_bounds` writes across debounced drags, `save_bounds`, and `shutdown`.
    bounds_db_lock: Arc<Mutex<()>>,
    /// Serializes background persistence of `click_through_locked` from `toggle_locked`.
    lock_persist_lock: Arc<Mutex<()>>,
    /// Serializes interactive `update_shortcuts` calls against OS registration and config commit.
    shortcut_update_lock: Arc<AsyncMutex<()>>,
    /// Short-lived lock for `WM_HOTKEY` shortcut lookup; NEVER held during OS register/unregister.
    shortcut_bindings: Arc<RwLock<Vec<(Shortcut, ShortcutAction)>>>,
    /// Non-blocking channel feeding desired shortcut settings to the dedicated shortcut-sync task.
    shortcut_tx: mpsc::UnboundedSender<ShortcutSyncMsg>,
    shortcut_rx: Mutex<Option<mpsc::UnboundedReceiver<ShortcutSyncMsg>>>,
    inner: Arc<Mutex<OverlayInner>>,
    wake: Arc<Notify>,
}

impl OverlayManager {
    pub fn new(db: Database, config: Arc<ConfigStore>) -> Self {
        let initial_locked = config
            .get()
            .map(|c| c.overlay.click_through_locked)
            .unwrap_or(false);
        let (shortcut_tx, shortcut_rx) = mpsc::unbounded_channel();

        Self {
            db,
            config,
            window_op_lock: Arc::new(Mutex::new(())),
            bounds_db_lock: Arc::new(Mutex::new(())),
            lock_persist_lock: Arc::new(Mutex::new(())),
            shortcut_update_lock: Arc::new(AsyncMutex::new(())),
            shortcut_bindings: Arc::new(RwLock::new(Vec::new())),
            shortcut_tx,
            shortcut_rx: Mutex::new(Some(shortcut_rx)),
            inner: Arc::new(Mutex::new(OverlayInner {
                visible: false,
                locked: initial_locked,
                hovered: false,
                initialized: false,
                applying_bounds_count: 0,
                shutdown: false,
                hover_epoch: 0,
                persist_seq: 0,
                bounds_dirty: false,
                lock_persist_seq: 0,
                bounds: OverlayBounds::default(),
                rects: Vec::new(),
            })),
            wake: Arc::new(Notify::new()),
        }
    }

    /// Restores persisted overlay bounds (clamped to current monitors), configures initial
    /// click-through state, registers global shortcuts, and starts the idle-safe 30Hz loop
    /// plus dedicated deadlock-free shortcut synchronization worker.
    pub fn init_window_and_loop(self: &Arc<Self>, app: AppHandle) {
        if let Some(overlay) = app.get_webview_window("overlay") {
            let _op = self
                .window_op_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let (monitors, primary_idx) = collect_monitors(&overlay);
            let loaded = load_bounds_from_db(&self.db);
            let resolved = match loaded {
                Some(saved) => clamp_bounds_to_monitors(&saved, &monitors, primary_idx),
                None => monitors
                    .get(primary_idx)
                    .map(default_bounds_for_monitor)
                    .unwrap_or_default(),
            };

            let _apply_guard = ApplyingBoundsGuard::enter(&self.inner);
            if let Ok(mut guard) = self.inner.lock() {
                guard.bounds = resolved.clone();
                guard.visible = overlay.is_visible().unwrap_or(false);
            }

            if let Err(err) = apply_bounds_to_window(&overlay, &resolved) {
                warn!(error = %err, "Failed to apply initial overlay bounds");
            }
            if let Err(err) = overlay.set_ignore_cursor_events(true) {
                warn!(error = %err, "Failed to set initial overlay click-through");
            }
            drop(_apply_guard);

            if let Ok(mut guard) = self.inner.lock() {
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

        // Initial shortcut registration runs directly on the setup (main) thread while holding
        // NO `overlay.inner` or `ConfigStore::write_lock`.
        let mut registered_shortcuts = shortcuts::RegisteredShortcuts::default();
        if let Ok(cfg) = self.config.get() {
            let (snapshot, failures) = registered_shortcuts.sync_incremental(&app, &cfg.shortcuts);
            if let Ok(mut guard) = self.shortcut_bindings.write() {
                *guard = snapshot;
            }
            if !failures.is_empty() {
                let _ = app.emit("overlay:shortcut-error", &failures);
            }
        }

        // Spawn dedicated shortcut-sync loop that reconciles config updates outside both
        // `ConfigStore::write_lock` and `overlay.inner`, eliminating main-thread AB-BA deadlocks.
        let maybe_rx = self.shortcut_rx.lock().ok().and_then(|mut g| g.take());
        if let Some(mut shortcut_rx) = maybe_rx {
            let bindings_for_task = Arc::clone(&self.shortcut_bindings);
            let inner_for_shortcuts = Arc::clone(&self.inner);
            let app_for_shortcuts = app.clone();
            tauri::async_runtime::spawn(async move {
                let mut state = registered_shortcuts;
                while let Some(msg) = shortcut_rx.recv().await {
                    let is_shutdown = inner_for_shortcuts
                        .lock()
                        .map(|g| g.shutdown)
                        .unwrap_or(true);
                    match msg {
                        ShortcutSyncMsg::Shutdown => {
                            let app_shut = app_for_shortcuts.clone();
                            let (done_tx, done_rx) = oneshot::channel::<()>();
                            let _ = app_for_shortcuts.run_on_main_thread(move || {
                                let mut owned = state;
                                owned.unregister_all(&app_shut);
                                let _ = done_tx.send(());
                            });
                            let _ = done_rx.await;
                            if let Ok(mut guard) = bindings_for_task.write() {
                                guard.clear();
                            }
                            break;
                        }
                        ShortcutSyncMsg::Sync { settings, reply } => {
                            if is_shutdown {
                                if let Some(tx) = reply {
                                    let _ = tx.send(Vec::new());
                                }
                                let app_shut = app_for_shortcuts.clone();
                                let (done_tx, done_rx) = oneshot::channel::<()>();
                                let _ = app_for_shortcuts.run_on_main_thread(move || {
                                    let mut owned = state;
                                    owned.unregister_all(&app_shut);
                                    let _ = done_tx.send(());
                                });
                                let _ = done_rx.await;
                                if let Ok(mut guard) = bindings_for_task.write() {
                                    guard.clear();
                                }
                                break;
                            }

                            let app_run = app_for_shortcuts.clone();
                            let (res_tx, res_rx) = oneshot::channel::<(
                                shortcuts::RegisteredShortcuts,
                                Vec<(Shortcut, ShortcutAction)>,
                                Vec<ShortcutSyncFailure>,
                            )>();
                            let dispatch_res = app_for_shortcuts.run_on_main_thread(move || {
                                let mut owned = state;
                                let (snapshot, failures) =
                                    owned.sync_incremental(&app_run, &settings);
                                let _ = res_tx.send((owned, snapshot, failures));
                            });
                            if let Err(err) = dispatch_res {
                                warn!(
                                    error = %err,
                                    "Failed to dispatch shortcut sync onto main thread"
                                );
                                break;
                            }
                            match res_rx.await {
                                Ok((updated_state, snapshot, failures)) => {
                                    state = updated_state;
                                    if let Ok(mut guard) = bindings_for_task.write() {
                                        *guard = snapshot;
                                    }
                                    if let Some(tx) = reply {
                                        let _ = tx.send(failures);
                                    } else if !failures.is_empty() {
                                        let _ = app_for_shortcuts
                                            .emit("overlay:shortcut-error", &failures);
                                    }
                                }
                                Err(_) => break,
                            }
                        }
                    }
                }
            });
        }

        let manager = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            manager.run_hit_test_loop(app).await;
        });
    }

    pub fn resolve_shortcut(&self, shortcut: &Shortcut) -> Option<ShortcutAction> {
        self.shortcut_bindings
            .read()
            .ok()
            .and_then(|bindings| {
                bindings
                    .iter()
                    .find(|(registered, _)| registered == shortcut)
                    .map(|(_, action)| *action)
            })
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
        let _op = self
            .window_op_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let overlay = app
            .get_webview_window("overlay")
            .ok_or_else(|| AppError::NotFound("overlay window".to_string()))?;

        // Short-circuit redundant visibility calls so showing an already-visible hovered window
        // never clobbers native click-through or desynchronizes HoverStateMachine.
        {
            let guard = self
                .inner
                .lock()
                .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
            if guard.visible == visible {
                return Ok(visible);
            }
        }

        if visible {
            let (monitors, primary_idx) = collect_monitors(&overlay);
            let _apply_guard = ApplyingBoundsGuard::enter(&self.inner);
            let clamped = {
                let mut guard = self
                    .inner
                    .lock()
                    .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
                let next = clamp_bounds_to_monitors(&guard.bounds, &monitors, primary_idx);
                guard.bounds = next.clone();
                next
            };

            let _ = apply_bounds_to_window(&overlay, &clamped);
            let _ = overlay.set_ignore_cursor_events(true);
            overlay.show()?;
            drop(_apply_guard);

            let was_hovered = {
                let mut guard = self
                    .inner
                    .lock()
                    .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
                guard.visible = true;
                let prev = guard.hovered;
                guard.hovered = false;
                guard.hover_epoch = guard.hover_epoch.wrapping_add(1);
                prev
            };
            if was_hovered {
                let _ = app.emit("overlay:hover-state", OverlayHoverEvent { hovered: false });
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
                guard.hover_epoch = guard.hover_epoch.wrapping_add(1);
                prev
            };
            if was_hovered {
                let _ = app.emit("overlay:hover-state", OverlayHoverEvent { hovered: false });
            }
        }

        self.wake.notify_one();
        let _ = app.emit("overlay:visibility", visible);
        crate::tray::refresh_tray_menu(app);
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

    fn apply_locked_under_op(&self, app: &AppHandle, locked: bool) -> AppResult<u64> {
        let (was_hovered, seq) = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
            guard.locked = locked;
            guard.lock_persist_seq = guard.lock_persist_seq.wrapping_add(1);
            let seq = guard.lock_persist_seq;
            let prev = guard.hovered;
            if locked {
                guard.hovered = false;
                guard.hover_epoch = guard.hover_epoch.wrapping_add(1);
            }
            (prev, seq)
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
        info!(locked, "Updated overlay click-through lock state");
        Ok(seq)
    }

    pub fn set_locked(
        &self,
        app: &AppHandle,
        locked: bool,
        sync_config: bool,
    ) -> AppResult<bool> {
        let seq = {
            let _op = self
                .window_op_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            self.apply_locked_under_op(app, locked)?
        };

        if sync_config {
            self.persist_latest_locked_if_current(seq);
        }

        crate::tray::refresh_tray_menu(app);
        Ok(locked)
    }

    pub fn toggle_locked(&self, app: &AppHandle) -> AppResult<bool> {
        let (actual, seq) = {
            let _op = self
                .window_op_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let current = self.inner.lock().map(|g| g.locked).unwrap_or(false);
            let next = !current;
            let seq = self.apply_locked_under_op(app, next)?;
            (next, seq)
        };

        crate::tray::refresh_tray_menu(app);
        let config = self.config.clone();
        let inner = Arc::clone(&self.inner);
        let lock_persist_lock = Arc::clone(&self.lock_persist_lock);
        tauri::async_runtime::spawn_blocking(move || {
            persist_locked_serialized(&config, &inner, &lock_persist_lock, seq);
        });
        Ok(actual)
    }

    fn persist_latest_locked_if_current(&self, expected_seq: u64) {
        persist_locked_serialized(&self.config, &self.inner, &self.lock_persist_lock, expected_seq);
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
        let _op = self
            .window_op_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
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

        let _apply_guard = ApplyingBoundsGuard::enter(&self.inner);
        if let Ok(mut guard) = self.inner.lock() {
            guard.bounds = clamped.clone();
        }
        apply_bounds_to_window(&overlay, &clamped)?;
        Ok(clamped)
    }

    /// Clamps, applies if needed, and persists overlay bounds to SQLite `app_meta`.
    pub fn save_bounds(&self, app: &AppHandle, bounds: OverlayBounds) -> AppResult<OverlayBounds> {
        let (clamped, seq) = {
            let _op = self
                .window_op_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(overlay) = app.get_webview_window("overlay") {
                let (monitors, primary_idx) = collect_monitors(&overlay);
                let next = clamp_bounds_to_monitors(&bounds, &monitors, primary_idx);
                let should_apply = self
                    .inner
                    .lock()
                    .map(|g| g.bounds != next)
                    .unwrap_or(true);

                let _apply_guard = ApplyingBoundsGuard::enter(&self.inner);
                let seq = if let Ok(mut guard) = self.inner.lock() {
                    guard.bounds = next.clone();
                    guard.bounds_dirty = true;
                    guard.persist_seq = guard.persist_seq.wrapping_add(1);
                    guard.persist_seq
                } else {
                    0
                };
                if should_apply {
                    let _ = apply_bounds_to_window(&overlay, &next);
                }
                (next, seq)
            } else {
                let next = clamp_bounds_to_monitors(&bounds, &[], 0);
                let seq = if let Ok(mut guard) = self.inner.lock() {
                    guard.bounds = next.clone();
                    guard.bounds_dirty = true;
                    guard.persist_seq = guard.persist_seq.wrapping_add(1);
                    guard.persist_seq
                } else {
                    0
                };
                (next, seq)
            }
        };

        let _db_guard = self
            .bounds_db_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        save_bounds_to_db(&self.db, &clamped)?;
        if let Ok(mut guard) = self.inner.lock() {
            if guard.persist_seq == seq {
                guard.bounds_dirty = false;
            }
        }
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
            if !guard.initialized || guard.applying_bounds_count > 0 || !guard.visible {
                return;
            }
            guard.bounds = next_bounds;
            guard.bounds_dirty = true;
            guard.persist_seq = guard.persist_seq.wrapping_add(1);
            guard.persist_seq
        };

        let manager = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(BOUNDS_PERSIST_DEBOUNCE).await;
            let _ = tauri::async_runtime::spawn_blocking(move || {
                let _db_guard = manager
                    .bounds_db_lock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let snapshot = {
                    let Ok(guard) = manager.inner.lock() else {
                        return;
                    };
                    if !guard.bounds_dirty || guard.persist_seq != seq || guard.shutdown {
                        return;
                    }
                    guard.bounds.clone()
                };
                if save_bounds_to_db(&manager.db, &snapshot).is_ok() {
                    if let Ok(mut guard) = manager.inner.lock() {
                        if guard.persist_seq == seq {
                            guard.bounds_dirty = false;
                        }
                    }
                }
            })
            .await;
        });
    }

    /// Synchronizes overlay lock state and dispatches deadlock-free shortcut reconciliation
    /// whenever `AppConfig` changes.
    pub fn on_config_updated(&self, app: &AppHandle, config: &AppConfig) {
        let locked_changed = self
            .inner
            .lock()
            .map(|g| g.locked != config.overlay.click_through_locked)
            .unwrap_or(false);
        if locked_changed {
            let _ = self.set_locked(app, config.overlay.click_through_locked, false);
        }

        // Enqueue shortcut sync non-blockingly so we NEVER hold `ConfigStore::write_lock`
        // or `overlay.inner` while `tauri-plugin-global-shortcut` dispatches onto the main thread.
        let _ = self.shortcut_tx.send(ShortcutSyncMsg::Sync {
            settings: config.shortcuts.clone(),
            reply: None,
        });
    }

    /// Reconciles requested OS global shortcuts first via the deadlock-free shortcut worker,
    /// keeps prior working bindings for any action that failed registration, and atomically
    /// persists only the actually registered shortcut bindings so config and OS stay in sync.
    pub async fn update_shortcuts(
        &self,
        requested: ShortcutSettings,
    ) -> AppResult<(AppConfig, Vec<ShortcutSyncFailure>)> {
        let _update_guard = self.shortcut_update_lock.lock().await;
        let prev = self.config.get()?.shortcuts;

        let (reply_tx, reply_rx) = oneshot::channel();
        self.shortcut_tx
            .send(ShortcutSyncMsg::Sync {
                settings: requested.clone(),
                reply: Some(reply_tx),
            })
            .map_err(|_| AppError::Internal("快捷键同步服务未就绪".to_string()))?;
        let failures = reply_rx
            .await
            .map_err(|_| AppError::Internal("快捷键同步任务已中断".to_string()))?;

        let failed_actions: HashSet<&str> = failures.iter().map(|f| f.action.as_str()).collect();
        let effective = ShortcutSettings {
            toggle_overlay: if failed_actions.contains("toggle_overlay") {
                prev.toggle_overlay
            } else {
                requested.toggle_overlay
            },
            toggle_click_through_lock: if failed_actions.contains("toggle_click_through_lock") {
                prev.toggle_click_through_lock
            } else {
                requested.toggle_click_through_lock
            },
            toggle_capture: if failed_actions.contains("toggle_capture") {
                prev.toggle_capture
            } else {
                requested.toggle_capture
            },
        };

        let store = self.config.clone();
        let config = tokio::task::spawn_blocking(move || {
            let updated = store.update_with_if_changed(|cfg| {
                if cfg.shortcuts == effective {
                    return false;
                }
                cfg.shortcuts = effective;
                true
            })?;
            match updated {
                Some(cfg) => Ok(cfg),
                None => store.get(),
            }
        })
        .await
        .map_err(|err| AppError::Internal(err.to_string()))??;

        Ok((config, failures))
    }

    pub fn shutdown(&self) {
        let dirty_bounds = if let Ok(mut guard) = self.inner.lock() {
            guard.shutdown = true;
            guard.visible = false;
            guard.hover_epoch = guard.hover_epoch.wrapping_add(1);
            if guard.bounds_dirty {
                guard.bounds_dirty = false;
                Some(guard.bounds.clone())
            } else {
                None
            }
        } else {
            None
        };

        // Flush any pending debounced drag position before exit so final bounds are never lost.
        if let Some(bounds) = dirty_bounds {
            let _db_guard = self
                .bounds_db_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let _ = save_bounds_to_db(&self.db, &bounds);
        }

        // Wake the shortcut-sync worker to unregister and exit, and wake the single hit-test loop
        // with a stored permit (`notify_one`) so shutdown can never lose a wakeup.
        let _ = self.shortcut_tx.send(ShortcutSyncMsg::Shutdown);
        self.wake.notify_one();
    }

    async fn run_hit_test_loop(&self, app: AppHandle) {
        let mut sm = HoverStateMachine::new(LEAVE_DEBOUNCE);
        let mut local_epoch: u64 = 0;
        let mut ticker = interval(HIT_TEST_INTERVAL);
        ticker.set_missed_tick_behavior(MissedTickBehavior::Skip);

        loop {
            let (should_poll, shutdown, epoch) = self
                .inner
                .lock()
                .map(|g| (g.visible && !g.locked && !g.shutdown, g.shutdown, g.hover_epoch))
                .unwrap_or((false, true, local_epoch));

            if shutdown {
                break;
            }

            if epoch != local_epoch {
                let _ = sm.reset();
                local_epoch = epoch;
            }

            if !should_poll {
                if let Some(false) = sm.reset() {
                    let window_op_lock = Arc::clone(&self.window_op_lock);
                    let inner = Arc::clone(&self.inner);
                    let app_reset = app.clone();
                    let _ = tauri::async_runtime::spawn_blocking(move || {
                        let _op = window_op_lock.lock().unwrap_or_else(|e| e.into_inner());
                        let was_hovered = if let Ok(mut guard) = inner.lock() {
                            let prev = guard.hovered;
                            guard.hovered = false;
                            prev
                        } else {
                            false
                        };
                        if let Some(overlay) = app_reset.get_webview_window("overlay") {
                            let _ = overlay.set_ignore_cursor_events(true);
                        }
                        if was_hovered {
                            let _ = app_reset
                                .emit("overlay:hover-state", OverlayHoverEvent { hovered: false });
                        }
                    })
                    .await;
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

            let (rects, active, sample_epoch) = match self.inner.lock() {
                Ok(guard) => (
                    guard.rects.clone(),
                    guard.visible && !guard.locked && !guard.shutdown,
                    guard.hover_epoch,
                ),
                Err(_) => break,
            };
            if sample_epoch != local_epoch {
                let _ = sm.reset();
                local_epoch = sample_epoch;
                continue;
            }
            if !active {
                continue;
            }

            let is_hit = point_in_logical_rects(cursor_phys, (win_pos.x, win_pos.y), scale, &rects);
            let button_down = platform::is_primary_mouse_button_down();
            let mut candidate_sm = sm.clone();
            if let Some(next_hovered) = candidate_sm.update(is_hit, button_down, Instant::now()) {
                let window_op_lock = Arc::clone(&self.window_op_lock);
                let inner = Arc::clone(&self.inner);
                let app_apply = app.clone();
                let apply_outcome = tauri::async_runtime::spawn_blocking(move || {
                    let _op = window_op_lock.lock().unwrap_or_else(|e| e.into_inner());
                    {
                        let Ok(guard) = inner.lock() else {
                            return HoverApplyOutcome::Stale;
                        };
                        if !guard.visible
                            || guard.locked
                            || guard.shutdown
                            || guard.hover_epoch != sample_epoch
                        {
                            return HoverApplyOutcome::Stale;
                        }
                    }

                    let ignore = !next_hovered;
                    if let Err(err) = overlay.set_ignore_cursor_events(ignore) {
                        debug!(error = %err, ignore, "set_ignore_cursor_events failed; will retry");
                        return HoverApplyOutcome::Retry;
                    }

                    if let Ok(mut guard) = inner.lock() {
                        guard.hovered = next_hovered;
                    }
                    let _ = app_apply.emit(
                        "overlay:hover-state",
                        OverlayHoverEvent {
                            hovered: next_hovered,
                        },
                    );
                    HoverApplyOutcome::Applied
                })
                .await
                .unwrap_or(HoverApplyOutcome::Retry);

                match apply_outcome {
                    HoverApplyOutcome::Applied => {
                        sm = candidate_sm;
                    }
                    HoverApplyOutcome::Stale => {
                        let _ = sm.reset();
                    }
                    HoverApplyOutcome::Retry => {
                        // Keep previous `sm` state so the next 33ms tick retries the OS call.
                    }
                }
            }
        }
    }
}

enum HoverApplyOutcome {
    Applied,
    Stale,
    Retry,
}

fn persist_locked_serialized(
    config: &Arc<ConfigStore>,
    inner: &Arc<Mutex<OverlayInner>>,
    lock_persist_lock: &Arc<Mutex<()>>,
    expected_seq: u64,
) {
    let _persist_guard = lock_persist_lock.lock().unwrap_or_else(|e| e.into_inner());
    let latest = {
        let Ok(guard) = inner.lock() else {
            return;
        };
        if guard.lock_persist_seq != expected_seq {
            // A newer toggle/set_locked has already superseded this write; skip stale value.
            return;
        }
        guard.locked
    };
    let _ = config.update_with_if_changed(|cfg| {
        if cfg.overlay.click_through_locked == latest {
            return false;
        }
        cfg.overlay.click_through_locked = latest;
        true
    });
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

    #[test]
    fn shutdown_flushes_dirty_overlay_bounds_to_db() {
        let tmp = std::env::temp_dir().join(format!(
            "kotoba-overlay-shutdown-test-{}",
            uuid::Uuid::new_v4()
        ));
        std::fs::create_dir_all(&tmp).unwrap();
        let db = Database::open(&tmp.join("app.db")).unwrap();
        let cfg = Arc::new(ConfigStore::load_or_init(tmp.join("config.json")).unwrap());
        let mgr = OverlayManager::new(db.clone(), cfg);

        let moved = OverlayBounds {
            x: 240,
            y: 520,
            width: 780.0,
            height: 190.0,
            scale_factor: 1.25,
        };
        {
            let mut guard = mgr.inner.lock().unwrap();
            guard.bounds = moved.clone();
            guard.bounds_dirty = true;
            guard.persist_seq = 1;
        }

        mgr.shutdown();
        assert_eq!(load_bounds_from_db(&db), Some(moved));
        let _ = std::fs::remove_dir_all(&tmp);
    }
}
