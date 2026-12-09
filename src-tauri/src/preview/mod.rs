//! Low-overhead target window preview capture for ProcessLoopback mode.
//!
//! Captures a downscaled RGBA frame (<= 480px wide by default) of the target process's main
//! window via Win32 `PrintWindow(PW_RENDERFULLCONTENT)` + GDI `HALFTONE` downscaling and packs
//! it into a compact binary payload for zero-Base64 Tauri v2 IPC delivery.

pub const STATUS_OK: u8 = 0;
pub const STATUS_MINIMIZED: u8 = 1;
pub const STATUS_NOT_FOUND: u8 = 2;
pub const STATUS_CAPTURE_FAILED: u8 = 3;
pub const STATUS_UNSUPPORTED: u8 = 4;

const MIN_PREVIEW_WIDTH: u32 = 160;
const MAX_PREVIEW_WIDTH: u32 = 640;
const MAX_PREVIEW_HEIGHT: u32 = 360;

/// Encodes a preview frame or status into the compact binary wire format:
/// `[status: u8][width: u16 LE][height: u16 LE][title_len: u16 LE][title utf8][rgba bytes]`.
pub fn encode_preview_packet(
    status: u8,
    width: u16,
    height: u16,
    title: &str,
    rgba: &[u8],
) -> Vec<u8> {
    let title_bytes = title.as_bytes();
    let title_len = title_bytes.len().min(u16::MAX as usize);
    let mut out = Vec::with_capacity(7 + title_len + rgba.len());
    out.push(status);
    out.extend_from_slice(&width.to_le_bytes());
    out.extend_from_slice(&height.to_le_bytes());
    out.extend_from_slice(&(title_len as u16).to_le_bytes());
    out.extend_from_slice(&title_bytes[..title_len]);
    out.extend_from_slice(rgba);
    out
}

/// Computes aspect-ratio-preserving even target dimensions clamped to preview budgets.
pub fn compute_scaled_dimensions(src_w: u32, src_h: u32, max_width: u32) -> Option<(u16, u16)> {
    if src_w == 0 || src_h == 0 {
        return None;
    }
    let clamped_max_w = max_width.clamp(MIN_PREVIEW_WIDTH, MAX_PREVIEW_WIDTH);
    let scale_w = (clamped_max_w as f64) / (src_w as f64);
    let scale_h = (MAX_PREVIEW_HEIGHT as f64) / (src_h as f64);
    let scale = scale_w.min(scale_h).min(1.0);

    let mut dst_w = ((src_w as f64) * scale).round() as u32;
    let mut dst_h = ((src_h as f64) * scale).round() as u32;
    dst_w = dst_w.clamp(2, MAX_PREVIEW_WIDTH);
    dst_h = dst_h.clamp(2, MAX_PREVIEW_HEIGHT);
    // Keep even dimensions for crisp canvas rendering.
    if dst_w > 2 && dst_w % 2 != 0 {
        dst_w -= 1;
    }
    if dst_h > 2 && dst_h % 2 != 0 {
        dst_h -= 1;
    }
    Some((dst_w as u16, dst_h as u16))
}

/// Converts a 32-bit BGRA buffer in-place to opaque RGBA (alpha = 255).
pub fn convert_bgra_to_opaque_rgba(buf: &mut [u8]) {
    for px in buf.chunks_exact_mut(4) {
        px.swap(0, 2);
        px[3] = 255;
    }
}

#[cfg(target_os = "windows")]
mod imp {
    use std::collections::{HashMap, HashSet};
    use std::ffi::c_void;
    use std::mem::size_of;

    use windows::Win32::Foundation::{CloseHandle, HANDLE, HWND, LPARAM, RECT};
    use windows::Win32::Graphics::Dwm::{DwmGetWindowAttribute, DWMWA_CLOAKED};
    use windows::Win32::Graphics::Gdi::{
        CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
        ReleaseDC, SelectObject, SetBrushOrgEx, SetStretchBltMode, StretchBlt, BITMAPINFO,
        BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HALFTONE, HBITMAP, HDC, HGDIOBJ, SRCCOPY,
    };
    use windows::Win32::Storage::Xps::{PrintWindow, PRINT_WINDOW_FLAGS};
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindow, GetWindowLongW, GetWindowRect, GetWindowTextLengthW,
        GetWindowTextW, GetWindowThreadProcessId, IsIconic, IsWindow, IsWindowVisible, GWL_EXSTYLE,
        GW_OWNER, WS_EX_TOOLWINDOW,
    };
    use windows_core::BOOL;

    use super::{
        compute_scaled_dimensions, convert_bgra_to_opaque_rgba, encode_preview_packet,
        STATUS_CAPTURE_FAILED, STATUS_MINIMIZED, STATUS_NOT_FOUND, STATUS_OK,
    };

    /// Win32 `PW_RENDERFULLCONTENT` (captures DWM/DirectComposition/Chromium hardware surfaces).
    const PW_RENDERFULLCONTENT: u32 = 0x0000_0002;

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

    struct ScreenDc(HDC);
    impl Drop for ScreenDc {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = ReleaseDC(None, self.0);
                }
            }
        }
    }

    struct MemDc(HDC);
    impl Drop for MemDc {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = DeleteDC(self.0);
                }
            }
        }
    }

    struct OwnedBitmap(HBITMAP);
    impl Drop for OwnedBitmap {
        fn drop(&mut self) {
            if !self.0.is_invalid() {
                unsafe {
                    let _ = DeleteObject(HGDIOBJ(self.0.0));
                }
            }
        }
    }

    struct SelectedObject {
        dc: HDC,
        prev: HGDIOBJ,
    }
    impl Drop for SelectedObject {
        fn drop(&mut self) {
            if !self.dc.is_invalid() && !self.prev.is_invalid() {
                unsafe {
                    let _ = SelectObject(self.dc, self.prev);
                }
            }
        }
    }

    struct ProcEntry {
        parent_pid: u32,
        exe_name: String,
    }

    fn snapshot_processes() -> HashMap<u32, ProcEntry> {
        let mut map = HashMap::new();
        let Ok(raw) = (unsafe { CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) }) else {
            return map;
        };
        let handle = OwnedHandle(raw);
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if unsafe { Process32FirstW(handle.0, &mut entry) }.is_ok() {
            loop {
                let nul_pos = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let exe_name = String::from_utf16_lossy(&entry.szExeFile[..nul_pos]);
                if entry.th32ProcessID != 0 && !exe_name.is_empty() {
                    map.insert(
                        entry.th32ProcessID,
                        ProcEntry {
                            parent_pid: entry.th32ParentProcessID,
                            exe_name,
                        },
                    );
                }
                if unsafe { Process32NextW(handle.0, &mut entry) }.is_err() {
                    break;
                }
            }
        }
        map
    }

    fn resolve_same_image_root_pid(
        pid: u32,
        exe_name: &str,
        snapshot: &HashMap<u32, ProcEntry>,
    ) -> u32 {
        let mut current = pid;
        for _ in 0..16 {
            let Some(info) = snapshot.get(&current) else {
                break;
            };
            let parent = info.parent_pid;
            if parent == 0 || parent == current {
                break;
            }
            let Some(parent_info) = snapshot.get(&parent) else {
                break;
            };
            if !parent_info.exe_name.eq_ignore_ascii_case(exe_name) {
                break;
            }
            current = parent;
        }
        current
    }

    fn collect_related_pids(target_pid: u32) -> HashSet<u32> {
        let mut pids = HashSet::new();
        pids.insert(target_pid);
        let snapshot = snapshot_processes();
        let Some(target_info) = snapshot.get(&target_pid) else {
            return pids;
        };
        let target_exe = target_info.exe_name.clone();
        let target_root = resolve_same_image_root_pid(target_pid, &target_exe, &snapshot);
        pids.insert(target_root);

        for (&pid, info) in &snapshot {
            if info.exe_name.eq_ignore_ascii_case(&target_exe)
                && resolve_same_image_root_pid(pid, &info.exe_name, &snapshot) == target_root
            {
                pids.insert(pid);
            }
        }
        pids
    }

    struct WindowCandidate {
        hwnd: HWND,
        title: String,
        minimized: bool,
        unowned: bool,
        area: i64,
    }

    struct EnumContext {
        pids: HashSet<u32>,
        candidates: Vec<WindowCandidate>,
    }

    unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &mut *(lparam.0 as *mut EnumContext);
        let mut pid = 0u32;
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
        if pid == 0 || !ctx.pids.contains(&pid) {
            return BOOL(1);
        }
        if !IsWindowVisible(hwnd).as_bool() {
            return BOOL(1);
        }

        let ex_style = GetWindowLongW(hwnd, GWL_EXSTYLE) as u32;
        if (ex_style & WS_EX_TOOLWINDOW.0) != 0 {
            return BOOL(1);
        }

        let mut cloaked: u32 = 0;
        if DwmGetWindowAttribute(
            hwnd,
            DWMWA_CLOAKED,
            (&mut cloaked as *mut u32).cast::<c_void>(),
            size_of::<u32>() as u32,
        )
        .is_ok()
            && cloaked != 0
        {
            return BOOL(1);
        }

        let minimized = IsIconic(hwnd).as_bool();
        let mut rect = RECT::default();
        let area = if GetWindowRect(hwnd, &mut rect).is_ok() {
            let w = (rect.right - rect.left).max(0) as i64;
            let h = (rect.bottom - rect.top).max(0) as i64;
            w * h
        } else {
            0
        };
        if !minimized && area < 64 * 64 {
            return BOOL(1);
        }

        let title_len = GetWindowTextLengthW(hwnd);
        let title = if title_len > 0 {
            let mut buf = vec![0u16; title_len as usize + 1];
            let copied = GetWindowTextW(hwnd, &mut buf);
            if copied > 0 {
                String::from_utf16_lossy(&buf[..copied as usize])
                    .trim()
                    .to_string()
            } else {
                String::new()
            }
        } else {
            String::new()
        };

        let unowned = GetWindow(hwnd, GW_OWNER)
            .map(|owner| owner.0.is_null())
            .unwrap_or(true);

        ctx.candidates.push(WindowCandidate {
            hwnd,
            title,
            minimized,
            unowned,
            area,
        });
        BOOL(1)
    }

    fn find_main_window_for_pid(pid: u32) -> Option<WindowCandidate> {
        let mut ctx = EnumContext {
            pids: collect_related_pids(pid),
            candidates: Vec::new(),
        };
        unsafe {
            let _ = EnumWindows(
                Some(enum_windows_proc),
                LPARAM(&mut ctx as *mut EnumContext as isize),
            );
        }
        ctx.candidates.into_iter().max_by_key(|c| {
            (
                !c.minimized,
                c.unowned,
                !c.title.is_empty(),
                c.area,
                c.title.len(),
            )
        })
    }

    fn resolve_explicit_window(pid: u32, raw_hwnd: u64) -> Option<WindowCandidate> {
        if raw_hwnd == 0 {
            return None;
        }
        let hwnd = HWND(raw_hwnd as usize as *mut c_void);
        let related_pids = collect_related_pids(pid);

        // SAFETY: Validates that `hwnd` still exists, is visible, and belongs to the target process tree.
        unsafe {
            if !IsWindow(Some(hwnd)).as_bool() || !IsWindowVisible(hwnd).as_bool() {
                return None;
            }
            let mut win_pid = 0u32;
            GetWindowThreadProcessId(hwnd, Some(&mut win_pid));
            if win_pid == 0 || !related_pids.contains(&win_pid) {
                return None;
            }

            let minimized = IsIconic(hwnd).as_bool();
            let mut rect = RECT::default();
            let area = if GetWindowRect(hwnd, &mut rect).is_ok() {
                let w = (rect.right - rect.left).max(0) as i64;
                let h = (rect.bottom - rect.top).max(0) as i64;
                w * h
            } else {
                0
            };

            let title_len = GetWindowTextLengthW(hwnd);
            let title = if title_len > 0 {
                let mut buf = vec![0u16; title_len as usize + 1];
                let copied = GetWindowTextW(hwnd, &mut buf);
                if copied > 0 {
                    String::from_utf16_lossy(&buf[..copied as usize])
                        .trim()
                        .to_string()
                } else {
                    String::new()
                }
            } else {
                String::new()
            };

            Some(WindowCandidate {
                hwnd,
                title,
                minimized,
                unowned: true,
                area,
            })
        }
    }

    pub fn capture_process_window_preview(
        pid: u32,
        window_hwnd: Option<u64>,
        max_width: u32,
    ) -> Vec<u8> {
        if pid == 0 {
            return encode_preview_packet(STATUS_NOT_FOUND, 0, 0, "", &[]);
        }
        let candidate = match window_hwnd.filter(|&h| h != 0) {
            Some(hwnd) => resolve_explicit_window(pid, hwnd),
            None => find_main_window_for_pid(pid),
        };
        let Some(candidate) = candidate else {
            return encode_preview_packet(STATUS_NOT_FOUND, 0, 0, "", &[]);
        };
        if candidate.minimized {
            return encode_preview_packet(STATUS_MINIMIZED, 0, 0, &candidate.title, &[]);
        }

        let mut rect = RECT::default();
        if unsafe { GetWindowRect(candidate.hwnd, &mut rect) }.is_err() {
            return encode_preview_packet(STATUS_CAPTURE_FAILED, 0, 0, &candidate.title, &[]);
        }
        let src_w = (rect.right - rect.left).max(0) as u32;
        let src_h = (rect.bottom - rect.top).max(0) as u32;
        let Some((dst_w, dst_h)) = compute_scaled_dimensions(src_w, src_h, max_width) else {
            return encode_preview_packet(STATUS_CAPTURE_FAILED, 0, 0, &candidate.title, &[]);
        };

        // SAFETY: All GDI objects are wrapped in RAII guards and released before function exit.
        unsafe {
            let screen_dc = ScreenDc(GetDC(None));
            if screen_dc.0.is_invalid() {
                return encode_preview_packet(STATUS_CAPTURE_FAILED, 0, 0, &candidate.title, &[]);
            }

            let src_dc = MemDc(CreateCompatibleDC(Some(screen_dc.0)));
            if src_dc.0.is_invalid() {
                return encode_preview_packet(STATUS_CAPTURE_FAILED, 0, 0, &candidate.title, &[]);
            }
            let src_bmp = OwnedBitmap(CreateCompatibleBitmap(
                screen_dc.0,
                src_w as i32,
                src_h as i32,
            ));
            if src_bmp.0.is_invalid() {
                return encode_preview_packet(STATUS_CAPTURE_FAILED, 0, 0, &candidate.title, &[]);
            }
            let _src_sel = SelectedObject {
                dc: src_dc.0,
                prev: SelectObject(src_dc.0, HGDIOBJ(src_bmp.0 .0)),
            };

            let mut captured = PrintWindow(
                candidate.hwnd,
                src_dc.0,
                PRINT_WINDOW_FLAGS(PW_RENDERFULLCONTENT),
            )
            .as_bool();
            if !captured {
                captured = PrintWindow(candidate.hwnd, src_dc.0, PRINT_WINDOW_FLAGS(0)).as_bool();
            }
            if !captured {
                return encode_preview_packet(STATUS_CAPTURE_FAILED, 0, 0, &candidate.title, &[]);
            }

            let dst_dc = MemDc(CreateCompatibleDC(Some(screen_dc.0)));
            if dst_dc.0.is_invalid() {
                return encode_preview_packet(STATUS_CAPTURE_FAILED, 0, 0, &candidate.title, &[]);
            }
            let dst_bmp = OwnedBitmap(CreateCompatibleBitmap(
                screen_dc.0,
                dst_w as i32,
                dst_h as i32,
            ));
            if dst_bmp.0.is_invalid() {
                return encode_preview_packet(STATUS_CAPTURE_FAILED, 0, 0, &candidate.title, &[]);
            }
            let _dst_sel = SelectedObject {
                dc: dst_dc.0,
                prev: SelectObject(dst_dc.0, HGDIOBJ(dst_bmp.0 .0)),
            };

            let _ = SetStretchBltMode(dst_dc.0, HALFTONE);
            let _ = SetBrushOrgEx(dst_dc.0, 0, 0, None);
            if !StretchBlt(
                dst_dc.0,
                0,
                0,
                dst_w as i32,
                dst_h as i32,
                Some(src_dc.0),
                0,
                0,
                src_w as i32,
                src_h as i32,
                SRCCOPY,
            )
            .as_bool()
            {
                return encode_preview_packet(STATUS_CAPTURE_FAILED, 0, 0, &candidate.title, &[]);
            }

            let mut bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: dst_w as i32,
                    biHeight: -(dst_h as i32), // top-down DIB
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };

            let mut pixels = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
            let scan_lines = GetDIBits(
                dst_dc.0,
                dst_bmp.0,
                0,
                dst_h as u32,
                Some(pixels.as_mut_ptr().cast::<c_void>()),
                &mut bmi,
                DIB_RGB_COLORS,
            );
            if scan_lines == 0 {
                return encode_preview_packet(STATUS_CAPTURE_FAILED, 0, 0, &candidate.title, &[]);
            }

            convert_bgra_to_opaque_rgba(&mut pixels);
            encode_preview_packet(STATUS_OK, dst_w, dst_h, &candidate.title, &pixels)
        }
    }
}

#[cfg(not(target_os = "windows"))]
mod imp {
    use super::{encode_preview_packet, STATUS_UNSUPPORTED};

    pub fn capture_process_window_preview(
        _pid: u32,
        _window_hwnd: Option<u64>,
        _max_width: u32,
    ) -> Vec<u8> {
        encode_preview_packet(STATUS_UNSUPPORTED, 0, 0, "", &[])
    }
}

pub use imp::capture_process_window_preview;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scales_preview_dimensions_within_budget_preserving_aspect() {
        assert_eq!(compute_scaled_dimensions(1920, 1080, 480), Some((480, 270)));
        assert_eq!(compute_scaled_dimensions(3840, 2160, 480), Some((480, 270)));
        assert_eq!(compute_scaled_dimensions(400, 300, 480), Some((400, 300)));
        assert_eq!(compute_scaled_dimensions(800, 1600, 480), Some((180, 360)));
        assert_eq!(compute_scaled_dimensions(0, 1080, 480), None);
    }

    #[test]
    fn encodes_packet_header_and_converts_bgra_to_rgba() {
        let mut pixels = vec![0x10, 0x20, 0x30, 0x00, 0xAA, 0xBB, 0xCC, 0x40];
        convert_bgra_to_opaque_rgba(&mut pixels);
        assert_eq!(pixels, vec![0x30, 0x20, 0x10, 0xFF, 0xCC, 0xBB, 0xAA, 0xFF]);

        let pkt = encode_preview_packet(STATUS_OK, 2, 1, "Live Stream", &pixels);
        assert_eq!(pkt[0], STATUS_OK);
        assert_eq!(u16::from_le_bytes([pkt[1], pkt[2]]), 2);
        assert_eq!(u16::from_le_bytes([pkt[3], pkt[4]]), 1);
        let title_len = u16::from_le_bytes([pkt[5], pkt[6]]) as usize;
        assert_eq!(&pkt[7..7 + title_len], b"Live Stream");
        assert_eq!(&pkt[7 + title_len..], pixels.as_slice());
    }
}
