//! A stable --wid parent. Only this child moves between the webview's parent
//! and our independent frame. All HWND changes run on Tauri's UI thread.
use super::*;
use session::{Control, Layout};

#[derive(Clone, Copy, Debug, Deserialize, PartialEq)]
pub struct Viewport {
    x: i32,
    y: i32,
    width: i32,
    height: i32,
}

#[cfg(windows)]
pub(super) use native::Surface;

#[cfg(windows)]
mod native {
    use super::*;
    use std::{cell::RefCell, collections::HashMap, sync::mpsc};
    use windows::{
        core::{w, Result as WinResult},
        Win32::{
            Foundation::{HINSTANCE, HWND, LPARAM, LRESULT, RECT, WPARAM},
            Graphics::Gdi::{
                GetMonitorInfoW, GetStockObject, MonitorFromWindow, BLACK_BRUSH, HBRUSH,
                MONITORINFO, MONITOR_DEFAULTTONEAREST,
            },
            System::LibraryLoader::GetModuleHandleW,
            UI::WindowsAndMessaging::*,
        },
    };

    type Callback = Box<dyn Fn(Control)>;
    thread_local! {
        static FRAMES: RefCell<HashMap<usize, Callback>> = RefCell::new(HashMap::new());
    }

    const CLASS: windows::core::PCWSTR = w!("KotobaLive.MediaFrame");
    const FRAME_STYLE: WINDOW_STYLE = WINDOW_STYLE(WS_OVERLAPPEDWINDOW.0 | WS_CLIPCHILDREN.0);

    // Never wait for the playback thread in WndProc. In particular, destroying
    // an mpv handle may itself need the parent thread to process messages.
    unsafe extern "system" fn frame_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        let action = match msg {
            WM_CLOSE => Some(Control::Close),
            WM_LBUTTONDBLCLK => Some(Control::ToggleFullscreen),
            WM_KEYDOWN if lp.0 & (1 << 30) == 0 => match wp.0 {
                0x1b => Some(Control::Fullscreen(false)),
                0x46 => Some(Control::ToggleFullscreen), // F
                0x20 => Some(Control::TogglePause),
                _ => None,
            },
            WM_SIZE if wp.0 != SIZE_MINIMIZED as usize => {
                if let Ok(host) = GetWindow(hwnd, GW_CHILD) {
                    let _ = fill_frame(host, hwnd);
                }
                None
            }
            WM_NCDESTROY => {
                FRAMES.with(|frames| frames.borrow_mut().remove(&(hwnd.0 as usize)));
                None
            }
            _ => None,
        };
        if let Some(action) = action {
            FRAMES.with(|frames| {
                if let Some(send) = frames.borrow().get(&(hwnd.0 as usize)) {
                    send(action);
                }
            });
            return LRESULT(0);
        }
        DefWindowProcW(hwnd, msg, wp, lp)
    }

    unsafe fn fill_frame(host: HWND, frame: HWND) -> WinResult<()> {
        let mut rect = RECT::default();
        GetClientRect(frame, &mut rect)?;
        SetWindowPos(
            host,
            Some(HWND_TOP),
            0,
            0,
            rect.right,
            rect.bottom,
            SWP_NOACTIVATE | SWP_SHOWWINDOW,
        )
    }

    fn ui<T: Send + 'static>(
        app: &AppHandle,
        f: impl FnOnce() -> WinResult<T> + Send + 'static,
    ) -> AppResult<T> {
        let (tx, rx) = mpsc::channel();
        app.run_on_main_thread(move || {
            let _ = tx.send(f());
        })?;
        rx.recv()
            .map_err(|_| AppError::Internal("Media UI thread stopped".into()))?
            .map_err(|e| AppError::Internal(format!("Video window: {e}")))
    }

    // Opaque values handed back to the owning UI thread, not pointers to Rust data.
    #[derive(Copy, Clone)]
    struct Windows {
        main: usize,
        host: usize,
        frame: usize,
    }

    pub(in crate::media) struct Surface {
        app: AppHandle,
        windows: Windows,
        viewport: Option<Viewport>,
        applied: Option<Viewport>,
        placement: Option<WINDOWPLACEMENT>,
    }

    impl Surface {
        pub fn new(app: &AppHandle, send: impl Fn(Control) + Send + 'static) -> AppResult<Self> {
            let main = app
                .get_webview_window("main")
                .ok_or_else(|| AppError::NotFound("main window".into()))?
                .hwnd()?
                .0 as usize;
            // SAFETY: registration, creation, and all subsequent mutations on the
            // UI thread. The host outlives mpv's child; no HWND comes from IPC.
            let windows = ui(app, move || unsafe {
                let instance = HINSTANCE(GetModuleHandleW(None)?.0);
                let class = WNDCLASSW {
                    style: CS_DBLCLKS,
                    lpfnWndProc: Some(frame_proc),
                    hInstance: instance,
                    hCursor: LoadCursorW(None, IDC_ARROW)?,
                    hbrBackground: HBRUSH(GetStockObject(BLACK_BRUSH).0),
                    lpszClassName: CLASS,
                    ..Default::default()
                };
                RegisterClassW(&class); // Already registered on later opens.
                let frame = CreateWindowExW(
                    WS_EX_APPWINDOW,
                    CLASS,
                    w!("KotobaLive · 本地媒体"),
                    FRAME_STYLE,
                    CW_USEDEFAULT,
                    CW_USEDEFAULT,
                    960,
                    580,
                    None,
                    None,
                    Some(instance),
                    None,
                )?;
                let host = CreateWindowExW(
                    WINDOW_EX_STYLE::default(),
                    w!("STATIC"),
                    w!("KotobaLive.Video"),
                    WS_CHILD | WS_CLIPCHILDREN | WS_CLIPSIBLINGS | WS_DISABLED,
                    0,
                    0,
                    640,
                    360,
                    Some(HWND(main as _)),
                    None,
                    Some(instance),
                    None,
                )
                .inspect_err(|_| {
                    let _ = DestroyWindow(frame);
                })?;
                FRAMES.with(|frames| frames.borrow_mut().insert(frame.0 as usize, Box::new(send)));
                Ok(Windows {
                    main,
                    host: host.0 as usize,
                    frame: frame.0 as usize,
                })
            })?;
            Ok(Self {
                app: app.clone(),
                windows,
                viewport: None,
                applied: None,
                placement: None,
            })
        }

        pub fn wid(&self) -> u32 {
            self.windows.host as u32
        }

        pub fn viewport(&mut self, viewport: Option<Viewport>, embedded: bool) -> AppResult<()> {
            // A previously clipped request may fit after a main-window resize.
            if embedded && self.applied != viewport {
                let windows = self.windows;
                self.applied = ui(&self.app, move || unsafe { windows.embed(viewport) })?;
            }
            self.viewport = viewport;
            Ok(())
        }

        pub fn present(&mut self, layout: Layout, fullscreen: bool) -> AppResult<()> {
            let windows = self.windows;
            let viewport = self.viewport;
            let mut restore = self.placement;
            // SAFETY: both parents and the host belong to the same DPI-aware UI
            // thread. The host remains WS_CHILD in every layout.
            (self.placement, self.applied) = ui(&self.app, move || unsafe {
                let main = HWND(windows.main as _);
                let frame = HWND(windows.frame as _);
                let host = HWND(windows.host as _);
                let embedded = layout == Layout::Embedded && !fullscreen;
                let parent = if embedded { main } else { frame };
                let old = GetParent(host)?;
                if old != parent {
                    let _ = ShowWindow(host, SW_HIDE);
                    SetParent(host, Some(parent))?;
                }
                if fullscreen && restore.is_none() {
                    let mut placement = WINDOWPLACEMENT {
                        length: std::mem::size_of::<WINDOWPLACEMENT>() as u32,
                        ..Default::default()
                    };
                    GetWindowPlacement(frame, &mut placement)?;
                    let monitor = MonitorFromWindow(old, MONITOR_DEFAULTTONEAREST);
                    let mut info = MONITORINFO {
                        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                        ..Default::default()
                    };
                    GetMonitorInfoW(monitor, &mut info).ok()?;
                    let r = info.rcMonitor;
                    SetWindowLongPtrW(frame, GWL_STYLE, (WS_POPUP | WS_CLIPCHILDREN).0 as isize);
                    SetWindowPos(
                        frame,
                        Some(HWND_TOP),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_FRAMECHANGED | SWP_SHOWWINDOW,
                    )?;
                    restore = Some(placement);
                } else if !fullscreen {
                    if let Some(mut placement) = restore.take() {
                        SetWindowLongPtrW(frame, GWL_STYLE, FRAME_STYLE.0 as isize);
                        if embedded {
                            placement.showCmd = SW_HIDE.0 as u32;
                        }
                        SetWindowPlacement(frame, &placement)?;
                        SetWindowPos(
                            frame,
                            None,
                            0,
                            0,
                            0,
                            0,
                            SWP_NOMOVE
                                | SWP_NOSIZE
                                | SWP_NOZORDER
                                | SWP_FRAMECHANGED
                                | SWP_NOACTIVATE,
                        )?;
                    }
                }
                let applied = if embedded {
                    let _ = ShowWindow(frame, SW_HIDE);
                    windows.embed(viewport)?
                } else {
                    let _ = ShowWindow(frame, SW_SHOW);
                    fill_frame(host, frame)?;
                    let _ = SetForegroundWindow(frame);
                    None
                };
                Ok((restore, applied))
            })?;
            Ok(())
        }
    }

    impl Windows {
        unsafe fn embed(self, viewport: Option<Viewport>) -> WinResult<Option<Viewport>> {
            let host = HWND(self.host as _);
            let mut client = RECT::default();
            GetClientRect(HWND(self.main as _), &mut client)?;
            if let Some(v) = viewport {
                let x = v.x.max(0);
                let y = v.y.max(0);
                let right = v.x.saturating_add(v.width).min(client.right);
                let bottom = v.y.saturating_add(v.height).min(client.bottom);
                if right > x && bottom > y {
                    let width = right - x;
                    let height = bottom - y;
                    SetWindowPos(
                        host,
                        Some(HWND_TOP),
                        x,
                        y,
                        width,
                        height,
                        SWP_NOACTIVATE | SWP_SHOWWINDOW,
                    )?;
                    return Ok(Some(Viewport {
                        x,
                        y,
                        width,
                        height,
                    }));
                }
            }
            let _ = ShowWindow(host, SW_HIDE);
            Ok(None)
        }
    }

    impl Drop for Surface {
        fn drop(&mut self) {
            let windows = self.windows;
            let _ = ui(&self.app, move || unsafe {
                let _ = DestroyWindow(HWND(windows.host as _));
                DestroyWindow(HWND(windows.frame as _))
            });
        }
    }
}

#[cfg(not(windows))]
pub(super) struct Surface;
#[cfg(not(windows))]
impl Surface {
    pub fn new(_: &AppHandle, _: impl Fn(Control) + Send + 'static) -> AppResult<Self> {
        Err(invalid("Native media windows require Windows"))
    }
    pub fn wid(&self) -> u32 {
        unreachable!()
    }
    pub fn viewport(&mut self, _: Option<Viewport>, _: bool) -> AppResult<()> {
        unreachable!()
    }
    pub fn present(&mut self, _: Layout, _: bool) -> AppResult<()> {
        unreachable!()
    }
}
