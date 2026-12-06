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
    use windows::Win32::Foundation::HWND;
    use windows::Win32::UI::WindowsAndMessaging::{SetWindowPos, SWP_NOACTIVATE, SWP_NOZORDER};

    let raw_hwnd = window.hwnd()?;
    let hwnd = HWND(raw_hwnd.0);
    // SAFETY: `hwnd` belongs to the live Tauri window; `SetWindowPos` updates bounds safely.
    unsafe {
        SetWindowPos(
            hwnd,
            None,
            x,
            y,
            width_phys.max(1),
            height_phys.max(1),
            SWP_NOZORDER | SWP_NOACTIVATE,
        )
        .map_err(|err| crate::error::AppError::Internal(format!("SetWindowPos failed: {err}")))?;
    }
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
