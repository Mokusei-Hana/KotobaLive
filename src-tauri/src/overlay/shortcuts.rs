use std::collections::HashMap;
use std::str::FromStr;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutEvent, ShortcutState};
use tracing::{info, warn};

use crate::config::ShortcutSettings;
use crate::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ShortcutAction {
    ToggleOverlay,
    ToggleClickThroughLock,
    ToggleCapture,
}

impl ShortcutAction {
    pub fn label(self) -> &'static str {
        match self {
            Self::ToggleOverlay => "toggle_overlay",
            Self::ToggleClickThroughLock => "toggle_click_through_lock",
            Self::ToggleCapture => "toggle_capture",
        }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct ShortcutSyncFailure {
    pub action: String,
    pub shortcut: String,
    pub reason: String,
}

/// Owned exclusively by the serialized shortcut-sync executor so `register`/`unregister`
/// are never invoked while holding any mutex shared with `WM_HOTKEY` or window events.
#[derive(Debug, Default, Clone)]
pub struct RegisteredShortcuts {
    bindings: HashMap<ShortcutAction, Shortcut>,
}

impl RegisteredShortcuts {
    pub fn snapshot_bindings(&self) -> Vec<(Shortcut, ShortcutAction)> {
        self.bindings
            .iter()
            .map(|(&action, &shortcut)| (shortcut, action))
            .collect()
    }

    /// Incrementally reconciles OS global shortcuts against `next`:
    /// - Leaves unchanged shortcuts untouched.
    /// - Keeps existing working bindings intact if a replacement has invalid syntax,
    ///   duplicates another binding, or fails OS registration (e.g. already taken).
    /// - Only removes entries that actually unregistered cleanly.
    /// - Returns the new immutable lookup snapshot and any registration failures.
    pub fn sync_incremental(
        &mut self,
        app: &AppHandle,
        next: &ShortcutSettings,
    ) -> (Vec<(Shortcut, ShortcutAction)>, Vec<ShortcutSyncFailure>) {
        let manager = app.global_shortcut();
        let raw_specs = [
            (ShortcutAction::ToggleOverlay, next.toggle_overlay.trim()),
            (
                ShortcutAction::ToggleClickThroughLock,
                next.toggle_click_through_lock.trim(),
            ),
            (ShortcutAction::ToggleCapture, next.toggle_capture.trim()),
        ];

        let mut failures: Vec<ShortcutSyncFailure> = Vec::new();
        let mut desired: Vec<(ShortcutAction, Option<Shortcut>, String)> =
            Vec::with_capacity(raw_specs.len());
        let mut seen_desired: Vec<Shortcut> = Vec::with_capacity(raw_specs.len());

        for (action, trimmed) in raw_specs {
            if trimmed.is_empty() {
                desired.push((action, None, String::new()));
                continue;
            }
            match Shortcut::from_str(trimmed) {
                Ok(parsed) => {
                    if seen_desired.contains(&parsed) {
                        let reason = "快捷键与其他功能冲突，已保留原绑定".to_string();
                        warn!(
                            shortcut = trimmed,
                            action = action.label(),
                            "Duplicate global shortcut configured; keeping existing binding"
                        );
                        failures.push(ShortcutSyncFailure {
                            action: action.label().to_string(),
                            shortcut: trimmed.to_string(),
                            reason,
                        });
                        // Keep existing binding untouched on conflict.
                        if let Some(&existing) = self.bindings.get(&action) {
                            desired.push((action, Some(existing), trimmed.to_string()));
                        }
                    } else {
                        seen_desired.push(parsed);
                        desired.push((action, Some(parsed), trimmed.to_string()));
                    }
                }
                Err(err) => {
                    let reason = format!("快捷键语法无效：{err}");
                    warn!(
                        shortcut = trimmed,
                        action = action.label(),
                        error = %err,
                        "Invalid global shortcut syntax; keeping existing binding"
                    );
                    failures.push(ShortcutSyncFailure {
                        action: action.label().to_string(),
                        shortcut: trimmed.to_string(),
                        reason,
                    });
                    if let Some(&existing) = self.bindings.get(&action) {
                        desired.push((action, Some(existing), trimmed.to_string()));
                    }
                }
            }
        }

        // Phase 1: Unregister shortcuts explicitly cleared (`None`) or currently held by another
        // action that is switching away so key swaps (A <-> B) succeed cleanly.
        let desired_map: HashMap<ShortcutAction, Option<Shortcut>> = desired
            .iter()
            .map(|(action, sc, _)| (*action, *sc))
            .collect();

        let mut temporarily_unregistered: HashMap<ShortcutAction, Shortcut> = HashMap::new();
        for (action, target, _) in &desired {
            let current = self.bindings.get(action).copied();
            if current == *target {
                continue;
            }
            if target.is_none() {
                if let Some(old_sc) = current {
                    match manager.unregister(old_sc) {
                        Ok(()) => {
                            self.bindings.remove(action);
                            info!(action = action.label(), "Unregistered cleared global shortcut");
                        }
                        Err(err) => {
                            warn!(
                                action = action.label(),
                                error = %err,
                                "Failed to unregister cleared global shortcut; keeping tracked"
                            );
                        }
                    }
                }
            } else if let Some(old_sc) = current {
                // If another action wants `old_sc`, free it first (and record for rollback).
                let wanted_by_other = desired_map
                    .iter()
                    .any(|(other_act, other_sc)| other_act != action && *other_sc == Some(old_sc));
                if wanted_by_other {
                    match manager.unregister(old_sc) {
                        Ok(()) => {
                            self.bindings.remove(action);
                            temporarily_unregistered.insert(*action, old_sc);
                        }
                        Err(err) => {
                            warn!(
                                action = action.label(),
                                error = %err,
                                "Failed to release swapped global shortcut"
                            );
                        }
                    }
                }
            }
        }

        // Phase 2: Register new/changed shortcuts while preserving old bindings on failure.
        for (action, target, raw_str) in desired {
            let Some(new_sc) = target else {
                continue;
            };
            let current = self.bindings.get(&action).copied();
            if current == Some(new_sc) {
                continue;
            }
            // If another action still owns `new_sc` (e.g. failed unregister), do not clobber it.
            if self
                .bindings
                .iter()
                .any(|(other_act, &sc)| *other_act != action && sc == new_sc)
            {
                failures.push(ShortcutSyncFailure {
                    action: action.label().to_string(),
                    shortcut: raw_str,
                    reason: "快捷键仍被其他操作占用".to_string(),
                });
                continue;
            }

            match manager.register(new_sc) {
                Ok(()) => {
                    info!(
                        shortcut = %raw_str,
                        action = action.label(),
                        "Registered global shortcut"
                    );
                    if let Some(old_sc) = current {
                        if let Err(err) = manager.unregister(old_sc) {
                            warn!(
                                action = action.label(),
                                error = %err,
                                "Failed to unregister superseded global shortcut"
                            );
                        }
                    }
                    temporarily_unregistered.remove(&action);
                    self.bindings.insert(action, new_sc);
                }
                Err(err) => {
                    let reason = format!("注册失败（可能已被其他程序占用）：{err}");
                    warn!(
                        shortcut = %raw_str,
                        action = action.label(),
                        error = %err,
                        "Failed to register global shortcut; preserving previous binding"
                    );
                    failures.push(ShortcutSyncFailure {
                        action: action.label().to_string(),
                        shortcut: raw_str,
                        reason,
                    });
                    // Restore if we had temporarily unregistered this action's old key for a swap.
                    if let Some(prev_sc) = temporarily_unregistered.remove(&action) {
                        if manager.register(prev_sc).is_ok() {
                            self.bindings.insert(action, prev_sc);
                        }
                    }
                }
            }
        }

        // Restore any remaining temporarily unregistered key whose replacement failed.
        for (action, prev_sc) in temporarily_unregistered {
            if !self.bindings.contains_key(&action) && manager.register(prev_sc).is_ok() {
                self.bindings.insert(action, prev_sc);
            }
        }

        (self.snapshot_bindings(), failures)
    }

    pub fn unregister_all(&mut self, app: &AppHandle) {
        let manager = app.global_shortcut();
        let keys: Vec<(ShortcutAction, Shortcut)> = self.bindings.drain().collect();
        for (action, shortcut) in keys {
            if let Err(err) = manager.unregister(shortcut) {
                warn!(
                    action = action.label(),
                    error = %err,
                    "Failed to unregister global shortcut during shutdown"
                );
            }
        }
    }
}

pub fn handle_global_shortcut_event(app: &AppHandle, shortcut: &Shortcut, event: ShortcutEvent) {
    if event.state() != ShortcutState::Pressed {
        return;
    }

    let Some(state) = app.try_state::<AppState>() else {
        return;
    };

    let Some(action) = state.overlay.resolve_shortcut(shortcut) else {
        return;
    };

    match action {
        ShortcutAction::ToggleOverlay => {
            let overlay = state.overlay.clone();
            let app_handle = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                if let Err(err) = overlay.toggle_visibility(&app_handle) {
                    warn!(error = %err, "Global shortcut toggle_overlay failed");
                }
            });
        }
        ShortcutAction::ToggleClickThroughLock => {
            let overlay = state.overlay.clone();
            let app_handle = app.clone();
            tauri::async_runtime::spawn_blocking(move || {
                if let Err(err) = overlay.toggle_locked(&app_handle) {
                    warn!(error = %err, "Global shortcut toggle_click_through_lock failed");
                }
            });
        }
        ShortcutAction::ToggleCapture => {
            let _ = app.emit("shortcut:toggle-capture", ());
        }
    }
}
