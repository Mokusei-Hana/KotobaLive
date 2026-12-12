//! Window anchor tracking for the floating subtitle overlay.
//!
//! Tracks any external desktop window or browser/player Picture-in-Picture (PiP) mini-window
//! via Win32 `SetWinEventHook` (`WINEVENT_OUTOFCONTEXT`), synchronizing overlay position/width
//! across per-monitor DPIs, preserving topmost Z-order above PiP windows, and automatically
//! hiding the overlay when the target window is minimized, cloaked, or occluded.

use serde::{Deserialize, Serialize};

use crate::overlay::hit_test::{
    MonitorRect, OverlayBounds, MAX_OVERLAY_HEIGHT, MAX_OVERLAY_WIDTH, MIN_OVERLAY_HEIGHT,
    MIN_OVERLAY_WIDTH,
};

const INSIDE_BOTTOM_MARGIN_LOGICAL: f64 = 24.0;
const INSIDE_TOP_MARGIN_LOGICAL: f64 = 18.0;
const OUTSIDE_GAP_LOGICAL: f64 = 8.0;
const INSIDE_HORIZONTAL_INSET_LOGICAL: f64 = 32.0;
const MAX_SYNCED_WIDTH_LOGICAL: f64 = 1120.0;
const MIN_MONITOR_EDGE_MARGIN_LOGICAL: f64 = 8.0;

/// Target window becomes considered occluded when less than 8% of its visible area remains exposed.
pub const OCCLUSION_HIDE_VISIBLE_RATIO: f64 = 0.08;
/// Hysteresis threshold to restore visibility cleanly without edge flicker.
pub const OCCLUSION_SHOW_VISIBLE_RATIO: f64 = 0.14;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct PhysRect {
    pub left: i32,
    pub top: i32,
    pub right: i32,
    pub bottom: i32,
}

impl PhysRect {
    pub fn width(self) -> i32 {
        (self.right - self.left).max(0)
    }

    pub fn height(self) -> i32 {
        (self.bottom - self.top).max(0)
    }

    pub fn area(self) -> i64 {
        i64::from(self.width()) * i64::from(self.height())
    }

    pub fn is_empty(self) -> bool {
        self.right <= self.left || self.bottom <= self.top
    }

    pub fn intersect(self, other: PhysRect) -> Option<PhysRect> {
        let left = self.left.max(other.left);
        let top = self.top.max(other.top);
        let right = self.right.min(other.right);
        let bottom = self.bottom.min(other.bottom);
        if right > left && bottom > top {
            Some(PhysRect {
                left,
                top,
                right,
                bottom,
            })
        } else {
            None
        }
    }
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnchorPlacement {
    /// Inside the target window near its bottom edge (default for standard player/browser windows).
    #[default]
    BottomInside,
    /// Directly below the target window; flips above when near monitor bottom (ideal for small PiP windows).
    BottomOutside,
    /// Inside the target window near its top edge.
    TopInside,
}

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum AnchorRuntimeStatus {
    #[default]
    Unbound,
    Following,
    TargetMinimized,
    TargetOccluded,
    TargetHidden,
    TargetClosed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OverlayAnchorCandidate {
    pub hwnd: u64,
    pub pid: u32,
    pub process_name: String,
    pub title: String,
    pub width: i32,
    pub height: i32,
    pub minimized: bool,
    pub is_topmost: bool,
    pub is_pip: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OverlayAnchorRequest {
    pub hwnd: u64,
    #[serde(default)]
    pub expected_pid: Option<u32>,
    #[serde(default)]
    pub placement: Option<AnchorPlacement>,
    #[serde(default = "default_true")]
    pub sync_width: bool,
    #[serde(default = "default_true")]
    pub hide_when_occluded: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct OverlayAnchorOptionsPatch {
    pub placement: Option<AnchorPlacement>,
    pub sync_width: Option<bool>,
    pub hide_when_occluded: Option<bool>,
    #[serde(default)]
    pub reset_offset: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OverlayAnchorState {
    #[serde(default)]
    pub state_rev: u64,
    #[serde(default)]
    pub generation: u64,
    pub active: bool,
    pub status: AnchorRuntimeStatus,
    pub hwnd: Option<u64>,
    pub pid: Option<u32>,
    pub process_name: Option<String>,
    pub title: Option<String>,
    pub is_pip: bool,
    pub placement: AnchorPlacement,
    pub sync_width: bool,
    pub hide_when_occluded: bool,
    pub offset_x: f64,
    pub offset_y: f64,
    pub auto_hidden: bool,
}

impl OverlayAnchorState {
    /// Compares all semantic fields ignoring `state_rev`.
    pub fn same_payload(&self, other: &Self) -> bool {
        self.active == other.active
            && self.status == other.status
            && self.hwnd == other.hwnd
            && self.pid == other.pid
            && self.process_name == other.process_name
            && self.title == other.title
            && self.is_pip == other.is_pip
            && self.placement == other.placement
            && self.sync_width == other.sync_width
            && self.hide_when_occluded == other.hide_when_occluded
            && (self.offset_x - other.offset_x).abs() < 1e-6
            && (self.offset_y - other.offset_y).abs() < 1e-6
            && self.auto_hidden == other.auto_hidden
    }
}

impl Default for OverlayAnchorState {
    fn default() -> Self {
        Self {
            state_rev: 0,
            generation: 0,
            active: false,
            status: AnchorRuntimeStatus::Unbound,
            hwnd: None,
            pid: None,
            process_name: None,
            title: None,
            is_pip: false,
            placement: AnchorPlacement::BottomInside,
            sync_width: true,
            hide_when_occluded: true,
            offset_x: 0.0,
            offset_y: 0.0,
            auto_hidden: false,
        }
    }
}

fn default_true() -> bool {
    true
}

/// Returns true for Windows desktop shell host window classes that should never appear
/// as anchor candidates (e.g. desktop "Program Manager" or taskbar hosts).
pub(crate) fn is_ignored_shell_window_class(class_name: &str) -> bool {
    class_name.eq_ignore_ascii_case("Progman")
        || class_name.eq_ignore_ascii_case("WorkerW")
        || class_name.eq_ignore_ascii_case("Shell_TrayWnd")
        || class_name.eq_ignore_ascii_case("Shell_SecondaryTrayWnd")
}

/// Detects whether a window looks like a native Picture-in-Picture / floating mini-player window.
/// `width_logical` and `height_logical` are DPI-normalized logical pixels.
pub fn is_pip_like_window(
    title: &str,
    width_logical: f64,
    height_logical: f64,
    is_topmost: bool,
) -> bool {
    let lower = title.to_ascii_lowercase();
    let title_match = lower.contains("picture-in-picture")
        || lower.contains("picture in picture")
        || title.contains("画中画")
        || title.contains("小窗")
        || lower.contains("mini player")
        || lower.contains("miniplayer");
    if title_match {
        return true;
    }
    // Compact topmost floating player window heuristic (e.g. frameless player mini-windows).
    is_topmost
        && (180.0..=960.0).contains(&width_logical)
        && (100.0..=620.0).contains(&height_logical)
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AnchorLayoutOptions {
    pub placement: AnchorPlacement,
    pub sync_width: bool,
    pub offset_x_logical: f64,
    pub offset_y_logical: f64,
}

/// Selects the monitor overlapping the largest area of `target_rect`.
pub fn select_monitor_for_rect(
    target_rect: PhysRect,
    monitors: &[MonitorRect],
    primary_idx: usize,
) -> Option<&MonitorRect> {
    if monitors.is_empty() {
        return None;
    }
    let mut best: Option<(&MonitorRect, i64)> = None;
    for mon in monitors {
        let mon_rect = PhysRect {
            left: mon.x,
            top: mon.y,
            right: mon.x.saturating_add(mon.width as i32),
            bottom: mon.y.saturating_add(mon.height as i32),
        };
        if let Some(inter) = target_rect.intersect(mon_rect) {
            let area = inter.area();
            if best.is_none_or(|(_, best_area)| area > best_area) {
                best = Some((mon, area));
            }
        }
    }
    best.map(|(m, _)| m)
        .or_else(|| monitors.get(primary_idx.min(monitors.len() - 1)))
}

/// Computes the exact base overlay bounds (before applying user manual drag offsets) and the
/// final offset-adjusted bounds anchored to `target_rect` at the target monitor's DPI scale.
pub fn compute_anchored_bounds(
    target_rect: PhysRect,
    current_overlay: &OverlayBounds,
    options: AnchorLayoutOptions,
    monitors: &[MonitorRect],
    primary_idx: usize,
) -> (OverlayBounds, OverlayBounds) {
    let AnchorLayoutOptions {
        placement,
        sync_width,
        offset_x_logical,
        offset_y_logical,
    } = options;
    let mon = select_monitor_for_rect(target_rect, monitors, primary_idx);
    let scale = mon
        .map(|m| m.scale_factor)
        .filter(|s| s.is_finite() && *s >= 0.5 && *s <= 4.0)
        .unwrap_or_else(|| {
            if current_overlay.scale_factor.is_finite() && current_overlay.scale_factor >= 0.5 {
                current_overlay.scale_factor
            } else {
                1.0
            }
        });

    let target_w_logical = f64::from(target_rect.width()) / scale;
    let width = if sync_width {
        let desired = match placement {
            AnchorPlacement::BottomOutside => target_w_logical.max(MIN_OVERLAY_WIDTH),
            AnchorPlacement::BottomInside | AnchorPlacement::TopInside => {
                (target_w_logical - INSIDE_HORIZONTAL_INSET_LOGICAL).max(MIN_OVERLAY_WIDTH)
            }
        };
        desired.clamp(
            MIN_OVERLAY_WIDTH,
            MAX_OVERLAY_WIDTH.min(MAX_SYNCED_WIDTH_LOGICAL),
        )
    } else {
        current_overlay
            .width
            .clamp(MIN_OVERLAY_WIDTH, MAX_OVERLAY_WIDTH)
    };
    let height = current_overlay
        .height
        .clamp(MIN_OVERLAY_HEIGHT, MAX_OVERLAY_HEIGHT);

    let width_phys = (width * scale).round() as i32;
    let height_phys = (height * scale).round() as i32;

    let base_x = target_rect.left + (target_rect.width() - width_phys) / 2;
    let base_y = match placement {
        AnchorPlacement::BottomInside => {
            let margin = (INSIDE_BOTTOM_MARGIN_LOGICAL * scale).round() as i32;
            target_rect.bottom - height_phys - margin
        }
        AnchorPlacement::TopInside => {
            let margin = (INSIDE_TOP_MARGIN_LOGICAL * scale).round() as i32;
            target_rect.top + margin
        }
        AnchorPlacement::BottomOutside => {
            let gap = (OUTSIDE_GAP_LOGICAL * scale).round() as i32;
            let below_y = target_rect.bottom + gap;
            let fits_below = mon.is_none_or(|m| {
                let mon_bottom = m.y.saturating_add(m.height as i32);
                let edge_pad = (MIN_MONITOR_EDGE_MARGIN_LOGICAL * scale).round() as i32;
                below_y + height_phys <= mon_bottom - edge_pad
            });
            if fits_below {
                below_y
            } else {
                // Near bottom of screen: flip neatly above the PiP window.
                target_rect.top - height_phys - gap
            }
        }
    };

    let clamp_to_mon = |x: i32, y: i32| -> (i32, i32) {
        let Some(m) = mon else {
            return (x, y);
        };
        let mon_left = m.x;
        let mon_top = m.y;
        let mon_right = m.x.saturating_add(m.width as i32);
        let mon_bottom = m.y.saturating_add(m.height as i32);
        let max_x = (mon_right - width_phys).max(mon_left);
        let max_y = (mon_bottom - height_phys).max(mon_top);
        (x.clamp(mon_left, max_x), y.clamp(mon_top, max_y))
    };

    let (clamped_base_x, clamped_base_y) = clamp_to_mon(base_x, base_y);
    let base_bounds = OverlayBounds {
        x: clamped_base_x,
        y: clamped_base_y,
        width,
        height,
        scale_factor: scale,
    };

    let off_x_phys = (offset_x_logical * scale).round() as i32;
    let off_y_phys = (offset_y_logical * scale).round() as i32;
    // Apply user drag offset relative to `clamped_base_x/y` (the exact origin recorded in
    // `last_base_bounds`) so edge-clamped drags never jump back toward an unclamped origin.
    let (final_x, final_y) = clamp_to_mon(
        clamped_base_x.saturating_add(off_x_phys),
        clamped_base_y.saturating_add(off_y_phys),
    );
    let final_bounds = OverlayBounds {
        x: final_x,
        y: final_y,
        width,
        height,
        scale_factor: scale,
    };

    (base_bounds, final_bounds)
}

/// Recomputes anchor `base_bounds` and `(offset_x, offset_y)` for manually resized/positioned
/// overlay bounds against `target_rect`, keeping anchored edges pinned with zero jump on
/// subsequent reconciliation ticks.
pub fn recompute_anchor_offset_for_bounds(
    target_rect: PhysRect,
    bounds: &OverlayBounds,
    placement: AnchorPlacement,
    sync_width: bool,
    monitors: &[MonitorRect],
    primary_idx: usize,
) -> (OverlayBounds, f64, f64) {
    let (new_base, _) = compute_anchored_bounds(
        target_rect,
        bounds,
        AnchorLayoutOptions {
            placement,
            sync_width,
            offset_x_logical: 0.0,
            offset_y_logical: 0.0,
        },
        monitors,
        primary_idx,
    );
    let bs = new_base.scale_factor.max(0.5);
    let offset_x = f64::from(bounds.x - new_base.x) / bs;
    let offset_y = f64::from(bounds.y - new_base.y) / bs;
    (new_base, offset_x, offset_y)
}

/// Computes the fraction `[0.0, 1.0]` of `target` that remains uncovered after subtracting every
/// opaque window rectangle `occluders` positioned above `target` in Z-order.
///
/// Uses exact 2D rectangle splitting (fast and allocation-light for typical desktop window counts).
pub fn compute_visible_ratio(target: PhysRect, occluders: &[PhysRect]) -> f64 {
    let total_area = target.area();
    if total_area <= 0 {
        return 0.0;
    }

    let mut remaining = vec![target];
    for &occ in occluders {
        if remaining.is_empty() {
            return 0.0;
        }
        let mut next = Vec::with_capacity(remaining.len());
        for piece in remaining {
            let Some(cut) = piece.intersect(occ) else {
                next.push(piece);
                continue;
            };
            // Top strip
            if cut.top > piece.top {
                next.push(PhysRect {
                    left: piece.left,
                    top: piece.top,
                    right: piece.right,
                    bottom: cut.top,
                });
            }
            // Bottom strip
            if cut.bottom < piece.bottom {
                next.push(PhysRect {
                    left: piece.left,
                    top: cut.bottom,
                    right: piece.right,
                    bottom: piece.bottom,
                });
            }
            // Left middle strip
            if cut.left > piece.left {
                next.push(PhysRect {
                    left: piece.left,
                    top: cut.top,
                    right: cut.left,
                    bottom: cut.bottom,
                });
            }
            // Right middle strip
            if cut.right < piece.right {
                next.push(PhysRect {
                    left: cut.right,
                    top: cut.top,
                    right: piece.right,
                    bottom: cut.bottom,
                });
            }
        }
        // Guard against pathological fragmentation from dozens of tiled overlaps.
        if next.len() > 256 {
            let sum: i64 = next.iter().map(|r| r.area()).sum();
            return (sum as f64 / total_area as f64).clamp(0.0, 1.0);
        }
        remaining = next;
    }

    let visible_area: i64 = remaining.iter().map(|r| r.area()).sum();
    (visible_area as f64 / total_area as f64).clamp(0.0, 1.0)
}

#[derive(Debug, Clone)]
pub struct TargetWindowSnapshot {
    pub exists: bool,
    pub visible: bool,
    pub minimized: bool,
    pub cloaked: bool,
    pub is_topmost: bool,
    pub rect: PhysRect,
    pub title: String,
    pub pid: u32,
    pub process_name: String,
    pub scale_factor: f64,
    /// Fraction `[0.0, 1.0]` of `rect` not covered by opaque windows above it (excluding overlay).
    pub visible_ratio: f64,
    /// True if `target` is verified to be above `overlay_hwnd` in Z-order.
    pub above_overlay: bool,
}

#[cfg(target_os = "windows")]
pub mod platform_anchor {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
    use std::sync::{Arc, Mutex, OnceLock};
    use std::thread::{self, JoinHandle};

    use tokio::sync::Notify;
    use tracing::debug;
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, RECT, WPARAM};
    use windows::Win32::Graphics::Dwm::{
        DwmGetWindowAttribute, DWMWA_CLOAKED, DWMWA_EXTENDED_FRAME_BOUNDS,
    };
    use windows::Win32::System::Threading::{
        GetCurrentThreadId, OpenProcess, QueryFullProcessImageNameW, PROCESS_NAME_WIN32,
        PROCESS_QUERY_LIMITED_INFORMATION,
    };
    use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
    use windows::Win32::UI::HiDpi::GetDpiForWindow;
    use windows::Win32::UI::WindowsAndMessaging::{
        DispatchMessageW, EnumWindows, GetClassNameW, GetDesktopWindow,
        GetLayeredWindowAttributes, GetMessageW, GetWindow, GetWindowLongW, GetWindowRect,
        GetWindowTextLengthW, GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow,
        IsWindowVisible, PeekMessageW, PostThreadMessageW, TranslateMessage, EVENT_OBJECT_DESTROY,
        EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_REORDER, EVENT_SYSTEM_CAPTURESTART,
        EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_MINIMIZEEND, EVENT_SYSTEM_MINIMIZESTART,
        EVENT_SYSTEM_MOVESIZEEND, EVENT_SYSTEM_MOVESIZESTART, GWL_EXSTYLE, GW_HWNDPREV, LWA_ALPHA,
        LWA_COLORKEY, MSG, OBJID_CLIENT, OBJID_WINDOW, PM_NOREMOVE, WINEVENT_OUTOFCONTEXT,
        WINEVENT_SKIPOWNPROCESS, WM_QUIT, WM_USER, WS_EX_APPWINDOW, WS_EX_LAYERED,
        WS_EX_TOOLWINDOW, WS_EX_TOPMOST, WS_EX_TRANSPARENT,
    };
    use windows_core::{BOOL, PWSTR};

    use super::{
        compute_visible_ratio, is_ignored_shell_window_class, is_pip_like_window,
        OverlayAnchorCandidate, PhysRect, TargetWindowSnapshot,
    };

    const MAX_Z_ORDER_WALK: usize = 1024;

    struct OwnedHandle(HANDLE);
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() && !self.0.0.is_null() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    fn query_process_exe_name(pid: u32) -> String {
        if pid == 0 {
            return String::new();
        }
        let Ok(raw) = (unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) })
        else {
            return String::new();
        };
        let handle = OwnedHandle(raw);
        let mut buf = vec![0u16; 512];
        let mut len = buf.len() as u32;
        if unsafe {
            QueryFullProcessImageNameW(
                handle.0,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            )
        }
        .is_ok()
            && len > 0
        {
            let full = String::from_utf16_lossy(&buf[..len as usize]);
            Path::new(&full)
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or(&full)
                .to_string()
        } else {
            String::new()
        }
    }

    unsafe fn read_window_title(hwnd: HWND) -> String {
        let len = GetWindowTextLengthW(hwnd);
        if len <= 0 {
            return String::new();
        }
        let mut buf = vec![0u16; len as usize + 1];
        let copied = GetWindowTextW(hwnd, &mut buf);
        if copied > 0 {
            String::from_utf16_lossy(&buf[..copied as usize])
                .trim()
                .to_string()
        } else {
            String::new()
        }
    }

    unsafe fn read_window_class(hwnd: HWND) -> String {
        let mut buf = [0u16; 128];
        let copied = GetClassNameW(hwnd, &mut buf);
        if copied > 0 {
            String::from_utf16_lossy(&buf[..copied as usize])
        } else {
            String::new()
        }
    }

    unsafe fn is_window_cloaked(hwnd: HWND) -> bool {
        let mut cloaked: u32 = 0;
        DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
    }

    unsafe fn read_visual_rect(hwnd: HWND) -> PhysRect {
        let mut rect = RECT::default();
        let got_dwm = DwmGetWindowAttribute(
            hwnd,
            DWMWA_EXTENDED_FRAME_BOUNDS,
            (&mut rect as *mut RECT).cast::<c_void>(),
            size_of::<RECT>() as u32,
        )
        .is_ok();
        if !got_dwm || rect.right <= rect.left || rect.bottom <= rect.top {
            let _ = GetWindowRect(hwnd, &mut rect);
        }
        PhysRect {
            left: rect.left,
            top: rect.top,
            right: rect.right,
            bottom: rect.bottom,
        }
    }

    unsafe fn read_window_scale(hwnd: HWND) -> f64 {
        let dpi = GetDpiForWindow(hwnd);
        if dpi >= 48 {
            (f64::from(dpi) / 96.0).clamp(0.5, 4.0)
        } else {
            1.0
        }
    }

    unsafe fn is_opaque_occluder(hwnd: HWND) -> bool {
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || is_window_cloaked(hwnd) {
            return false;
        }
        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        // Skip click-through transparent overlays (layered or non-layered, e.g. game HUDs, screen dimmers).
        if (ex_style & WS_EX_TRANSPARENT.0) != 0 {
            return false;
        }
        if (ex_style & WS_EX_LAYERED.0) != 0 {
            let mut alpha: u8 = 255;
            let mut flags =
                windows::Win32::UI::WindowsAndMessaging::LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
            match GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags)) {
                Ok(()) => {
                    // Skip color-keyed transparent windows (cutouts) and translucent windows.
                    if (flags.0 & LWA_COLORKEY.0) != 0 {
                        return false;
                    }
                    if (flags.0 & LWA_ALPHA.0) != 0 && alpha < 235 {
                        return false;
                    }
                }
                Err(_) => {
                    // `GetLayeredWindowAttributes` fails for `UpdateLayeredWindow` per-pixel alpha
                    // windows (transparent overlays, desktop widgets, shadows) and uninitialized
                    // layered windows; do not treat them as opaque occluders.
                    return false;
                }
            }
        }
        true
    }

    /// Lists all visible, non-cloaked top-level desktop windows (including PiP windows),
    /// excluding KotobaLive's own windows.
    pub fn list_anchor_candidates() -> Vec<OverlayAnchorCandidate> {
        struct EnumCtx {
            self_pid: u32,
            out: Vec<OverlayAnchorCandidate>,
        }

        unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
            let ctx = &mut *(lparam.0 as *mut EnumCtx);
            if !IsWindowVisible(hwnd).as_bool() || is_window_cloaked(hwnd) {
                return BOOL(1);
            }

            let mut pid = 0u32;
            let _ = GetWindowThreadProcessId(hwnd, Some(&mut pid));
            if pid == 0 || pid == ctx.self_pid {
                return BOOL(1);
            }

            let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
            // Exclude click-through overlays (HUDs, screen dimmers, invisible helpers) so they
            // never pollute the candidate list or get falsely classified as topmost PiP windows.
            if (ex_style & WS_EX_TRANSPARENT.0) != 0 {
                return BOOL(1);
            }
            if (ex_style & WS_EX_LAYERED.0) != 0 {
                let mut alpha: u8 = 255;
                let mut flags =
                    windows::Win32::UI::WindowsAndMessaging::LAYERED_WINDOW_ATTRIBUTES_FLAGS(0);
                if GetLayeredWindowAttributes(hwnd, None, Some(&mut alpha), Some(&mut flags))
                    .is_ok()
                    && (flags.0 & LWA_ALPHA.0) != 0
                    && alpha == 0
                {
                    return BOOL(1);
                }
            }

            // Exclude Windows desktop shell host windows (e.g. "Program Manager", taskbar).
            let class_name = read_window_class(hwnd);
            if is_ignored_shell_window_class(&class_name) {
                return BOOL(1);
            }

            let title = read_window_title(hwnd);
            let minimized = IsIconic(hwnd).as_bool();
            let rect = read_visual_rect(hwnd);
            let width = rect.width();
            let height = rect.height();
            let scale = read_window_scale(hwnd);
            let width_logical = f64::from(width) / scale;
            let height_logical = f64::from(height) / scale;
            if !minimized && (width_logical < 140.0 || height_logical < 90.0) {
                return BOOL(1);
            }

            let is_topmost = (ex_style & WS_EX_TOPMOST.0) != 0;
            let is_pip = is_pip_like_window(&title, width_logical, height_logical, is_topmost);
            let is_tool = (ex_style & WS_EX_TOOLWINDOW.0) != 0 && (ex_style & WS_EX_APPWINDOW.0) == 0;
            if is_tool && !is_pip {
                return BOOL(1);
            }

            let process_name = query_process_exe_name(pid);
            if process_name.eq_ignore_ascii_case("textinputhost.exe")
                || process_name.eq_ignore_ascii_case("shellexperiencehost.exe")
                || process_name.eq_ignore_ascii_case("searchhost.exe")
            {
                return BOOL(1);
            }

            // Skip untitled standard windows; allow frameless topmost PiP mini-windows via process fallback.
            if title.is_empty() && !is_pip {
                return BOOL(1);
            }
            let display_title = if title.is_empty() {
                if process_name.is_empty() {
                    format!("画中画 (PID {pid})")
                } else {
                    format!("{process_name}（画中画）")
                }
            } else {
                title
            };

            ctx.out.push(OverlayAnchorCandidate {
                hwnd: hwnd.0 as usize as u64,
                pid,
                process_name: if process_name.is_empty() {
                    format!("PID {pid}")
                } else {
                    process_name
                },
                title: display_title,
                width,
                height,
                minimized,
                is_topmost,
                is_pip,
            });
            BOOL(1)
        }

        let mut ctx = EnumCtx {
            self_pid: std::process::id(),
            out: Vec::new(),
        };
        unsafe {
            let _ = EnumWindows(Some(enum_proc), LPARAM(&mut ctx as *mut EnumCtx as isize));
        }

        // Prioritize visible PiP windows first, then non-minimized large windows.
        ctx.out.sort_by(|a, b| {
            b.is_pip
                .cmp(&a.is_pip)
                .then_with(|| a.minimized.cmp(&b.minimized))
                .then_with(|| {
                    (i64::from(b.width) * i64::from(b.height))
                        .cmp(&(i64::from(a.width) * i64::from(a.height)))
                })
        });
        ctx.out
    }

    /// Queries the live visual geometry, visibility, occlusion ratio, and Z-order relation
    /// of `target_hwnd` relative to `overlay_hwnd`.
    pub fn inspect_target_window(target_hwnd_raw: u64, overlay_hwnd_raw: u64) -> TargetWindowSnapshot {
        let target = HWND(target_hwnd_raw as usize as *mut c_void);
        let overlay = HWND(overlay_hwnd_raw as usize as *mut c_void);

        unsafe {
            if target.0.is_null() || !IsWindow(Some(target)).as_bool() {
                return TargetWindowSnapshot {
                    exists: false,
                    visible: false,
                    minimized: false,
                    cloaked: false,
                    is_topmost: false,
                    rect: PhysRect {
                        left: 0,
                        top: 0,
                        right: 0,
                        bottom: 0,
                    },
                    title: String::new(),
                    pid: 0,
                    process_name: String::new(),
                    scale_factor: 1.0,
                    visible_ratio: 0.0,
                    above_overlay: false,
                };
            }

            let visible = IsWindowVisible(target).as_bool();
            let minimized = IsIconic(target).as_bool();
            let cloaked = is_window_cloaked(target);
            let ex_style = GetWindowLongW(target, GWL_EXSTYLE) as u32;
            let is_topmost = (ex_style & WS_EX_TOPMOST.0) != 0;
            let rect = read_visual_rect(target);
            let title = read_window_title(target);
            let scale_factor = read_window_scale(target);
            let mut pid = 0u32;
            let _ = GetWindowThreadProcessId(target, Some(&mut pid));
            let process_name = query_process_exe_name(pid);

            let can_inspect_z = visible && !minimized && !cloaked && !rect.is_empty();
            let mut occluders = Vec::new();
            let mut saw_overlay_above = false;
            let mut reached_z_top = false;
            if can_inspect_z {
                let mut cur = target;
                for _ in 0..MAX_Z_ORDER_WALK {
                    let Ok(prev) = GetWindow(cur, GW_HWNDPREV) else {
                        reached_z_top = true;
                        break;
                    };
                    if prev.0.is_null() {
                        reached_z_top = true;
                        break;
                    }
                    if prev == cur {
                        // Self-loop in Z-order traversal: abort without claiming we reached top.
                        break;
                    }
                    cur = prev;
                    if prev == overlay {
                        saw_overlay_above = true;
                        continue;
                    }
                    if !is_opaque_occluder(prev) {
                        continue;
                    }
                    let occ_rect = read_visual_rect(prev);
                    if !occ_rect.is_empty() && rect.intersect(occ_rect).is_some() {
                        occluders.push(occ_rect);
                    }
                }
            }

            let visible_ratio = if can_inspect_z {
                compute_visible_ratio(rect, &occluders)
            } else {
                0.0
            };

            // Only claim `target` is above `overlay` when we actually walked to the top of Z-order
            // on a visible target without seeing `overlay` (never on hidden/minimized or truncated walks).
            let above_overlay =
                can_inspect_z && !overlay.0.is_null() && reached_z_top && !saw_overlay_above;

            TargetWindowSnapshot {
                exists: true,
                visible,
                minimized,
                cloaked,
                is_topmost,
                rect,
                title,
                pid,
                process_name,
                scale_factor,
                visible_ratio,
                above_overlay,
            }
        }
    }

    // -----------------------------------------------------------------------
    // Win32 `SetWinEventHook` dedicated message-pump watcher
    // -----------------------------------------------------------------------

    struct GlobalHookState {
        generation: u64,
        target_hwnd: u64,
        wake: Option<Arc<Notify>>,
    }

    fn hook_state() -> &'static Mutex<GlobalHookState> {
        static STATE: OnceLock<Mutex<GlobalHookState>> = OnceLock::new();
        STATE.get_or_init(|| {
            Mutex::new(GlobalHookState {
                generation: 0,
                target_hwnd: 0,
                wake: None,
            })
        })
    }

    unsafe extern "system" fn win_event_proc(
        _hook: HWINEVENTHOOK,
        event: u32,
        hwnd: HWND,
        id_object: i32,
        _id_child: i32,
        _event_thread: u32,
        _event_time: u32,
    ) {
        // Ignore child object events (caret, scrollbars, sub-controls) on LOCATIONCHANGE/SHOW/HIDE/DESTROY.
        // - `EVENT_SYSTEM_FOREGROUND` / `EVENT_SYSTEM_CAPTURESTART` may fire on child HWNDs (e.g. PiP video surface).
        // - `EVENT_SYSTEM_MINIMIZESTART` / `EVENT_SYSTEM_MINIMIZEEND` are hooked globally so minimizing or
        //   restoring an occluding window immediately updates occlusion state.
        // - `EVENT_OBJECT_REORDER` for top-level Z-order changes fires on `GetDesktopWindow()` with
        //   `OBJID_CLIENT` (hooked strictly on `target_pid`, ignoring child DOM/UI accessibility spam).
        let is_global_system_event = event == EVENT_SYSTEM_FOREGROUND
            || event == EVENT_SYSTEM_CAPTURESTART
            || event == EVENT_SYSTEM_MINIMIZESTART
            || event == EVENT_SYSTEM_MINIMIZEEND;
        let is_top_level_reorder = event == EVENT_OBJECT_REORDER
            && (id_object == OBJID_WINDOW.0 || id_object == OBJID_CLIENT.0);
        if !is_global_system_event && !is_top_level_reorder && id_object != OBJID_WINDOW.0 {
            return;
        }
        let wake = {
            let Ok(guard) = hook_state().lock() else {
                return;
            };
            if guard.target_hwnd == 0 {
                return;
            }
            let hwnd_u64 = hwnd.0 as usize as u64;
            if is_top_level_reorder {
                let desktop_u64 = GetDesktopWindow().0 as usize as u64;
                if hwnd_u64 != guard.target_hwnd && hwnd_u64 != desktop_u64 {
                    return;
                }
            } else if !is_global_system_event && hwnd_u64 != guard.target_hwnd {
                return;
            }
            guard.wake.clone()
        };
        if let Some(notify) = wake {
            notify.notify_one();
        }
    }

    /// Owns a dedicated Win32 message-loop thread running `SetWinEventHook` for one anchored target.
    pub struct WinEventWatcher {
        generation: u64,
        thread_id: Arc<AtomicU32>,
        stopped: Arc<AtomicBool>,
        join: Option<JoinHandle<()>>,
    }

    impl WinEventWatcher {
        pub fn start(
            generation: u64,
            target_hwnd: u64,
            target_pid: u32,
            wake: Arc<Notify>,
        ) -> Self {
            if let Ok(mut guard) = hook_state().lock() {
                guard.generation = generation;
                guard.target_hwnd = target_hwnd;
                guard.wake = Some(Arc::clone(&wake));
            }

            let thread_id = Arc::new(AtomicU32::new(0));
            let stopped = Arc::new(AtomicBool::new(false));
            let tid_for_thread = Arc::clone(&thread_id);
            let stopped_for_thread = Arc::clone(&stopped);

            let join = thread::Builder::new()
                .name("overlay-win-event-hook".to_string())
                .spawn(move || {
                    // Force-create the thread's Win32 message queue BEFORE publishing `thread_id`,
                    // guaranteeing `PostThreadMessageW(tid, WM_QUIT, ...)` never races queue init.
                    let mut msg = MSG::default();
                    unsafe {
                        let _ = PeekMessageW(&mut msg, None, WM_USER, WM_USER, PM_NOREMOVE);
                    }
                    let tid = unsafe { GetCurrentThreadId() };
                    tid_for_thread.store(tid, Ordering::Release);
                    if stopped_for_thread.load(Ordering::Acquire) {
                        return;
                    }

                    let flags = WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS;
                    let mut hooks: Vec<HWINEVENTHOOK> = Vec::with_capacity(6);
                    unsafe {
                        let pairs: &[(u32, u32, u32)] = &[
                            (EVENT_OBJECT_LOCATIONCHANGE, EVENT_OBJECT_LOCATIONCHANGE, target_pid),
                            (EVENT_SYSTEM_MOVESIZESTART, EVENT_SYSTEM_MOVESIZEEND, target_pid),
                            (EVENT_SYSTEM_MINIMIZESTART, EVENT_SYSTEM_MINIMIZEEND, 0),
                            (EVENT_OBJECT_DESTROY, EVENT_OBJECT_REORDER, target_pid),
                            (EVENT_SYSTEM_CAPTURESTART, EVENT_SYSTEM_CAPTURESTART, target_pid),
                            (EVENT_SYSTEM_FOREGROUND, EVENT_SYSTEM_FOREGROUND, 0),
                        ];
                        for &(min_ev, max_ev, pid) in pairs {
                            let h = SetWinEventHook(min_ev, max_ev, None, Some(win_event_proc), pid, 0, flags);
                            if !h.is_invalid() {
                                hooks.push(h);
                            }
                        }
                    }

                    debug!(
                        generation,
                        target_hwnd,
                        target_pid,
                        hook_count = hooks.len(),
                        "Started WinEventHook watcher for overlay anchor"
                    );

                    // Notify once immediately so initial position & occlusion reconcile right away.
                    wake.notify_one();

                    while !stopped_for_thread.load(Ordering::Acquire) {
                        let res = unsafe { GetMessageW(&mut msg, None, 0, 0) };
                        if res.0 <= 0 {
                            break;
                        }
                        unsafe {
                            let _ = TranslateMessage(&msg);
                            DispatchMessageW(&msg);
                        }
                    }

                    for hook in hooks {
                        unsafe {
                            let _ = UnhookWinEvent(hook);
                        }
                    }
                    debug!(generation, target_hwnd, "Stopped WinEventHook watcher");
                })
                .ok();

            Self {
                generation,
                thread_id,
                stopped,
                join,
            }
        }

        pub fn generation(&self) -> u64 {
            self.generation
        }

        pub fn stop(self) {
            // Unified teardown runs once in `Drop`.
            drop(self);
        }

        fn stop_inner(&mut self) {
            if self.stopped.swap(true, Ordering::AcqRel) {
                return;
            }
            if let Ok(mut guard) = hook_state().lock() {
                // Only clear global hook state if no newer generation has superseded us.
                if guard.generation == self.generation {
                    guard.target_hwnd = 0;
                    guard.wake = None;
                }
            }
            let tid = self.thread_id.swap(0, Ordering::AcqRel);
            if tid != 0 {
                unsafe {
                    let _ = PostThreadMessageW(tid, WM_QUIT, WPARAM(0), LPARAM(0));
                }
            }
            if let Some(handle) = self.join.take() {
                let _ = handle.join();
            }
        }
    }

    impl Drop for WinEventWatcher {
        fn drop(&mut self) {
            self.stop_inner();
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub mod platform_anchor {
    use std::sync::Arc;
    use tokio::sync::Notify;

    use super::{OverlayAnchorCandidate, PhysRect, TargetWindowSnapshot};

    pub fn list_anchor_candidates() -> Vec<OverlayAnchorCandidate> {
        Vec::new()
    }

    pub fn inspect_target_window(_target_hwnd: u64, _overlay_hwnd: u64) -> TargetWindowSnapshot {
        TargetWindowSnapshot {
            exists: false,
            visible: false,
            minimized: false,
            cloaked: false,
            is_topmost: false,
            rect: PhysRect {
                left: 0,
                top: 0,
                right: 0,
                bottom: 0,
            },
            title: String::new(),
            pid: 0,
            process_name: String::new(),
            scale_factor: 1.0,
            visible_ratio: 0.0,
            above_overlay: false,
        }
    }

    pub struct WinEventWatcher {
        generation: u64,
    }

    impl WinEventWatcher {
        pub fn start(generation: u64, _target_hwnd: u64, _target_pid: u32, _wake: Arc<Notify>) -> Self {
            Self { generation }
        }

        pub fn generation(&self) -> u64 {
            self.generation
        }

        pub fn stop(self) {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn mon_1080p() -> MonitorRect {
        MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
        }
    }

    fn mon_4k_150() -> MonitorRect {
        MonitorRect {
            x: 1920,
            y: 0,
            width: 3840,
            height: 2160,
            scale_factor: 1.5,
        }
    }

    #[test]
    fn visible_ratio_handles_no_overlap_partial_and_full_occlusion() {
        let target = PhysRect {
            left: 100,
            top: 100,
            right: 500,
            bottom: 300,
        }; // 400 x 200 = 80_000

        assert!((compute_visible_ratio(target, &[]) - 1.0).abs() < 1e-6);

        // Cover left half exactly
        let half = PhysRect {
            left: 0,
            top: 0,
            right: 300,
            bottom: 400,
        };
        assert!((compute_visible_ratio(target, &[half]) - 0.5).abs() < 1e-6);

        // Two overlapping windows together cover 100%
        let right_half = PhysRect {
            left: 280,
            top: 80,
            right: 600,
            bottom: 350,
        };
        assert!(compute_visible_ratio(target, &[half, right_half]) < 1e-6);
    }

    #[test]
    fn anchored_bounds_bottom_inside_and_dpi_switch() {
        let monitors = vec![mon_1080p(), mon_4k_150()];
        let current = OverlayBounds {
            x: 100,
            y: 100,
            width: 820.0,
            height: 180.0,
            scale_factor: 1.0,
        };

        // Target sits on the 150% DPI second monitor: 1500x900 physical => 1000x600 logical.
        let target = PhysRect {
            left: 2200,
            top: 200,
            right: 3700,
            bottom: 1100,
        };
        let (base, final_b) = compute_anchored_bounds(
            target,
            &current,
            AnchorLayoutOptions {
                placement: AnchorPlacement::BottomInside,
                sync_width: true,
                offset_x_logical: 0.0,
                offset_y_logical: -20.0,
            },
            &monitors,
            0,
        );
        assert!((base.scale_factor - 1.5).abs() < 1e-6);
        // 1000 - 32 = 968 logical width
        assert!((base.width - 968.0).abs() < 1e-3);
        // Offset -20 logical at 1.5x DPI => -30 physical px upward
        assert_eq!(final_b.y, base.y - 30);
    }

    #[test]
    fn bottom_outside_flips_above_when_pip_is_near_screen_bottom() {
        let monitors = vec![mon_1080p()];
        let current = OverlayBounds {
            x: 0,
            y: 0,
            width: 480.0,
            height: 150.0,
            scale_factor: 1.0,
        };
        // PiP window tucked in bottom-right corner
        let pip = PhysRect {
            left: 1400,
            top: 760,
            right: 1880,
            bottom: 1030,
        };
        let (base, _) = compute_anchored_bounds(
            pip,
            &current,
            AnchorLayoutOptions {
                placement: AnchorPlacement::BottomOutside,
                sync_width: true,
                offset_x_logical: 0.0,
                offset_y_logical: 0.0,
            },
            &monitors,
            0,
        );
        // Flipped above PiP top (760 - 150 - 8 = 602)
        assert_eq!(base.y, 602);
        assert!((base.width - 480.0).abs() < 1e-3);
    }

    #[test]
    fn pip_heuristic_identifies_chrome_and_bilibili_mini_windows() {
        assert!(is_pip_like_window("画中画", 480.0, 270.0, true));
        assert!(is_pip_like_window("Picture-in-Picture", 520.0, 292.0, true));
        assert!(is_pip_like_window("小窗播放", 420.0, 240.0, false));
        assert!(!is_pip_like_window("YouTube - Google Chrome", 1920.0, 1080.0, false));
        // Compact topmost window at logical size (e.g. 900x506 at 150% DPI = 600x337 logical)
        assert!(is_pip_like_window("", 600.0, 337.0, true));
    }

    #[test]
    fn edge_clamped_offset_uses_clamped_base_origin() {
        let monitors = vec![mon_1080p()];
        let current = OverlayBounds {
            x: 0,
            y: 0,
            width: 500.0,
            height: 160.0,
            scale_factor: 1.0,
        };
        // Target partially extends beyond left edge of monitor so base_x is clamped to 0.
        let target = PhysRect {
            left: -200,
            top: 200,
            right: 260,
            bottom: 600,
        };
        let (base, final_b) = compute_anchored_bounds(
            target,
            &current,
            AnchorLayoutOptions {
                placement: AnchorPlacement::BottomInside,
                sync_width: false,
                offset_x_logical: 40.0,
                offset_y_logical: 0.0,
            },
            &monitors,
            0,
        );
        assert_eq!(base.x, 0);
        // Offset +40 must move 40px right from clamped base.x (0), NOT from unclamped negative base_x.
        assert_eq!(final_b.x, 40);
    }

    #[test]
    fn anchored_edge_resizes_keep_opposite_edge_pinned_without_jump() {
        let monitors = vec![mon_1080p()];
        let target = PhysRect {
            left: 100,
            top: 100,
            right: 1000,
            bottom: 660,
        }; // 900x560

        // Initial synced width = 900 - 32 = 868, centered at x = 116.
        let initial = OverlayBounds {
            x: 116,
            y: 436,
            width: 868.0,
            height: 200.0,
            scale_factor: 1.0,
        };

        // 1) Drag RIGHT edge inward by 160px -> x stays 116, width = 708.
        let right_resized = OverlayBounds {
            x: 116,
            y: 436,
            width: 708.0,
            height: 200.0,
            scale_factor: 1.0,
        };
        let (base1, ox1, oy1) = recompute_anchor_offset_for_bounds(
            target,
            &right_resized,
            AnchorPlacement::BottomInside,
            false,
            &monitors,
            0,
        );
        assert_eq!(base1.x, 196);
        assert!((ox1 - (-80.0)).abs() < 1e-6);
        assert!(oy1.abs() < 1e-6);
        // Next anchor reconcile tick must produce the exact same x=116, width=708 (zero jump).
        let (_, recon1) = compute_anchored_bounds(
            target,
            &right_resized,
            AnchorLayoutOptions {
                placement: AnchorPlacement::BottomInside,
                sync_width: false,
                offset_x_logical: ox1,
                offset_y_logical: oy1,
            },
            &monitors,
            0,
        );
        assert_eq!(recon1.x, 116);
        assert_eq!(recon1.y, 436);
        assert!((recon1.width - 708.0).abs() < 1e-6);

        // 2) Drag LEFT edge right by 100px -> x becomes 216, width = 608 (right edge pinned at 824).
        let left_resized = OverlayBounds {
            x: 216,
            y: 436,
            width: 608.0,
            height: 200.0,
            scale_factor: 1.0,
        };
        let (base2, ox2, oy2) = recompute_anchor_offset_for_bounds(
            target,
            &left_resized,
            AnchorPlacement::BottomInside,
            false,
            &monitors,
            0,
        );
        assert_eq!(base2.x, 246);
        assert!((ox2 - (-30.0)).abs() < 1e-6);
        let (_, recon2) = compute_anchored_bounds(
            target,
            &left_resized,
            AnchorLayoutOptions {
                placement: AnchorPlacement::BottomInside,
                sync_width: false,
                offset_x_logical: ox2,
                offset_y_logical: oy2,
            },
            &monitors,
            0,
        );
        assert_eq!(recon2.x, 216);
        assert!((recon2.width - 608.0).abs() < 1e-6);
        // Right edge remains pinned at 216 + 608 = 824.
        assert_eq!(recon2.x + recon2.width.round() as i32, 824);
        assert_eq!(initial.x, 116);
    }

    #[test]
    fn ignored_shell_window_classes_exclude_desktop_and_taskbar_hosts() {
        assert!(is_ignored_shell_window_class("Progman"));
        assert!(is_ignored_shell_window_class("progman"));
        assert!(is_ignored_shell_window_class("WorkerW"));
        assert!(is_ignored_shell_window_class("Shell_TrayWnd"));
        assert!(is_ignored_shell_window_class("Shell_SecondaryTrayWnd"));
        assert!(!is_ignored_shell_window_class("Chrome_WidgetWin_1"));
        assert!(!is_ignored_shell_window_class("MozillaWindowClass"));
    }
}
