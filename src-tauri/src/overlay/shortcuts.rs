use std::str::FromStr;

use tauri::{AppHandle, Emitter, Manager};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutEvent, ShortcutState};
use tracing::{info, warn};

use crate::config::ShortcutSettings;
use crate::AppState;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ShortcutAction {
    ToggleOverlay,
    ToggleClickThroughLock,
    ToggleCapture,
}

#[derive(Debug, Default, Clone)]
pub struct RegisteredShortcuts {
    pub settings: Option<ShortcutSettings>,
    pub bindings: Vec<(Shortcut, ShortcutAction)>,
}

impl RegisteredShortcuts {
    pub fn resolve(&self, shortcut: &Shortcut) -> Option<ShortcutAction> {
        self.bindings
            .iter()
            .find(|(registered, _)| registered == shortcut)
            .map(|(_, action)| *action)
    }

    pub fn sync(&mut self, app: &AppHandle, next: &ShortcutSettings) {
        if self.settings.as_ref() == Some(next) {
            return;
        }

        let manager = app.global_shortcut();
        for (old_shortcut, _) in self.bindings.drain(..) {
            if let Err(err) = manager.unregister(old_shortcut) {
                warn!(error = %err, "Failed to unregister previous global shortcut");
            }
        }

        let candidates = [
            (&next.toggle_overlay, ShortcutAction::ToggleOverlay, "toggle_overlay"),
            (
                &next.toggle_click_through_lock,
                ShortcutAction::ToggleClickThroughLock,
                "toggle_click_through_lock",
            ),
            (&next.toggle_capture, ShortcutAction::ToggleCapture, "toggle_capture"),
        ];

        for (raw, action, label) in candidates {
            let trimmed = raw.trim();
            if trimmed.is_empty() {
                continue;
            }

            let parsed = match Shortcut::from_str(trimmed) {
                Ok(s) => s,
                Err(err) => {
                    warn!(
                        shortcut = trimmed,
                        action = label,
                        error = %err,
                        "Invalid global shortcut syntax; skipping"
                    );
                    continue;
                }
            };

            // Avoid registering duplicate keys if two actions share the same accelerator.
            if self.bindings.iter().any(|(existing, _)| *existing == parsed) {
                warn!(
                    shortcut = trimmed,
                    action = label,
                    "Duplicate global shortcut configured; skipping"
                );
                continue;
            }

            match manager.register(parsed) {
                Ok(()) => {
                    info!(shortcut = trimmed, action = label, "Registered global shortcut");
                    self.bindings.push((parsed, action));
                }
                Err(err) => {
                    warn!(
                        shortcut = trimmed,
                        action = label,
                        error = %err,
                        "Failed to register global shortcut (may already be in use)"
                    );
                }
            }
        }

        self.settings = Some(next.clone());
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
            if let Err(err) = state.overlay.toggle_visibility(app) {
                warn!(error = %err, "Global shortcut toggle_overlay failed");
            }
            crate::tray::refresh_tray_menu(app);
        }
        ShortcutAction::ToggleClickThroughLock => {
            if let Err(err) = state.overlay.toggle_locked(app) {
                warn!(error = %err, "Global shortcut toggle_click_through_lock failed");
            }
            crate::tray::refresh_tray_menu(app);
        }
        ShortcutAction::ToggleCapture => {
            let _ = app.emit("shortcut:toggle-capture", ());
        }
    }
}
