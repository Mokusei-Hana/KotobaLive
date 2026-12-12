use tauri::WebviewWindow;

use crate::error::AppResult;

#[cfg(target_os = "windows")]
pub fn cursor_position_physical() -> Option<(i32, i32)> {
    use windows::Win32::Foundation::POINT;
    use windows::Win32::UI::WindowsAndMessaging::GetCursorPos;

    let mut pt = POINT::default();
    // SAFETY: `pt` is a valid mutable stack pointer for Win32 `GetCursorPos`.
    let ok = unsafe { GetCursorPos(&mut pt).is_ok() };
    if ok {
        Some((pt.x, pt.y))
    } else {
        None
    }
}

#[cfg(not(target_os = "windows"))]
pub fn cursor_position_physical() -> Option<(i32, i32)> {
    None
}

#[cfg(target_os = "windows")]
pub fn is_primary_mouse_button_down() -> bool {
    use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
    use windows::Win32::UI::WindowsAndMessaging::{GetSystemMetrics, SM_SWAPBUTTON};

    // SAFETY: Standard Win32 queries with no pointer aliasing or side effects.
    unsafe {
        let swapped = GetSystemMetrics(SM_SWAPBUTTON) != 0;
        let vkey = if swapped { VK_RBUTTON.0 } else { VK_LBUTTON.0 } as i32;
        ((GetAsyncKeyState(vkey) as u16) & 0x8000) != 0
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_primary_mouse_button_down() -> bool {
    false
}

/// Returns `true` when the given window's UI thread is currently inside a native modal
/// move/resize loop (`WM_ENTERSIZEMOVE`, e.g., `startDragging()`).
#[cfg(target_os = "windows")]
pub fn is_window_in_move_size(window: &WebviewWindow) -> bool {
    use std::mem::size_of;
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        GetGUIThreadInfo, GetWindowThreadProcessId, GUITHREADINFO, GUI_INMOVESIZE,
    };

    let Ok(raw_hwnd) = window.hwnd() else {
        return false;
    };
    let hwnd = HWND(raw_hwnd.0);
    // SAFETY: Standard Win32 thread-state query on a live HWND with properly sized struct.
    unsafe {
        let tid = GetWindowThreadProcessId(hwnd, None);
        if tid == 0 {
            return false;
        }
        let mut info = GUITHREADINFO {
            cbSize: size_of::<GUITHREADINFO>() as u32,
            ..Default::default()
        };
        if GetGUIThreadInfo(tid, &mut info).is_ok() {
            (info.flags.0 & GUI_INMOVESIZE.0) != 0 && info.hwndMoveSize == hwnd
        } else {
            false
        }
    }
}

#[cfg(not(target_os = "windows"))]
pub fn is_window_in_move_size(_window: &WebviewWindow) -> bool {
    false
}

/// Moves and resizes the overlay window in one atomic Win32 `SetWindowPos` call
/// without activating it or changing its z-order, eliminating left-edge resize flicker.
#[cfg(target_os = "windows")]
pub fn set_window_bounds_atomic(
    window: &WebviewWindow,
    x: i32,
    y: i32,
    width_phys: i32,
    height_phys: i32,
) -> AppResult<()> {
    set_window_bounds_atomic_z(window, x, y, width_phys, height_phys, false)
}

/// Moves and resizes the overlay window atomically, optionally re-asserting `HWND_TOPMOST`
/// without stealing focus (`SWP_NOACTIVATE`) so the overlay stays above topmost PiP windows.
#[cfg(target_os = "windows")]
pub fn set_window_bounds_atomic_z(
    window: &WebviewWindow,
    x: i32,
    y: i32,
    width_phys: i32,
    height_phys: i32,
    assert_topmost: bool,
) -> AppResult<()> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOZORDER,
    };

    let raw_hwnd = window.hwnd()?;
    let hwnd = HWND(raw_hwnd.0);
    let (insert_after, flags) = if assert_topmost {
        (Some(HWND_TOPMOST), SWP_NOACTIVATE)
    } else {
        (None, SWP_NOZORDER | SWP_NOACTIVATE)
    };
    // SAFETY: `hwnd` belongs to the live Tauri window; `SetWindowPos` updates bounds safely.
    unsafe {
        SetWindowPos(
            hwnd,
            insert_after,
            x,
            y,
            width_phys.max(1),
            height_phys.max(1),
            flags,
        )
        .map_err(|err| crate::error::AppError::Internal(format!("SetWindowPos failed: {err}")))?;
    }
    Ok(())
}

/// Re-asserts `HWND_TOPMOST` without moving, resizing, or activating the overlay window.
#[cfg(target_os = "windows")]
pub fn assert_window_topmost(window: &WebviewWindow) -> AppResult<()> {
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{
        SetWindowPos, HWND_TOPMOST, SWP_NOACTIVATE, SWP_NOMOVE, SWP_NOSIZE,
    };

    let raw_hwnd = window.hwnd()?;
    let hwnd = HWND(raw_hwnd.0);
    // SAFETY: `hwnd` belongs to the live Tauri window; flags restrict update strictly to z-order.
    unsafe {
        SetWindowPos(
            hwnd,
            Some(HWND_TOPMOST),
            0,
            0,
            0,
            0,
            SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE,
        )
        .map_err(|err| crate::error::AppError::Internal(format!("SetWindowPos topmost failed: {err}")))?;
    }
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn set_window_bounds_atomic_z(
    window: &WebviewWindow,
    x: i32,
    y: i32,
    width_phys: i32,
    height_phys: i32,
    _assert_topmost: bool,
) -> AppResult<()> {
    set_window_bounds_atomic(window, x, y, width_phys, height_phys)
}

#[cfg(not(target_os = "windows"))]
pub fn assert_window_topmost(_window: &WebviewWindow) -> AppResult<()> {
    Ok(())
}

#[cfg(not(target_os = "windows"))]
pub fn set_window_bounds_atomic(
    window: &WebviewWindow,
    x: i32,
    y: i32,
    width_phys: i32,
    height_phys: i32,
) -> AppResult<()> {
    use tauri::{PhysicalPosition, PhysicalSize};
    window.set_position(PhysicalPosition::new(x, y))?;
    window.set_size(PhysicalSize::new(
        width_phys.max(1) as u32,
        height_phys.max(1) as u32,
    ))?;
    Ok(())
}
