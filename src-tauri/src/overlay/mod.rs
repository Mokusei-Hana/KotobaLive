pub mod anchor;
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

pub use anchor::{
    AnchorPlacement, AnchorRuntimeStatus, OverlayAnchorCandidate, OverlayAnchorOptionsPatch,
    OverlayAnchorRequest, OverlayAnchorState,
};
pub use hit_test::{
    clamp_bounds_to_monitors, default_bounds_for_monitor, point_in_logical_rects,
    HoverStateMachine, LogicalRect, MonitorRect, OverlayBounds, DEFAULT_OVERLAY_HEIGHT,
    DEFAULT_OVERLAY_WIDTH, LEAVE_DEBOUNCE, MAX_OVERLAY_HEIGHT, MAX_OVERLAY_WIDTH,
    MIN_OVERLAY_HEIGHT, MIN_OVERLAY_WIDTH,
};
pub use shortcuts::{handle_global_shortcut_event, ShortcutAction, ShortcutSyncFailure};

const APP_META_OVERLAY_BOUNDS_KEY: &str = "overlay_bounds";
const HIT_TEST_INTERVAL: Duration = Duration::from_millis(33); // ~30Hz
const ANCHOR_SAFETY_TICK: Duration = Duration::from_millis(350);
const ANCHOR_COALESCE_DELAY: Duration = Duration::from_millis(12);
const BOUNDS_PERSIST_DEBOUNCE: Duration = Duration::from_millis(400);
const PROGRAMMATIC_MOVE_ECHO_WINDOW: Duration = Duration::from_millis(250);

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OverlayRuntimeState {
    pub visible: bool,
    pub locked: bool,
    pub hovered: bool,
    pub bounds: OverlayBounds,
    pub anchor_active: bool,
    pub anchor_generation: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverlayHoverEvent {
    pub hovered: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverlayLockEvent {
    pub locked: bool,
}

struct AnchorInternal {
    generation: u64,
    state_rev: u64,
    lookup_expanded: bool,
    lookup_expanded_gen: Option<u64>,
    pre_lookup_bounds: Option<OverlayBounds>,
    pending_restore_height: Option<f64>,
    state: OverlayAnchorState,
    last_target_rect: Option<anchor::PhysRect>,
    last_base_bounds: Option<OverlayBounds>,
    free_bounds_backup: Option<OverlayBounds>,
}

impl AnchorInternal {
    /// Increments monotonic `state_rev`, syncs `generation`, and returns a snapshot for emission.
    fn bump_and_snapshot(&mut self) -> OverlayAnchorState {
        self.state_rev = self.state_rev.wrapping_add(1);
        self.state.state_rev = self.state_rev;
        self.state.generation = self.generation;
        self.state.clone()
    }
}

struct OverlayInner {
    visible: bool,
    auto_hidden_by_anchor: bool,
    locked: bool,
    hovered: bool,
    initialized: bool,
    applying_bounds_count: u32,
    last_programmatic_apply_at: Option<Instant>,
    shutdown: bool,
    hover_epoch: u64,
    persist_seq: u64,
    bounds_dirty: bool,
    pending_free_bounds: Option<OverlayBounds>,
    lock_persist_seq: u64,
    bounds: OverlayBounds,
    rects: Vec<LogicalRect>,
    anchor: AnchorInternal,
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
            guard.last_programmatic_apply_at = Some(Instant::now());
        }
        Self { inner }
    }
}

impl Drop for ApplyingBoundsGuard<'_> {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.inner.lock() {
            guard.applying_bounds_count = guard.applying_bounds_count.saturating_sub(1);
            guard.last_programmatic_apply_at = Some(Instant::now());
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
    /// Serializes `set_anchor` bind/unbind transitions so target inspection and watcher swaps
    /// never race each other. Lock order: `anchor_bind_lock` -> `window_op_lock` -> `inner`.
    anchor_bind_lock: Mutex<()>,
    /// Owns the active Win32 `SetWinEventHook` thread when anchored to an external window.
    anchor_watcher: Mutex<Option<anchor::platform_anchor::WinEventWatcher>>,
    anchor_wake: Arc<Notify>,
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
            anchor_bind_lock: Mutex::new(()),
            anchor_watcher: Mutex::new(None),
            anchor_wake: Arc::new(Notify::new()),
            inner: Arc::new(Mutex::new(OverlayInner {
                visible: false,
                auto_hidden_by_anchor: false,
                locked: initial_locked,
                hovered: false,
                initialized: false,
                applying_bounds_count: 0,
                last_programmatic_apply_at: None,
                shutdown: false,
                hover_epoch: 0,
                persist_seq: 0,
                bounds_dirty: false,
                pending_free_bounds: None,
                lock_persist_seq: 0,
                bounds: OverlayBounds::default(),
                rects: Vec::new(),
                anchor: AnchorInternal {
                    generation: 0,
                    state_rev: 0,
                    lookup_expanded: false,
                    lookup_expanded_gen: None,
                    pre_lookup_bounds: None,
                    pending_restore_height: None,
                    state: OverlayAnchorState::default(),
                    last_target_rect: None,
                    last_base_bounds: None,
                    free_bounds_backup: None,
                },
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
        let app_for_hit = app.clone();
        tauri::async_runtime::spawn(async move {
            manager.run_hit_test_loop(app_for_hit).await;
        });

        let manager_anchor = Arc::clone(self);
        tauri::async_runtime::spawn(async move {
            manager_anchor.run_anchor_loop(app).await;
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
                anchor_active: g.anchor.state.active,
                anchor_generation: g.anchor.generation,
            })
            .unwrap_or_else(|_| OverlayRuntimeState {
                visible: false,
                locked: false,
                hovered: false,
                bounds: OverlayBounds::default(),
                anchor_active: false,
                anchor_generation: 0,
            })
    }

    pub fn set_visibility(&self, app: &AppHandle, visible: bool) -> AppResult<bool> {
        self.apply_visibility_request(app, Some(visible))
    }

    pub fn toggle_visibility(&self, app: &AppHandle) -> AppResult<bool> {
        self.apply_visibility_request(app, None)
    }

    /// Atomically sets (`Some(v)`) or toggles (`None`) overlay visibility under `window_op_lock`
    /// so concurrent toggles never drop an edge.
    fn apply_visibility_request(
        &self,
        app: &AppHandle,
        desired: Option<bool>,
    ) -> AppResult<bool> {
        let mut reconcile_after_show = false;
        let mut anchor_state_to_emit: Option<OverlayAnchorState> = None;

        let visible = {
            let _op = self
                .window_op_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let overlay = app
                .get_webview_window("overlay")
                .ok_or_else(|| AppError::NotFound("overlay window".to_string()))?;

            // Read & resolve desired target state atomically under `window_op_lock`.
            let (visible, has_anchor) = {
                let guard = self
                    .inner
                    .lock()
                    .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
                let next_visible = desired.unwrap_or(!guard.visible);
                if guard.visible == next_visible {
                    return Ok(next_visible);
                }
                (next_visible, guard.anchor.state.active)
            };

            if visible {
                if has_anchor {
                    // Defer native `show()` to synchronous anchor reconciliation so binding/showing
                    // against a minimized or occluded target never flashes on screen first.
                    let (was_hovered, snapshot) = {
                        let mut guard = self
                            .inner
                            .lock()
                            .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
                        guard.visible = true;
                        guard.auto_hidden_by_anchor = true;
                        guard.anchor.state.auto_hidden = true;
                        let prev = guard.hovered;
                        guard.hovered = false;
                        guard.hover_epoch = guard.hover_epoch.wrapping_add(1);
                        (prev, guard.anchor.bump_and_snapshot())
                    };
                    if was_hovered {
                        let _ = app.emit("overlay:hover-state", OverlayHoverEvent { hovered: false });
                    }
                    anchor_state_to_emit = Some(snapshot);
                    reconcile_after_show = true;
                } else {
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
                        guard.auto_hidden_by_anchor = false;
                        guard.anchor.state.auto_hidden = false;
                        let prev = guard.hovered;
                        guard.hovered = false;
                        guard.hover_epoch = guard.hover_epoch.wrapping_add(1);
                        prev
                    };
                    if was_hovered {
                        let _ = app.emit("overlay:hover-state", OverlayHoverEvent { hovered: false });
                    }
                }
            } else {
                overlay.hide()?;
                let _ = overlay.set_ignore_cursor_events(true);

                let (was_hovered, anchor_changed) = {
                    let mut guard = self
                        .inner
                        .lock()
                        .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
                    guard.visible = false;
                    guard.auto_hidden_by_anchor = false;
                    let was_lookup_expanded = guard.anchor.lookup_expanded;
                    guard.anchor.lookup_expanded = false;
                    guard.anchor.lookup_expanded_gen = None;
                    if let Some(pre) = guard.anchor.pre_lookup_bounds.take() {
                        if was_lookup_expanded {
                            if guard.anchor.state.active {
                                guard.anchor.pending_restore_height.get_or_insert(pre.height);
                            } else {
                                guard.bounds = pre;
                            }
                        }
                    }
                    let was_auto = guard.anchor.state.auto_hidden;
                    guard.anchor.state.auto_hidden = false;
                    let prev = guard.hovered;
                    guard.hovered = false;
                    guard.hover_epoch = guard.hover_epoch.wrapping_add(1);
                    (
                        prev,
                        if was_auto {
                            Some(guard.anchor.bump_and_snapshot())
                        } else {
                            None
                        },
                    )
                };
                if was_hovered {
                    let _ = app.emit("overlay:hover-state", OverlayHoverEvent { hovered: false });
                }
                anchor_state_to_emit = anchor_changed;
            }
            // Emit `overlay:visibility` inside `window_op_lock` in exact commit order so
            // post-lock anchor reconciliation can never reorder visibility notifications.
            let _ = app.emit("overlay:visibility", visible);
            visible
        };

        if reconcile_after_show {
            self.reconcile_anchor_once(app);
            self.anchor_wake.notify_one();
            let latest = self.get_anchor_state();
            let _ = app.emit("overlay:anchor-state", &latest);
        } else if let Some(state) = anchor_state_to_emit {
            let _ = app.emit("overlay:anchor-state", &state);
        }

        self.wake.notify_one();
        crate::tray::refresh_tray_menu(app);
        Ok(visible)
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
    /// (used for smooth live left/right edge resizing, auto height fitting, and temporary
    /// lookup canvas expansion).
    /// When `expected_anchor_gen` is provided, stale requests from a superseded anchor
    /// generation are cleanly ignored under `window_op_lock`.
    /// Only explicit `manual_width_resize = true` calls can switch `sync_width` to manual
    /// and update anchored `(offset_x, offset_y)`, preventing concurrent `ensureWindowHeightFits`
    /// calls during target resizes from ever disabling `sync_width` or inventing bogus offsets.
    #[allow(clippy::too_many_arguments)]
    pub fn set_geometry(
        &self,
        app: &AppHandle,
        x: i32,
        y: i32,
        width: f64,
        height: f64,
        manual_width_resize: bool,
        expected_anchor_gen: Option<u64>,
    ) -> AppResult<OverlayBounds> {
        let _op = self
            .window_op_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let overlay = app
            .get_webview_window("overlay")
            .ok_or_else(|| AppError::NotFound("overlay window".to_string()))?;

        if let Some(expected_gen) = expected_anchor_gen {
            let guard = self
                .inner
                .lock()
                .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
            if guard.anchor.generation != expected_gen {
                return Err(AppError::InvalidInput(
                    "stale overlay anchor generation".to_string(),
                ));
            }
        }

        let (monitors, primary_idx) = collect_monitors(&overlay);
        let scale = overlay.scale_factor().unwrap_or(1.0);
        let candidate = OverlayBounds {
            x,
            y,
            width,
            height,
            scale_factor: scale,
        };
        let mut clamped = clamp_bounds_to_monitors(&candidate, &monitors, primary_idx);

        // When anchored (non-lookup) and this is NOT an explicit manual width drag (e.g.
        // `ensureWindowHeightFits` adapting to multi-line subtitles), preserve the authoritative
        // anchored width and recompute anchored `(x, y)` cleanly against `last_target_rect` so
        // `TopInside` / `BottomOutside` stay pinned without killing `sync_width` or fabricating
        // a manual offset during concurrent target resizes.
        let mut recomputed_base: Option<OverlayBounds> = None;
        let (is_anchored_normal, width_changed, height_changed) = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
            let anchored_normal = guard.anchor.state.active && !guard.anchor.lookup_expanded;
            let h_changed = (guard.bounds.height - clamped.height).abs() >= 1.0;
            if anchored_normal && !manual_width_resize {
                if let Some(target_rect) = guard.anchor.last_target_rect {
                    let mut height_only = guard.bounds.clone();
                    height_only.height = clamped.height;
                    let (new_base, anchored_final) = anchor::compute_anchored_bounds(
                        target_rect,
                        &height_only,
                        anchor::AnchorLayoutOptions {
                            placement: guard.anchor.state.placement,
                            sync_width: guard.anchor.state.sync_width,
                            offset_x_logical: guard.anchor.state.offset_x,
                            offset_y_logical: guard.anchor.state.offset_y,
                        },
                        &monitors,
                        primary_idx,
                    );
                    clamped = anchored_final;
                    recomputed_base = Some(new_base);
                } else {
                    clamped.width = guard.bounds.width;
                    clamped.x = guard.bounds.x;
                }
                (true, false, h_changed)
            } else {
                let w_changed =
                    manual_width_resize && (guard.bounds.width - clamped.width).abs() >= 1.0;
                (anchored_normal, w_changed, h_changed)
            }
        };

        let _apply_guard = ApplyingBoundsGuard::enter(&self.inner);
        apply_bounds_to_window(&overlay, &clamped)?;
        let anchor_emit = if let Ok(mut guard) = self.inner.lock() {
            guard.bounds = clamped.clone();
            if is_anchored_normal && guard.anchor.state.active && !guard.anchor.lookup_expanded {
                if width_changed {
                    let flipped_sync = guard.anchor.state.sync_width;
                    guard.anchor.state.sync_width = false;
                    // Immediately update `last_base_bounds` and `offset_x/y` for the new width so
                    // mid-drag anchor safety ticks never yank the window horizontally.
                    if let Some(target_rect) = guard.anchor.last_target_rect {
                        let (new_base, ox, oy) = anchor::recompute_anchor_offset_for_bounds(
                            target_rect,
                            &clamped,
                            guard.anchor.state.placement,
                            false,
                            &monitors,
                            primary_idx,
                        );
                        guard.anchor.last_base_bounds = Some(new_base);
                        guard.anchor.state.offset_x = ox;
                        guard.anchor.state.offset_y = oy;
                    }
                    if flipped_sync {
                        Some(guard.anchor.bump_and_snapshot())
                    } else {
                        None
                    }
                } else {
                    if height_changed {
                        if let Some(new_base) = recomputed_base {
                            guard.anchor.last_base_bounds = Some(new_base);
                        }
                    }
                    None
                }
            } else {
                None
            }
        } else {
            None
        };
        drop(_apply_guard);
        if let Some(state) = anchor_emit {
            let _ = app.emit("overlay:anchor-state", &state);
        }
        Ok(clamped)
    }

    /// Notifies the anchor loop whether the dictionary lookup popover has temporarily expanded
    /// the overlay canvas. While expanded, anchor geometry updates pause so the popover stays
    /// stable; on collapse, `restore_height` is applied directly against the live target window
    /// (without pre-mutating `guard.bounds.height` so `SetWindowPos` always shrinks the window),
    /// and if unbound mid-lookup, restored free-mode bounds are kept intact.
    pub fn set_lookup_expanded(
        &self,
        app: &AppHandle,
        expanded: bool,
        restore_height: Option<f64>,
        expected_anchor_gen: Option<u64>,
    ) -> AppResult<OverlayBounds> {
        if expanded {
            let _op = self
                .window_op_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
            if let Some(expected_gen) = expected_anchor_gen {
                if guard.anchor.generation != expected_gen {
                    return Err(AppError::InvalidInput(
                        "stale overlay anchor generation".to_string(),
                    ));
                }
            }
            if !guard.anchor.lookup_expanded {
                guard.anchor.pre_lookup_bounds = Some(guard.bounds.clone());
            }
            guard.anchor.lookup_expanded = true;
            guard.anchor.lookup_expanded_gen = Some(guard.anchor.generation);
            return Ok(guard.bounds.clone());
        }

        // Collapse path: inspect live target first if still anchored, then apply under `window_op_lock`.
        let pre_target = {
            let guard = self
                .inner
                .lock()
                .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
            if let Some(expected_gen) = expected_anchor_gen {
                if guard.anchor.generation != expected_gen {
                    return Ok(guard.bounds.clone());
                }
            }
            if guard.anchor.state.active {
                guard
                    .anchor
                    .state
                    .hwnd
                    .map(|hwnd| (guard.anchor.generation, hwnd))
            } else {
                None
            }
        };

        let overlay = app.get_webview_window("overlay");
        let snap = match (pre_target, overlay.as_ref()) {
            (Some((_, hwnd)), Some(ov)) => {
                let ov_hwnd = overlay_hwnd_raw(ov).unwrap_or(0);
                Some(anchor::platform_anchor::inspect_target_window(hwnd, ov_hwnd))
            }
            _ => None,
        };

        let mut wake_anchor = false;
        let result_bounds = {
            let _op = self
                .window_op_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let (is_active, cur_gen, cur_bounds, state_snapshot, effective_restore) = {
                let mut guard = self
                    .inner
                    .lock()
                    .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
                if let Some(expected_gen) = expected_anchor_gen {
                    if guard.anchor.generation != expected_gen {
                        return Ok(guard.bounds.clone());
                    }
                }
                guard.anchor.lookup_expanded = false;
                guard.anchor.lookup_expanded_gen = None;
                let pre_lookup = guard.anchor.pre_lookup_bounds.take();
                let effective = restore_height
                    .or(guard.anchor.pending_restore_height)
                    .or_else(|| {
                        if guard.anchor.state.active {
                            pre_lookup.as_ref().map(|b| b.height)
                        } else {
                            None
                        }
                    })
                    .map(|h| h.clamp(MIN_OVERLAY_HEIGHT, MAX_OVERLAY_HEIGHT));
                (
                    guard.anchor.state.active,
                    guard.anchor.generation,
                    guard.bounds.clone(),
                    guard.anchor.state.clone(),
                    effective,
                )
            };

            if is_active {
                wake_anchor = true;
                if let (Some(ov), Some(s)) = (overlay.as_ref(), snap.as_ref()) {
                    if pre_target.is_some_and(|(g, _)| g == cur_gen)
                        && s.exists
                        && s.visible
                        && !s.minimized
                        && !s.cloaked
                        && !s.rect.is_empty()
                    {
                        let mut desired_overlay = cur_bounds.clone();
                        if let Some(h) = effective_restore {
                            desired_overlay.height = h;
                        }
                        let (monitors, primary_idx) = collect_monitors(ov);
                        let (base_bounds, final_bounds) = anchor::compute_anchored_bounds(
                            s.rect,
                            &desired_overlay,
                            anchor::AnchorLayoutOptions {
                                placement: state_snapshot.placement,
                                sync_width: state_snapshot.sync_width,
                                offset_x_logical: state_snapshot.offset_x,
                                offset_y_logical: state_snapshot.offset_y,
                            },
                            &monitors,
                            primary_idx,
                        );
                        if !bounds_effectively_equal(&final_bounds, &cur_bounds)
                            || live_rect_mismatch(ov, &final_bounds)
                        {
                            let _apply_guard = ApplyingBoundsGuard::enter(&self.inner);
                            apply_bounds_to_window_z(
                                ov,
                                &final_bounds,
                                s.is_topmost || s.above_overlay,
                            )?;
                            if let Ok(mut guard) = self.inner.lock() {
                                if guard.anchor.generation == cur_gen {
                                    guard.bounds = final_bounds.clone();
                                    guard.anchor.last_target_rect = Some(s.rect);
                                    guard.anchor.last_base_bounds = Some(base_bounds);
                                    guard.anchor.pending_restore_height = None;
                                }
                            }
                            final_bounds
                        } else {
                            if let Ok(mut guard) = self.inner.lock() {
                                if guard.anchor.generation == cur_gen {
                                    guard.anchor.pending_restore_height = None;
                                }
                            }
                            cur_bounds
                        }
                    } else {
                        // Target is currently minimized/hidden/cloaked: retain `effective_restore`
                        // so the next visible reconcile shrinks height cleanly on restore.
                        if let Ok(mut guard) = self.inner.lock() {
                            if guard.anchor.generation == cur_gen {
                                guard.anchor.pending_restore_height = effective_restore;
                            }
                        }
                        cur_bounds
                    }
                } else {
                    if let Ok(mut guard) = self.inner.lock() {
                        if guard.anchor.generation == cur_gen {
                            guard.anchor.pending_restore_height = effective_restore;
                        }
                    }
                    cur_bounds
                }
            } else {
                // Free-mode collapse (same generation): shrink height in-place if needed.
                if let (Some(ov), Some(target_h)) = (overlay.as_ref(), effective_restore) {
                    if (cur_bounds.height - target_h).abs() >= 1.0 {
                        let (monitors, primary_idx) = collect_monitors(ov);
                        let mut next = cur_bounds.clone();
                        next.height = target_h;
                        let clamped = clamp_bounds_to_monitors(&next, &monitors, primary_idx);
                        let _apply_guard = ApplyingBoundsGuard::enter(&self.inner);
                        if apply_bounds_to_window(ov, &clamped).is_ok() {
                            if let Ok(mut guard) = self.inner.lock() {
                                guard.bounds = clamped.clone();
                            }
                            clamped
                        } else {
                            cur_bounds
                        }
                    } else {
                        cur_bounds
                    }
                } else {
                    cur_bounds
                }
            }
        };

        if wake_anchor {
            self.anchor_wake.notify_one();
        }
        Ok(result_bounds)
    }

    /// Clamps, applies if needed, and persists overlay bounds to SQLite `app_meta`.
    /// When anchored to an external window, manual width resizing updates in-memory anchor state
    /// (switching `sync_width` to manual and updating relative drag offsets) without overwriting
    /// persisted free-mode bounds.
    pub fn save_bounds(
        &self,
        app: &AppHandle,
        bounds: OverlayBounds,
        manual_width_resize: bool,
        expected_anchor_gen: Option<u64>,
    ) -> AppResult<OverlayBounds> {
        let (clamped, seq, anchored_state_to_emit) = {
            let _op = self
                .window_op_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(expected_gen) = expected_anchor_gen {
                let guard = self
                    .inner
                    .lock()
                    .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
                if guard.anchor.generation != expected_gen {
                    return Ok(guard.bounds.clone());
                }
            }
            if let Some(overlay) = app.get_webview_window("overlay") {
                let (monitors, primary_idx) = collect_monitors(&overlay);
                let next = clamp_bounds_to_monitors(&bounds, &monitors, primary_idx);
                let should_apply = self
                    .inner
                    .lock()
                    .map(|g| !bounds_effectively_equal(&g.bounds, &next) || live_rect_mismatch(&overlay, &next))
                    .unwrap_or(true);

                let _apply_guard = ApplyingBoundsGuard::enter(&self.inner);
                if should_apply {
                    apply_bounds_to_window(&overlay, &next)?;
                }
                let (seq, anchor_emit) = if let Ok(mut guard) = self.inner.lock() {
                    let width_changed =
                        manual_width_resize || (guard.bounds.width - next.width).abs() >= 1.0;
                    guard.bounds = next.clone();
                    if guard.anchor.state.active {
                        if width_changed {
                            guard.anchor.state.sync_width = false;
                        }
                        if let Some(target_rect) = guard.anchor.last_target_rect {
                            let (new_base, ox, oy) = anchor::recompute_anchor_offset_for_bounds(
                                target_rect,
                                &guard.bounds,
                                guard.anchor.state.placement,
                                guard.anchor.state.sync_width,
                                &monitors,
                                primary_idx,
                            );
                            guard.anchor.last_base_bounds = Some(new_base);
                            guard.anchor.state.offset_x = ox;
                            guard.anchor.state.offset_y = oy;
                        } else if let Some((bx, by, bs)) = guard
                            .anchor
                            .last_base_bounds
                            .as_ref()
                            .map(|b| (b.x, b.y, b.scale_factor.max(0.5)))
                        {
                            guard.anchor.state.offset_x = f64::from(guard.bounds.x - bx) / bs;
                            guard.anchor.state.offset_y = f64::from(guard.bounds.y - by) / bs;
                        }
                        (None, Some(guard.anchor.bump_and_snapshot()))
                    } else {
                        guard.bounds_dirty = true;
                        guard.pending_free_bounds = Some(next.clone());
                        guard.persist_seq = guard.persist_seq.wrapping_add(1);
                        (Some(guard.persist_seq), None)
                    }
                } else {
                    (None, None)
                };
                (next, seq, anchor_emit)
            } else {
                let next = clamp_bounds_to_monitors(&bounds, &[], 0);
                let (seq, anchor_emit) = if let Ok(mut guard) = self.inner.lock() {
                    let width_changed =
                        manual_width_resize || (guard.bounds.width - next.width).abs() >= 1.0;
                    guard.bounds = next.clone();
                    if guard.anchor.state.active {
                        if width_changed {
                            guard.anchor.state.sync_width = false;
                        }
                        (None, Some(guard.anchor.bump_and_snapshot()))
                    } else {
                        guard.bounds_dirty = true;
                        guard.pending_free_bounds = Some(next.clone());
                        guard.persist_seq = guard.persist_seq.wrapping_add(1);
                        (Some(guard.persist_seq), None)
                    }
                } else {
                    (None, None)
                };
                (next, seq, anchor_emit)
            }
        };

        if let Some(anchor_state) = anchored_state_to_emit {
            let _ = app.emit("overlay:anchor-state", &anchor_state);
            return Ok(clamped);
        }

        if let Some(seq) = seq {
            let _db_guard = self
                .bounds_db_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let still_current = self
                .inner
                .lock()
                .map(|g| g.bounds_dirty && g.persist_seq == seq && !g.shutdown)
                .unwrap_or(false);
            if still_current {
                save_bounds_to_db(&self.db, &clamped)?;
                if let Ok(mut guard) = self.inner.lock() {
                    if guard.persist_seq == seq {
                        guard.bounds_dirty = false;
                        guard.pending_free_bounds = None;
                    }
                }
            }
        }
        Ok(clamped)
    }

    /// Tracks native window moves/resizes (e.g., `startDragging()` or monitor DPI changes)
    /// and schedules a debounced SQLite persist.
    pub fn on_window_moved_or_resized(self: &Arc<Self>, window: &WebviewWindow) {
        // Record anchor generation & mode BEFORE reading native geometry so a sample taken
        // across an anchor bind/unbind transition can never be misclassified as free bounds.
        let (pre_gen, pre_active) = {
            let Ok(guard) = self.inner.lock() else {
                return;
            };
            if !guard.initialized
                || guard.applying_bounds_count > 0
                || !guard.visible
                || guard.auto_hidden_by_anchor
                || guard.anchor.lookup_expanded
            {
                return;
            }
            (guard.anchor.generation, guard.anchor.state.active)
        };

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

        let in_user_move_size = platform::is_window_in_move_size(window);
        let (seq, anchored_state_to_emit) = {
            let Ok(mut guard) = self.inner.lock() else {
                return;
            };
            if !guard.initialized
                || guard.applying_bounds_count > 0
                || !guard.visible
                || guard.auto_hidden_by_anchor
                || guard.anchor.lookup_expanded
                || guard.anchor.generation != pre_gen
                || guard.anchor.state.active != pre_active
            {
                return;
            }
            if bounds_effectively_equal(&guard.bounds, &next_bounds) {
                return;
            }
            // In anchored mode, ignore delayed `WindowEvent::Moved` / `ScaleFactorChanged` echoes
            // triggered by our own cross-thread `SetWindowPos` (e.g. target crossing DPI monitors)
            // when the overlay itself is not in a user modal drag loop.
            if guard.anchor.state.active
                && !in_user_move_size
                && guard
                    .last_programmatic_apply_at
                    .is_some_and(|t| t.elapsed() < PROGRAMMATIC_MOVE_ECHO_WINDOW)
            {
                return;
            }
            guard.bounds = next_bounds.clone();
            if guard.anchor.state.active {
                // While anchored, manual dragging adjusts the relative logical offset from the
                // target window instead of overwriting free-mode persisted bounds.
                if let Some((bx, by, bs)) = guard
                    .anchor
                    .last_base_bounds
                    .as_ref()
                    .map(|b| (b.x, b.y, b.scale_factor.max(0.5)))
                {
                    guard.anchor.state.offset_x = f64::from(guard.bounds.x - bx) / bs;
                    guard.anchor.state.offset_y = f64::from(guard.bounds.y - by) / bs;
                }
                (None, Some(guard.anchor.bump_and_snapshot()))
            } else {
                guard.bounds_dirty = true;
                guard.pending_free_bounds = Some(next_bounds);
                guard.persist_seq = guard.persist_seq.wrapping_add(1);
                (Some(guard.persist_seq), None)
            }
        };

        if let Some(anchor_state) = anchored_state_to_emit {
            let _ = window.app_handle().emit("overlay:anchor-state", &anchor_state);
            return;
        }
        let Some(seq) = seq else {
            return;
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
                    // Always flush the captured free-mode snapshot, never anchored `guard.bounds`.
                    let Some(free_snapshot) = guard.pending_free_bounds.clone() else {
                        return;
                    };
                    free_snapshot
                };
                if save_bounds_to_db(&manager.db, &snapshot).is_ok() {
                    if let Ok(mut guard) = manager.inner.lock() {
                        if guard.persist_seq == seq {
                            guard.bounds_dirty = false;
                            guard.pending_free_bounds = None;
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
                guard.pending_free_bounds.take().or_else(|| {
                    if guard.anchor.state.active {
                        guard.anchor.free_bounds_backup.clone()
                    } else {
                        Some(guard.bounds.clone())
                    }
                })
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

        // Stop WinEventHook watcher and wake anchor/shortcut/hit-test loops cleanly.
        if let Ok(mut watcher) = self.anchor_watcher.lock() {
            if let Some(w) = watcher.take() {
                w.stop();
            }
        }
        let _ = self.shortcut_tx.send(ShortcutSyncMsg::Shutdown);
        self.anchor_wake.notify_one();
        self.wake.notify_one();
    }

    pub fn list_anchor_windows(&self) -> Vec<OverlayAnchorCandidate> {
        anchor::platform_anchor::list_anchor_candidates()
    }

    pub fn get_anchor_state(&self) -> OverlayAnchorState {
        self.inner
            .lock()
            .map(|g| g.anchor.state.clone())
            .unwrap_or_default()
    }

    /// Binds the floating overlay to track an external window (or native PiP mini-window),
    /// or unbinds when `request` is `None`.
    pub fn set_anchor(
        &self,
        app: &AppHandle,
        request: Option<OverlayAnchorRequest>,
    ) -> AppResult<OverlayAnchorState> {
        let _bind_guard = self
            .anchor_bind_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        let Some(req) = request else {
            let next_state = {
                let _op = self
                    .window_op_lock
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                let (was_auto_hidden, user_visible, backup_opt) = {
                    let guard = self
                        .inner
                        .lock()
                        .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
                    (
                        guard.auto_hidden_by_anchor,
                        guard.visible,
                        guard.anchor.free_bounds_backup.clone(),
                    )
                };

                // Perform native restore FIRST; fail explicitly if restore is required but the
                // overlay window is unavailable so backup & anchor state are never silently dropped.
                let need_restore_bounds = backup_opt.is_some();
                let need_restore_show = was_auto_hidden && user_visible;
                let mut restored_bounds: Option<OverlayBounds> = None;
                if let Some(overlay) = app.get_webview_window("overlay") {
                    if let Some(bounds) = backup_opt {
                        let (monitors, primary_idx) = collect_monitors(&overlay);
                        let clamped = clamp_bounds_to_monitors(&bounds, &monitors, primary_idx);
                        let _apply_guard = ApplyingBoundsGuard::enter(&self.inner);
                        apply_bounds_to_window(&overlay, &clamped)?;
                        restored_bounds = Some(clamped);
                    }
                    if need_restore_show {
                        let _ = overlay.set_ignore_cursor_events(true);
                        overlay.show()?;
                        let _ = platform::assert_window_topmost(&overlay);
                    }
                } else if need_restore_bounds || need_restore_show {
                    return Err(AppError::NotFound("overlay window".to_string()));
                }

                let state = {
                    let mut guard = self
                        .inner
                        .lock()
                        .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
                    if let Some(bounds) = restored_bounds {
                        guard.bounds = bounds;
                    }
                    guard.auto_hidden_by_anchor = false;
                    guard.anchor.generation = guard.anchor.generation.wrapping_add(1);
                    guard.anchor.lookup_expanded = false;
                    guard.anchor.lookup_expanded_gen = None;
                    guard.anchor.pre_lookup_bounds = None;
                    guard.anchor.pending_restore_height = None;
                    guard.anchor.last_target_rect = None;
                    guard.anchor.last_base_bounds = None;
                    guard.anchor.free_bounds_backup = None;
                    guard.anchor.state = OverlayAnchorState::default();
                    guard.anchor.bump_and_snapshot()
                };
                if was_auto_hidden && user_visible {
                    self.wake.notify_one();
                }
                state
            };

            if let Ok(mut watcher) = self.anchor_watcher.lock() {
                if let Some(prev) = watcher.take() {
                    prev.stop();
                }
            }

            let _ = app.emit("overlay:anchor-state", &next_state);
            info!("Unbound overlay window anchor");
            return Ok(next_state);
        };

        // Validate the target BEFORE stopping any existing anchor watcher so a failed switch
        // never breaks the currently active anchor.
        let overlay_hwnd = app
            .get_webview_window("overlay")
            .and_then(|ov| overlay_hwnd_raw(&ov))
            .unwrap_or(0);
        let snap = anchor::platform_anchor::inspect_target_window(req.hwnd, overlay_hwnd);
        if !snap.exists {
            return Err(AppError::NotFound(
                "目标窗口已关闭或不存在，请刷新窗口列表后重试".to_string(),
            ));
        }
        if let Some(expected_pid) = req.expected_pid {
            if expected_pid != 0 && snap.pid != expected_pid {
                return Err(AppError::NotFound(
                    "目标窗口已变更或关闭，请刷新窗口列表后重试".to_string(),
                ));
            }
        }

        let width_logical = f64::from(snap.rect.width()) / snap.scale_factor.max(0.5);
        let height_logical = f64::from(snap.rect.height()) / snap.scale_factor.max(0.5);
        let is_pip = anchor::is_pip_like_window(
            &snap.title,
            width_logical,
            height_logical,
            snap.is_topmost,
        );
        let placement = req.placement.unwrap_or(if is_pip {
            AnchorPlacement::BottomOutside
        } else {
            AnchorPlacement::BottomInside
        });

        // Commit the new anchor generation UNDER `window_op_lock` (lock order:
        // `anchor_bind_lock` -> `window_op_lock` -> `inner`) so no in-flight old-generation
        // `reconcile_anchor_impl` can call `hide()` after the new generation takes over.
        let new_gen = {
            let _op = self
                .window_op_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
            let was_lookup_expanded = guard.anchor.lookup_expanded;
            let pre_lookup = guard.anchor.pre_lookup_bounds.take();
            if !guard.anchor.state.active {
                // If binding while free-mode lookup popover temporarily expanded the canvas,
                // preserve the exact pre-lookup free bounds so unbind restores cleanly.
                let free_snapshot = if was_lookup_expanded {
                    pre_lookup.clone().unwrap_or_else(|| guard.bounds.clone())
                } else {
                    guard.bounds.clone()
                };
                guard.anchor.free_bounds_backup = Some(free_snapshot);
            }
            if was_lookup_expanded {
                if let Some(pre) = pre_lookup {
                    guard.bounds.height = pre.height.clamp(MIN_OVERLAY_HEIGHT, MAX_OVERLAY_HEIGHT);
                }
            }
            guard.anchor.generation = guard.anchor.generation.wrapping_add(1);
            let gen_id = guard.anchor.generation;
            guard.anchor.lookup_expanded = false;
            guard.anchor.lookup_expanded_gen = None;
            guard.anchor.pending_restore_height = None;
            guard.anchor.last_target_rect = None;
            guard.anchor.last_base_bounds = None;
            guard.anchor.state = OverlayAnchorState {
                state_rev: guard.anchor.state_rev,
                generation: gen_id,
                active: true,
                status: AnchorRuntimeStatus::Following,
                hwnd: Some(req.hwnd),
                pid: Some(snap.pid),
                process_name: if snap.process_name.is_empty() {
                    None
                } else {
                    Some(snap.process_name.clone())
                },
                title: if snap.title.is_empty() {
                    None
                } else {
                    Some(snap.title.clone())
                },
                is_pip,
                placement,
                sync_width: req.sync_width,
                hide_when_occluded: req.hide_when_occluded,
                offset_x: 0.0,
                offset_y: 0.0,
                auto_hidden: guard.auto_hidden_by_anchor,
            };
            let _ = guard.anchor.bump_and_snapshot();
            gen_id
        };

        // Replace previous watcher strictly after committing `new_gen`.
        if let Ok(mut slot) = self.anchor_watcher.lock() {
            if let Some(prev) = slot.take() {
                prev.stop();
            }
            *slot = Some(anchor::platform_anchor::WinEventWatcher::start(
                new_gen,
                req.hwnd,
                snap.pid,
                Arc::clone(&self.anchor_wake),
            ));
        }

        // Perform one immediate synchronous reconciliation so the overlay snaps right away.
        self.reconcile_anchor_once(app);
        self.anchor_wake.notify_one();

        let latest = self.get_anchor_state();
        let _ = app.emit("overlay:anchor-state", &latest);
        info!(
            generation = new_gen,
            hwnd = req.hwnd,
            pid = snap.pid,
            is_pip,
            ?placement,
            "Bound overlay anchor to external window"
        );
        Ok(latest)
    }

    pub fn update_anchor_options(
        &self,
        app: &AppHandle,
        patch: OverlayAnchorOptionsPatch,
    ) -> AppResult<OverlayAnchorState> {
        let updated = {
            let mut guard = self
                .inner
                .lock()
                .map_err(|_| AppError::Internal("overlay lock poisoned".to_string()))?;
            if let Some(placement) = patch.placement {
                guard.anchor.state.placement = placement;
            }
            if let Some(sync_width) = patch.sync_width {
                guard.anchor.state.sync_width = sync_width;
            }
            if let Some(hide_when_occluded) = patch.hide_when_occluded {
                guard.anchor.state.hide_when_occluded = hide_when_occluded;
            }
            if patch.reset_offset {
                guard.anchor.state.offset_x = 0.0;
                guard.anchor.state.offset_y = 0.0;
            }
            guard.anchor.bump_and_snapshot()
        };

        if updated.active {
            self.reconcile_anchor_once(app);
            self.anchor_wake.notify_one();
        }
        let latest = self.get_anchor_state();
        let _ = app.emit("overlay:anchor-state", &latest);
        Ok(latest)
    }

    async fn run_anchor_loop(&self, app: AppHandle) {
        loop {
            let (active, shutdown) = self
                .inner
                .lock()
                .map(|g| (g.anchor.state.active, g.shutdown))
                .unwrap_or((false, true));
            if shutdown {
                break;
            }
            if !active {
                self.anchor_wake.notified().await;
                continue;
            }

            tokio::select! {
                biased;
                _ = self.anchor_wake.notified() => {
                    // Brief coalesce window to collapse rapid 120Hz drag bursts into smooth ~60Hz updates.
                    tokio::time::sleep(ANCHOR_COALESCE_DELAY).await;
                }
                _ = tokio::time::sleep(ANCHOR_SAFETY_TICK) => {}
            }

            let still_active = self
                .inner
                .lock()
                .map(|g| g.anchor.state.active && !g.shutdown)
                .unwrap_or(false);
            if !still_active {
                continue;
            }

            let app_clone = app.clone();
            let window_op_lock = Arc::clone(&self.window_op_lock);
            let inner = Arc::clone(&self.inner);
            let wake = Arc::clone(&self.wake);
            let _ = tauri::async_runtime::spawn_blocking(move || {
                reconcile_anchor_impl(&app_clone, &window_op_lock, &inner, &wake)
            })
            .await
            .map(|closed_gen| {
                if let Some(gen_id) = closed_gen {
                    self.stop_watcher_if_generation(gen_id);
                }
            });
        }
    }

    fn stop_watcher_if_generation(&self, expected_gen: u64) {
        if let Ok(mut slot) = self.anchor_watcher.lock() {
            if slot.as_ref().is_some_and(|w| w.generation() == expected_gen) {
                if let Some(w) = slot.take() {
                    w.stop();
                }
            }
        }
    }

    fn reconcile_anchor_once(&self, app: &AppHandle) {
        if let Some(closed_gen) =
            reconcile_anchor_impl(app, &self.window_op_lock, &self.inner, &self.wake)
        {
            self.stop_watcher_if_generation(closed_gen);
        }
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
                .map(|g| {
                    (
                        g.visible && !g.auto_hidden_by_anchor && !g.locked && !g.shutdown,
                        g.shutdown,
                        g.hover_epoch,
                    )
                })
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
                    guard.visible
                        && !guard.auto_hidden_by_anchor
                        && !guard.locked
                        && !guard.shutdown,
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
            let prev_sm = sm.clone();
            if let Some(next_hovered) = sm.update(is_hit, button_down, Instant::now()) {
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
                            || guard.auto_hidden_by_anchor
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
                    HoverApplyOutcome::Applied => {}
                    HoverApplyOutcome::Stale => {
                        let _ = sm.reset();
                    }
                    HoverApplyOutcome::Retry => {
                        // Roll back only the failed transition so the next 33ms tick retries the OS call.
                        sm = prev_sm;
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

fn overlay_hwnd_raw(window: &WebviewWindow) -> Option<u64> {
    #[cfg(target_os = "windows")]
    {
        window.hwnd().ok().map(|h| h.0 as usize as u64)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = window;
        None
    }
}

/// Reconciles the anchored overlay's visibility, bounds, DPI scaling, and Z-order against
/// the target external window. Returns `Some(closed_generation)` if the target closed (or
/// its HWND was recycled by a different PID) and the matching watcher should be stopped.
fn reconcile_anchor_impl(
    app: &AppHandle,
    window_op_lock: &Arc<Mutex<()>>,
    inner: &Arc<Mutex<OverlayInner>>,
    hit_wake: &Arc<Notify>,
) -> Option<u64> {
    let overlay = app.get_webview_window("overlay")?;

    // Read only the binding identity before inspecting the external HWND outside locks.
    let (anchor_gen, target_hwnd) = {
        let Ok(guard) = inner.lock() else {
            return None;
        };
        if !guard.anchor.state.active || guard.shutdown {
            return None;
        }
        let hwnd = guard.anchor.state.hwnd?;
        (guard.anchor.generation, hwnd)
    };

    let overlay_hwnd = overlay_hwnd_raw(&overlay).unwrap_or(0);
    let snap = anchor::platform_anchor::inspect_target_window(target_hwnd, overlay_hwnd);

    let _op = window_op_lock.lock().unwrap_or_else(|e| e.into_inner());

    // Re-read authoritative state AFTER acquiring `window_op_lock` and verify generation
    // so concurrent manual hide/unbind/rebind calls are never reverted by a stale snapshot.
    let (
        prev_state,
        user_visible,
        prev_auto_hidden,
        cur_bounds,
        lookup_expanded,
        pending_restore_height,
        expected_pid,
    ) = {
        let Ok(guard) = inner.lock() else {
            return None;
        };
        if guard.shutdown
            || !guard.anchor.state.active
            || guard.anchor.generation != anchor_gen
            || guard.anchor.state.hwnd != Some(target_hwnd)
        {
            return None;
        }
        (
            guard.anchor.state.clone(),
            guard.visible,
            guard.auto_hidden_by_anchor,
            guard.bounds.clone(),
            guard.anchor.lookup_expanded,
            guard.anchor.pending_restore_height,
            guard.anchor.state.pid.unwrap_or(0),
        )
    };

    // Target window closed or HWND recycled by another process: restore free bounds and
    // visibility first; only finalize release once native restore calls succeed (otherwise
    // return `None` so the safety tick retries cleanly).
    let pid_recycled = snap.exists && expected_pid != 0 && snap.pid != expected_pid;
    if !snap.exists || pid_recycled {
        let (backup_opt, need_show) = {
            let Ok(guard) = inner.lock() else {
                return Some(anchor_gen);
            };
            if guard.anchor.generation != anchor_gen || !guard.anchor.state.active {
                return None;
            }
            (
                guard.anchor.free_bounds_backup.clone(),
                guard.auto_hidden_by_anchor && guard.visible,
            )
        };

        let mut bounds_restored_ok = true;
        let mut applied_backup: Option<OverlayBounds> = None;
        if let Some(bounds) = backup_opt {
            let (monitors, primary_idx) = collect_monitors(&overlay);
            let clamped = clamp_bounds_to_monitors(&bounds, &monitors, primary_idx);
            let _apply_guard = ApplyingBoundsGuard::enter(inner);
            if apply_bounds_to_window(&overlay, &clamped).is_ok() {
                applied_backup = Some(clamped);
            } else {
                bounds_restored_ok = false;
                debug!(hwnd = target_hwnd, "Failed to restore free bounds on target close; will retry");
            }
        }

        let mut show_restored_ok = true;
        if need_show {
            let _ = overlay.set_ignore_cursor_events(true);
            if overlay.show().is_ok() {
                let _ = platform::assert_window_topmost(&overlay);
            } else {
                show_restored_ok = false;
                debug!(hwnd = target_hwnd, "Failed to show overlay on target close; will retry");
            }
        }

        let (fully_done, emitted_state) = {
            let Ok(mut guard) = inner.lock() else {
                return Some(anchor_gen);
            };
            if guard.anchor.generation != anchor_gen || !guard.anchor.state.active {
                return None;
            }
            if let Some(clamped) = applied_backup {
                guard.bounds = clamped;
                guard.anchor.free_bounds_backup = None;
            }
            if need_show && show_restored_ok {
                guard.auto_hidden_by_anchor = false;
                guard.anchor.state.auto_hidden = false;
            }

            if bounds_restored_ok && show_restored_ok {
                guard.auto_hidden_by_anchor = false;
                guard.anchor.generation = guard.anchor.generation.wrapping_add(1);
                guard.anchor.lookup_expanded = false;
                guard.anchor.lookup_expanded_gen = None;
                guard.anchor.pre_lookup_bounds = None;
                guard.anchor.pending_restore_height = None;
                guard.anchor.last_target_rect = None;
                guard.anchor.last_base_bounds = None;
                guard.anchor.free_bounds_backup = None;
                let closed_title = guard.anchor.state.title.clone();
                let closed_proc = guard.anchor.state.process_name.clone();
                guard.anchor.state = OverlayAnchorState {
                    status: AnchorRuntimeStatus::TargetClosed,
                    title: closed_title,
                    process_name: closed_proc,
                    ..OverlayAnchorState::default()
                };
                (true, Some(guard.anchor.bump_and_snapshot()))
            } else {
                (false, None)
            }
        };

        if need_show && show_restored_ok {
            hit_wake.notify_one();
        }
        if let Some(state) = emitted_state {
            let _ = app.emit("overlay:anchor-state", &state);
            info!(
                hwnd = target_hwnd,
                pid_recycled,
                "Anchored target window closed; released anchor"
            );
        }
        return if fully_done { Some(anchor_gen) } else { None };
    }

    let hide_when_occluded = prev_state.hide_when_occluded;
    let next_status = if !snap.visible || snap.cloaked {
        AnchorRuntimeStatus::TargetHidden
    } else if snap.minimized {
        AnchorRuntimeStatus::TargetMinimized
    } else if hide_when_occluded {
        let occluded = if prev_state.status == AnchorRuntimeStatus::TargetOccluded {
            snap.visible_ratio < anchor::OCCLUSION_SHOW_VISIBLE_RATIO
        } else {
            snap.visible_ratio < anchor::OCCLUSION_HIDE_VISIBLE_RATIO
        };
        if occluded {
            AnchorRuntimeStatus::TargetOccluded
        } else {
            AnchorRuntimeStatus::Following
        }
    } else {
        AnchorRuntimeStatus::Following
    };

    // Minimized / hidden / cloaked targets ALWAYS auto-hide regardless of `hide_when_occluded`;
    // `hide_when_occluded` strictly controls whether occlusion hides the overlay.
    let should_auto_hide = user_visible
        && (matches!(
            next_status,
            AnchorRuntimeStatus::TargetHidden | AnchorRuntimeStatus::TargetMinimized
        ) || (hide_when_occluded && next_status == AnchorRuntimeStatus::TargetOccluded));

    let mut did_hide = false;
    let mut did_show = false;

    if should_auto_hide && !prev_auto_hidden {
        if overlay.hide().is_ok() {
            let _ = overlay.set_ignore_cursor_events(true);
            did_hide = true;
        } else {
            debug!(hwnd = target_hwnd, "overlay.hide() failed during anchor auto-hide; will retry");
        }
    } else if !should_auto_hide && !snap.rect.is_empty() {
        let need_topmost =
            user_visible && (snap.is_topmost || snap.above_overlay || prev_auto_hidden);

        if !lookup_expanded && !platform::is_window_in_move_size(&overlay) {
            let (monitors, primary_idx) = collect_monitors(&overlay);
            let mut desired_overlay = cur_bounds.clone();
            if let Some(h) = pending_restore_height {
                desired_overlay.height = h.clamp(MIN_OVERLAY_HEIGHT, MAX_OVERLAY_HEIGHT);
            }
            let (base_bounds, final_bounds) = anchor::compute_anchored_bounds(
                snap.rect,
                &desired_overlay,
                anchor::AnchorLayoutOptions {
                    placement: prev_state.placement,
                    sync_width: prev_state.sync_width,
                    offset_x_logical: prev_state.offset_x,
                    offset_y_logical: prev_state.offset_y,
                },
                &monitors,
                primary_idx,
            );

            let bounds_changed = !bounds_effectively_equal(&final_bounds, &cur_bounds)
                || live_rect_mismatch(&overlay, &final_bounds);
            if bounds_changed || (user_visible && snap.above_overlay) {
                let _apply_guard = ApplyingBoundsGuard::enter(inner);
                if apply_bounds_to_window_z(&overlay, &final_bounds, need_topmost).is_ok() {
                    if let Ok(mut guard) = inner.lock() {
                        if guard.anchor.generation == anchor_gen {
                            guard.bounds = final_bounds;
                            guard.anchor.last_target_rect = Some(snap.rect);
                            guard.anchor.last_base_bounds = Some(base_bounds);
                            guard.anchor.pending_restore_height = None;
                        }
                    }
                } else {
                    debug!(
                        hwnd = target_hwnd,
                        "apply_bounds_to_window_z failed during anchor follow; will retry"
                    );
                }
            } else if let Ok(mut guard) = inner.lock() {
                if guard.anchor.generation == anchor_gen {
                    guard.anchor.last_target_rect = Some(snap.rect);
                    guard.anchor.last_base_bounds = Some(base_bounds);
                    guard.anchor.pending_restore_height = None;
                }
            }
        }

        if prev_auto_hidden && user_visible {
            let _ = overlay.set_ignore_cursor_events(true);
            if overlay.show().is_ok() {
                if need_topmost {
                    let _ = platform::assert_window_topmost(&overlay);
                }
                did_show = true;
            } else {
                debug!(
                    hwnd = target_hwnd,
                    "overlay.show() failed during anchor restore; will retry"
                );
            }
        }
    }

    let (state_changed, emitted_state, hover_cleared) = {
        let Ok(mut guard) = inner.lock() else {
            return None;
        };
        if guard.anchor.generation != anchor_gen || !guard.anchor.state.active {
            return None;
        }
        let mut hover_cleared = false;
        if did_hide {
            guard.auto_hidden_by_anchor = true;
            if guard.anchor.lookup_expanded {
                guard.anchor.lookup_expanded = false;
                guard.anchor.lookup_expanded_gen = None;
                if let Some(pre) = guard.anchor.pre_lookup_bounds.take() {
                    guard.anchor.pending_restore_height.get_or_insert(pre.height);
                }
            }
            if guard.hovered {
                guard.hovered = false;
                hover_cleared = true;
            }
            guard.hover_epoch = guard.hover_epoch.wrapping_add(1);
        } else if did_show {
            guard.auto_hidden_by_anchor = false;
            guard.hover_epoch = guard.hover_epoch.wrapping_add(1);
        }

        guard.anchor.state.status = next_status;
        guard.anchor.state.auto_hidden = guard.auto_hidden_by_anchor;
        if !snap.title.is_empty() {
            guard.anchor.state.title = Some(snap.title);
        }
        let changed = !guard.anchor.state.same_payload(&prev_state);
        let emitted = if changed {
            guard.anchor.bump_and_snapshot()
        } else {
            guard.anchor.state.clone()
        };
        (changed, emitted, hover_cleared)
    };

    if did_hide || did_show {
        hit_wake.notify_one();
    }
    if hover_cleared {
        let _ = app.emit("overlay:hover-state", OverlayHoverEvent { hovered: false });
    }
    if state_changed {
        let _ = app.emit("overlay:anchor-state", &emitted_state);
    }
    None
}

/// Physical-pixel equality check so fractional DPI round-trips (e.g. 175%: `246.0` logical <->
/// `431px` <-> `246.285714...`) never register as spurious moves/resizes.
fn bounds_effectively_equal(a: &OverlayBounds, b: &OverlayBounds) -> bool {
    if a.x != b.x || a.y != b.y {
        return false;
    }
    if (a.scale_factor - b.scale_factor).abs() >= 0.01 {
        return false;
    }
    let sa = if a.scale_factor.is_finite() && a.scale_factor >= 0.5 {
        a.scale_factor
    } else {
        1.0
    };
    let sb = if b.scale_factor.is_finite() && b.scale_factor >= 0.5 {
        b.scale_factor
    } else {
        1.0
    };
    let aw = (a.width * sa).round() as i32;
    let bw = (b.width * sb).round() as i32;
    let ah = (a.height * sa).round() as i32;
    let bh = (b.height * sb).round() as i32;
    aw == bw && ah == bh
}

fn live_rect_mismatch(window: &WebviewWindow, desired: &OverlayBounds) -> bool {
    let scale = if desired.scale_factor.is_finite() && desired.scale_factor >= 0.5 {
        desired.scale_factor
    } else {
        window.scale_factor().unwrap_or(1.0)
    };
    let width_phys = (desired.width * scale).round() as i32;
    let height_phys = (desired.height * scale).round() as i32;
    match (window.inner_position(), window.inner_size()) {
        (Ok(pos), Ok(size)) => {
            pos.x != desired.x
                || pos.y != desired.y
                || size.width as i32 != width_phys
                || size.height as i32 != height_phys
        }
        _ => false,
    }
}

fn apply_bounds_to_window_z(
    window: &WebviewWindow,
    bounds: &OverlayBounds,
    assert_topmost: bool,
) -> AppResult<()> {
    let scale = if bounds.scale_factor.is_finite() && bounds.scale_factor >= 0.5 {
        bounds.scale_factor
    } else {
        window.scale_factor().unwrap_or(1.0)
    };
    let width_phys = (bounds.width * scale).round() as i32;
    let height_phys = (bounds.height * scale).round() as i32;
    platform::set_window_bounds_atomic_z(
        window,
        bounds.x,
        bounds.y,
        width_phys,
        height_phys,
        assert_topmost,
    )?;

    // When crossing monitors with different DPI scales, Win32 delivers `WM_DPICHANGED` inside
    // `SetWindowPos`, which lets Tao's handler override the rect with the OS-suggested rect.
    // Re-apply once immediately if the live physical rect differs (now on the target monitor,
    // so no second `WM_DPICHANGED` fires).
    #[cfg(target_os = "windows")]
    {
        if live_rect_mismatch(window, bounds) {
            let _ = platform::set_window_bounds_atomic_z(
                window,
                bounds.x,
                bounds.y,
                width_phys,
                height_phys,
                assert_topmost,
            );
        }
    }
    Ok(())
}

fn apply_bounds_to_window(window: &WebviewWindow, bounds: &OverlayBounds) -> AppResult<()> {
    apply_bounds_to_window_z(window, bounds, false)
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

    #[test]
    fn bounds_effectively_equal_handles_fractional_175_dpi() {
        let intended = OverlayBounds {
            x: 1202,
            y: 1603,
            width: 820.0,
            height: 246.0,
            scale_factor: 1.75,
        };
        // At 175% DPI, `round(246.0 * 1.75) = 431`, and `431.0 / 1.75 = 246.28571428571428`.
        let echoed = OverlayBounds {
            x: 1202,
            y: 1603,
            width: 820.0,
            height: 431.0 / 1.75,
            scale_factor: 1.75,
        };
        assert_ne!(intended, echoed);
        assert!(bounds_effectively_equal(&intended, &echoed));

        let shifted = OverlayBounds {
            x: 1203,
            ..echoed.clone()
        };
        assert!(!bounds_effectively_equal(&intended, &shifted));

        let diff_dpi = OverlayBounds {
            scale_factor: 1.5,
            ..intended.clone()
        };
        assert!(!bounds_effectively_equal(&intended, &diff_dpi));
    }
}
