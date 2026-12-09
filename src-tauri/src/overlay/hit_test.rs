use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

pub const MIN_OVERLAY_WIDTH: f64 = 360.0;
pub const MAX_OVERLAY_WIDTH: f64 = 1600.0;
pub const MIN_OVERLAY_HEIGHT: f64 = 110.0;
pub const MAX_OVERLAY_HEIGHT: f64 = 760.0;
pub const DEFAULT_OVERLAY_WIDTH: f64 = 820.0;
pub const DEFAULT_OVERLAY_HEIGHT: f64 = 220.0;
pub const LEAVE_DEBOUNCE: Duration = Duration::from_millis(120);

const DEFAULT_BOTTOM_MARGIN_LOGICAL: f64 = 72.0;
const MIN_VISIBLE_OVERLAP_PHYS: i64 = 40;

fn default_scale_factor() -> f64 {
    1.0
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq)]
pub struct LogicalRect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorRect {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub scale_factor: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OverlayBounds {
    /// Window top-left X in virtual-desktop physical pixels.
    pub x: i32,
    /// Window top-left Y in virtual-desktop physical pixels.
    pub y: i32,
    /// Window width in CSS logical pixels.
    pub width: f64,
    /// Window height in CSS logical pixels.
    pub height: f64,
    /// Monitor DPI scale factor recorded alongside bounds.
    #[serde(default = "default_scale_factor")]
    pub scale_factor: f64,
}

impl Default for OverlayBounds {
    fn default() -> Self {
        Self {
            x: 100,
            y: 680,
            width: DEFAULT_OVERLAY_WIDTH,
            height: DEFAULT_OVERLAY_HEIGHT,
            scale_factor: 1.0,
        }
    }
}

/// Checks whether a physical screen coordinate falls inside any frontend-reported
/// logical interactive rectangle of the overlay window.
pub fn point_in_logical_rects(
    cursor_phys: (i32, i32),
    win_origin_phys: (i32, i32),
    scale_factor: f64,
    rects: &[LogicalRect],
) -> bool {
    if !scale_factor.is_finite() || scale_factor <= 0.0 || rects.is_empty() {
        return false;
    }
    let local_x = (cursor_phys.0 - win_origin_phys.0) as f64 / scale_factor;
    let local_y = (cursor_phys.1 - win_origin_phys.1) as f64 / scale_factor;
    rects.iter().any(|rect| {
        rect.width > 0.0
            && rect.height > 0.0
            && local_x >= rect.x
            && local_x <= rect.x + rect.width
            && local_y >= rect.y
            && local_y <= rect.y + rect.height
    })
}

/// Pure state machine driving click-through transitions with edge-leave debouncing
/// and drag/resize protection.
#[derive(Debug, Clone)]
pub struct HoverStateMachine {
    hovered: bool,
    leave_since: Option<Instant>,
    leave_debounce: Duration,
}

impl HoverStateMachine {
    pub fn new(leave_debounce: Duration) -> Self {
        Self {
            hovered: false,
            leave_since: None,
            leave_debounce,
        }
    }

    pub fn is_hovered(&self) -> bool {
        self.hovered
    }

    /// Evaluates one hit-test sample and returns `Some(new_hovered)` only on state change.
    ///
    /// - Entering interactive rects while the primary mouse button is already pressed
    ///   (e.g., dragging another window or video scrubber underneath) is ignored so we
    ///   never steal an ongoing external drag.
    /// - Leaving interactive rects while hovered and holding the primary mouse button
    ///   (e.g., dragging the subtitle bar or resizing width handles) keeps hover active
    ///   until the button is released.
    pub fn update(
        &mut self,
        is_hit: bool,
        primary_button_down: bool,
        now: Instant,
    ) -> Option<bool> {
        if !self.hovered {
            if is_hit && !primary_button_down {
                self.hovered = true;
                self.leave_since = None;
                return Some(true);
            }
            return None;
        }

        if is_hit || primary_button_down {
            self.leave_since = None;
            return None;
        }

        match self.leave_since {
            None => {
                self.leave_since = Some(now);
                None
            }
            Some(since) if now.saturating_duration_since(since) >= self.leave_debounce => {
                self.hovered = false;
                self.leave_since = None;
                Some(false)
            }
            Some(_) => None,
        }
    }

    /// Forces hover back to false (e.g. when hiding or locking the overlay).
    pub fn reset(&mut self) -> Option<bool> {
        self.leave_since = None;
        if self.hovered {
            self.hovered = false;
            Some(false)
        } else {
            None
        }
    }
}

pub fn default_bounds_for_monitor(primary: &MonitorRect) -> OverlayBounds {
    let scale = sanitize_scale(primary.scale_factor);
    let mon_w_logical = primary.width as f64 / scale;
    let mon_h_logical = primary.height as f64 / scale;

    let width = DEFAULT_OVERLAY_WIDTH
        .min((mon_w_logical - 48.0).max(MIN_OVERLAY_WIDTH))
        .clamp(MIN_OVERLAY_WIDTH, MAX_OVERLAY_WIDTH);
    let height = DEFAULT_OVERLAY_HEIGHT
        .min((mon_h_logical - 48.0).max(MIN_OVERLAY_HEIGHT))
        .clamp(MIN_OVERLAY_HEIGHT, MAX_OVERLAY_HEIGHT);

    let width_phys = (width * scale).round() as i32;
    let height_phys = (height * scale).round() as i32;
    let margin_bottom_phys = (DEFAULT_BOTTOM_MARGIN_LOGICAL * scale).round() as i32;

    let x = primary.x + ((primary.width as i32 - width_phys) / 2).max(0);
    let y = (primary.y + primary.height as i32 - height_phys - margin_bottom_phys)
        .clamp(primary.y, primary.y + (primary.height as i32 - height_phys).max(0));

    OverlayBounds {
        x,
        y,
        width,
        height,
        scale_factor: scale,
    }
}

/// Validates saved overlay bounds against the currently connected monitors.
/// If the saved window no longer intersects any connected display (e.g. an external
/// monitor was disconnected), it is recovered onto the primary monitor's visible area.
pub fn clamp_bounds_to_monitors(
    bounds: &OverlayBounds,
    monitors: &[MonitorRect],
    primary_idx: usize,
) -> OverlayBounds {
    if monitors.is_empty() {
        return OverlayBounds {
            x: bounds.x,
            y: bounds.y,
            width: sanitize_dim(bounds.width, MIN_OVERLAY_WIDTH, MAX_OVERLAY_WIDTH, DEFAULT_OVERLAY_WIDTH),
            height: sanitize_dim(bounds.height, MIN_OVERLAY_HEIGHT, MAX_OVERLAY_HEIGHT, DEFAULT_OVERLAY_HEIGHT),
            scale_factor: sanitize_scale(bounds.scale_factor),
        };
    }

    let safe_primary_idx = primary_idx.min(monitors.len() - 1);
    let saved_scale = sanitize_scale(bounds.scale_factor);
    let saved_w = sanitize_dim(
        bounds.width,
        MIN_OVERLAY_WIDTH,
        MAX_OVERLAY_WIDTH,
        DEFAULT_OVERLAY_WIDTH,
    );
    let saved_h = sanitize_dim(
        bounds.height,
        MIN_OVERLAY_HEIGHT,
        MAX_OVERLAY_HEIGHT,
        DEFAULT_OVERLAY_HEIGHT,
    );

    let saved_left = i64::from(bounds.x);
    let saved_top = i64::from(bounds.y);
    let saved_right = saved_left + (saved_w * saved_scale).round() as i64;
    let saved_bottom = saved_top + (saved_h * saved_scale).round() as i64;

    let mut best_monitor: Option<(usize, i64)> = None;
    for (idx, mon) in monitors.iter().enumerate() {
        let mon_left = i64::from(mon.x);
        let mon_top = i64::from(mon.y);
        let mon_right = mon_left + i64::from(mon.width);
        let mon_bottom = mon_top + i64::from(mon.height);

        let overlap_w = (saved_right.min(mon_right) - saved_left.max(mon_left)).max(0);
        let overlap_h = (saved_bottom.min(mon_bottom) - saved_top.max(mon_top)).max(0);
        if overlap_w >= MIN_VISIBLE_OVERLAP_PHYS && overlap_h >= MIN_VISIBLE_OVERLAP_PHYS {
            let area = overlap_w * overlap_h;
            if best_monitor.is_none_or(|(_, best_area)| area > best_area) {
                best_monitor = Some((idx, area));
            }
        }
    }

    match best_monitor {
        Some((idx, _)) => {
            let mon = &monitors[idx];
            let scale = sanitize_scale(mon.scale_factor);
            let mon_w_logical = mon.width as f64 / scale;
            let mon_h_logical = mon.height as f64 / scale;

            let width = saved_w.min(mon_w_logical.max(MIN_OVERLAY_WIDTH));
            let height = saved_h.min(mon_h_logical.max(MIN_OVERLAY_HEIGHT));
            let width_phys = (width * scale).round() as i32;
            let height_phys = (height * scale).round() as i32;

            let max_x = mon.x + (mon.width as i32 - width_phys).max(0);
            let max_y = mon.y + (mon.height as i32 - height_phys).max(0);

            OverlayBounds {
                x: bounds.x.clamp(mon.x, max_x),
                y: bounds.y.clamp(mon.y, max_y),
                width,
                height,
                scale_factor: scale,
            }
        }
        None => {
            // Monitor was disconnected or bounds are off-screen: recover onto primary monitor
            // while preserving the user's preferred clamped logical width & height.
            let primary = &monitors[safe_primary_idx];
            let scale = sanitize_scale(primary.scale_factor);
            let mon_w_logical = primary.width as f64 / scale;
            let mon_h_logical = primary.height as f64 / scale;

            let width = saved_w.min((mon_w_logical - 32.0).max(MIN_OVERLAY_WIDTH));
            let height = saved_h.min((mon_h_logical - 32.0).max(MIN_OVERLAY_HEIGHT));
            let width_phys = (width * scale).round() as i32;
            let height_phys = (height * scale).round() as i32;
            let margin_bottom_phys = (DEFAULT_BOTTOM_MARGIN_LOGICAL * scale).round() as i32;

            let x = primary.x + ((primary.width as i32 - width_phys) / 2).max(0);
            let y = (primary.y + primary.height as i32 - height_phys - margin_bottom_phys)
                .clamp(
                    primary.y,
                    primary.y + (primary.height as i32 - height_phys).max(0),
                );

            OverlayBounds {
                x,
                y,
                width,
                height,
                scale_factor: scale,
            }
        }
    }
}

fn sanitize_scale(scale: f64) -> f64 {
    if scale.is_finite() && (0.5..=4.0).contains(&scale) {
        scale
    } else {
        1.0
    }
}

fn sanitize_dim(value: f64, min: f64, max: f64, fallback: f64) -> f64 {
    if value.is_finite() && value > 0.0 {
        value.clamp(min, max)
    } else {
        fallback
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hit_test_handles_multiple_dpi_scales_and_negative_monitor_origins() {
        let rects = vec![
            LogicalRect {
                x: 20.0,
                y: 80.0,
                width: 780.0,
                height: 120.0,
            },
            LogicalRect {
                x: 200.0,
                y: 42.0,
                width: 420.0,
                height: 38.0,
            },
        ];

        for scale in [1.0_f64, 1.25, 1.5, 2.0] {
            let origin = (-1920, 120);
            // Center of subtitle rect in physical pixels
            let inside = (
                origin.0 + (410.0 * scale).round() as i32,
                origin.1 + (140.0 * scale).round() as i32,
            );
            assert!(
                point_in_logical_rects(inside, origin, scale, &rects),
                "expected inside hit at scale {scale}"
            );

            // Transparent blank margin left of subtitle rect
            let blank_left = (
                origin.0 + (8.0 * scale).round() as i32,
                origin.1 + (140.0 * scale).round() as i32,
            );
            assert!(
                !point_in_logical_rects(blank_left, origin, scale, &rects),
                "expected blank miss at scale {scale}"
            );

            // Transparent area above toolbar
            let blank_top = (
                origin.0 + (410.0 * scale).round() as i32,
                origin.1 + (10.0 * scale).round() as i32,
            );
            assert!(
                !point_in_logical_rects(blank_top, origin, scale, &rects),
                "expected top blank miss at scale {scale}"
            );

            // Inside hover toolbar rect
            let toolbar_hit = (
                origin.0 + (320.0 * scale).round() as i32,
                origin.1 + (58.0 * scale).round() as i32,
            );
            assert!(
                point_in_logical_rects(toolbar_hit, origin, scale, &rects),
                "expected toolbar hit at scale {scale}"
            );
        }
    }

    #[test]
    fn hover_state_machine_debounces_leave_and_protects_drags() {
        let mut sm = HoverStateMachine::new(Duration::from_millis(120));
        let t0 = Instant::now();

        // Passing over while already dragging an underlying app must NOT engage hover.
        assert_eq!(sm.update(true, true, t0), None);
        assert!(!sm.is_hovered());

        // Normal hover enters immediately.
        assert_eq!(sm.update(true, false, t0 + Duration::from_millis(10)), Some(true));
        assert!(sm.is_hovered());

        // Leaving while holding primary mouse button (dragging/resizing overlay) keeps hover active.
        assert_eq!(sm.update(false, true, t0 + Duration::from_millis(50)), None);
        assert_eq!(sm.update(false, true, t0 + Duration::from_millis(300)), None);
        assert!(sm.is_hovered());

        // Releasing outside starts 120ms debounce.
        let t_leave = t0 + Duration::from_millis(320);
        assert_eq!(sm.update(false, false, t_leave), None);
        assert_eq!(sm.update(false, false, t_leave + Duration::from_millis(80)), None);
        assert!(sm.is_hovered());

        // Re-entering before 120ms cancels leave.
        assert_eq!(sm.update(true, false, t_leave + Duration::from_millis(100)), None);
        assert!(sm.is_hovered());

        // Leaving for >= 120ms exits hover cleanly.
        let t_leave2 = t_leave + Duration::from_millis(150);
        assert_eq!(sm.update(false, false, t_leave2), None);
        assert_eq!(
            sm.update(false, false, t_leave2 + Duration::from_millis(125)),
            Some(false)
        );
        assert!(!sm.is_hovered());
    }

    #[test]
    fn hover_state_machine_auto_hides_across_33ms_stationary_ticks() {
        let mut sm = HoverStateMachine::new(LEAVE_DEBOUNCE);
        let t0 = Instant::now();

        assert_eq!(sm.update(true, false, t0), Some(true));
        assert!(sm.is_hovered());

        // Cursor moves outside and stays completely stationary across 30Hz ticks.
        let mut exited_at_tick = None;
        for step in 1..=10 {
            let now = t0 + Duration::from_millis(step * 33);
            if let Some(false) = sm.update(false, false, now) {
                exited_at_tick = Some(step);
                break;
            }
        }
        assert_eq!(exited_at_tick, Some(5));
        assert!(!sm.is_hovered());
    }

    #[test]
    fn clamp_bounds_recovers_disconnected_monitor_and_clamps_edges() {
        let primary = MonitorRect {
            x: 0,
            y: 0,
            width: 1920,
            height: 1080,
            scale_factor: 1.0,
        };
        let secondary = MonitorRect {
            x: 1920,
            y: 0,
            width: 2560,
            height: 1440,
            scale_factor: 1.5,
        };

        // Saved on secondary monitor while both connected -> preserved on secondary
        let on_secondary = OverlayBounds {
            x: 2400,
            y: 1000,
            width: 820.0,
            height: 220.0,
            scale_factor: 1.5,
        };
        let kept = clamp_bounds_to_monitors(&on_secondary, &[primary, secondary], 0);
        assert_eq!(kept.x, 2400);
        assert_eq!(kept.y, 1000);
        assert_eq!(kept.scale_factor, 1.5);

        // Now secondary monitor is disconnected -> pulled back onto primary monitor
        let recovered = clamp_bounds_to_monitors(&on_secondary, &[primary], 0);
        assert!(recovered.x >= 0 && recovered.x + 820 <= 1920);
        assert!(recovered.y >= 0 && recovered.y + 220 <= 1080);
        assert_eq!(recovered.width, 820.0);
        assert_eq!(recovered.scale_factor, 1.0);

        // Partially hanging off right edge of primary -> clamped inside primary
        let hanging = OverlayBounds {
            x: 1500,
            y: 950,
            width: 820.0,
            height: 220.0,
            scale_factor: 1.0,
        };
        let clamped = clamp_bounds_to_monitors(&hanging, &[primary], 0);
        assert_eq!(clamped.x, 1920 - 820);
        assert_eq!(clamped.y, 1080 - 220);
    }
}
