//! Real application icon extraction for Windows process/window audio targets.
//!
//! Resolution order per enumerated row:
//! 1. Window icon (`SendMessageTimeoutW(WM_GETICON)` with short budget + `GetClassLongPtrW`),
//!    kept strictly per-HWND so multi-window browsers / PWAs / Electron apps never clobber one
//!    another's icon or pollute the EXE cache.
//! 2. Executable icon (`ExtractIconExW`), cached by `(normalized_exe_path, mtime, file_size)`
//!    in a bounded 128-entry LRU cache. UWP host `ApplicationFrameHost.exe` skips EXE fallback so
//!    the frontend renders the clean default icon instead of a generic host glyph.
//!
//! Pixel conversion uses `DrawIconEx(DI_NORMAL)` onto pure black and pure white 32-bit top-down
//! DIBs so 32-bit ARGB icons, legacy 1bpp mask icons, and monochrome XOR icons share one
//! halo-free premultiplied resize -> straight RGBA -> PNG Data URL pipeline.

use std::collections::{HashMap, HashSet};
use std::ffi::{c_void, OsStr, OsString};
use std::io::Write;
use std::mem::size_of;
use std::os::windows::ffi::OsStrExt;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, UNIX_EPOCH};

use flate2::write::ZlibEncoder;
use flate2::{Compression, Crc};
use windows::Win32::Foundation::{HWND, LPARAM, WPARAM};
use windows::Win32::Graphics::Gdi::{
    CreateCompatibleDC, CreateDIBSection, DeleteDC, DeleteObject, GdiFlush, GetObjectW,
    SelectObject, BITMAP, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, DIB_RGB_COLORS, HBITMAP, HDC,
    HGDIOBJ,
};
use windows::Win32::UI::Shell::ExtractIconExW;
use windows::Win32::UI::WindowsAndMessaging::{
    DestroyIcon, DrawIconEx, GetClassLongPtrW, GetIconInfo, GetWindowThreadProcessId, IsWindow,
    SendMessageTimeoutW, DI_NORMAL, GCLP_HICON, GCLP_HICONSM, HICON, ICONINFO, ICON_BIG,
    ICON_SMALL, ICON_SMALL2, SMTO_ABORTIFHUNG, SMTO_BLOCK, WM_GETICON,
};
use windows_core::PCWSTR;

use crate::audio::AudioProcessSession;
use crate::storage::encode_base64;

/// 36×36 covers 18 CSS px cleanly up to 200% Windows DPI scaling without fuzzy upscaling.
const ICON_OUTPUT_SIZE: u32 = 36;
const MAX_SOURCE_ICON_DIM: u32 = 512;

const EXE_ICON_CACHE_CAPACITY: usize = 128;
const NEG_CACHE_CAPACITY: usize = 128;
const EXE_NEG_CACHE_TTL: Duration = Duration::from_secs(15);
const PATH_NEG_CACHE_TTL: Duration = Duration::from_secs(15);
const WINDOW_TIMEOUT_NEG_CACHE_TTL: Duration = Duration::from_secs(4);

const SEND_MESSAGE_TIMEOUT_MS: u32 = 40;
const ROUND_WINDOW_PROBE_BUDGET: Duration = Duration::from_millis(180);

struct OwnedIcon(HICON);

impl OwnedIcon {
    fn from_raw(icon: HICON) -> Option<Self> {
        if icon.is_invalid() || icon.0.is_null() {
            None
        } else {
            Some(Self(icon))
        }
    }

    fn raw(&self) -> HICON {
        self.0
    }
}

impl Drop for OwnedIcon {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: `OwnedIcon` only wraps icons owned by the caller (e.g. from `ExtractIconExW`).
            unsafe {
                let _ = DestroyIcon(self.0);
            }
        }
    }
}

struct OwnedBitmap(HBITMAP);

impl OwnedBitmap {
    fn from_raw(bmp: HBITMAP) -> Option<Self> {
        if bmp.is_invalid() || bmp.0.is_null() {
            None
        } else {
            Some(Self(bmp))
        }
    }

    fn raw(&self) -> HBITMAP {
        self.0
    }
}

impl Drop for OwnedBitmap {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: Owned GDI bitmap handle released once after deselection.
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0.0));
            }
        }
    }
}

struct OwnedMemDc(HDC);

impl OwnedMemDc {
    fn create_compatible() -> Option<Self> {
        // SAFETY: Passing `None` creates a memory DC compatible with the current screen.
        let dc = unsafe { CreateCompatibleDC(None) };
        if dc.is_invalid() || dc.0.is_null() {
            None
        } else {
            Some(Self(dc))
        }
    }

    fn raw(&self) -> HDC {
        self.0
    }
}

impl Drop for OwnedMemDc {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            // SAFETY: Releases memory DC created by `CreateCompatibleDC`.
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct SelectedObjectGuard {
    dc: HDC,
    prev: HGDIOBJ,
}

impl SelectedObjectGuard {
    fn select(dc: HDC, obj: HGDIOBJ) -> Option<Self> {
        // SAFETY: `dc` and `obj` are valid handles; previous object is restored on drop.
        let prev = unsafe { SelectObject(dc, obj) };
        if prev.is_invalid() || prev.0.is_null() {
            None
        } else {
            Some(Self { dc, prev })
        }
    }
}

impl Drop for SelectedObjectGuard {
    fn drop(&mut self) {
        // SAFETY: Restores the original GDI object before deleting the temporary bitmap/DC.
        unsafe {
            let _ = SelectObject(self.dc, self.prev);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) struct ExeFileIdentity {
    normalized_path: OsString,
    modified_nanos: Option<u128>,
    file_size: u64,
}

impl ExeFileIdentity {
    pub(crate) fn new(path: &OsStr, modified_nanos: Option<u128>, file_size: u64) -> Self {
        Self {
            normalized_path: normalize_windows_path(path),
            modified_nanos,
            file_size,
        }
    }

    fn from_path(path: &OsStr) -> Option<Self> {
        let meta = std::fs::metadata(path).ok()?;
        let modified_nanos = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos());
        Some(Self::new(path, modified_nanos, meta.len()))
    }
}

fn normalize_windows_path(path: &OsStr) -> OsString {
    use std::os::windows::ffi::OsStringExt;
    let lowered: Vec<u16> = path
        .encode_wide()
        .map(|u| {
            if (b'A' as u16..=b'Z' as u16).contains(&u) {
                u + 32
            } else {
                u
            }
        })
        .collect();
    OsString::from_wide(&lowered)
}

fn is_uwp_host_exe_path(path: &OsStr) -> bool {
    Path::new(path)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| name.eq_ignore_ascii_case("applicationframehost.exe"))
}

#[derive(Debug, Default)]
pub(crate) struct IconCache {
    tick: u64,
    exe_icons: HashMap<ExeFileIdentity, (u64, Arc<String>)>,
    exe_neg_cache: HashMap<OsString, Instant>,
    path_neg_cache: HashMap<u32, Instant>,
    window_timeout_neg_cache: HashMap<(u32, u64), Instant>,
}

impl IconCache {
    fn next_tick(&mut self) -> u64 {
        self.tick = self.tick.wrapping_add(1);
        self.tick
    }

    pub(crate) fn get_exe_icon(&mut self, identity: &ExeFileIdentity) -> Option<Arc<String>> {
        let tick = self.next_tick();
        if let Some((last_used, data_url)) = self.exe_icons.get_mut(identity) {
            *last_used = tick;
            return Some(Arc::clone(data_url));
        }
        None
    }

    pub(crate) fn insert_exe_icon(&mut self, identity: ExeFileIdentity, data_url: Arc<String>) {
        self.exe_neg_cache.remove(&identity.normalized_path);
        let tick = self.next_tick();
        if !self.exe_icons.contains_key(&identity) && self.exe_icons.len() >= EXE_ICON_CACHE_CAPACITY
        {
            if let Some(oldest_key) = self
                .exe_icons
                .iter()
                .min_by_key(|(_, (used, _))| *used)
                .map(|(k, _)| k.clone())
            {
                self.exe_icons.remove(&oldest_key);
            }
        }
        self.exe_icons.insert(identity, (tick, data_url));
    }

    pub(crate) fn is_exe_neg_cached(&mut self, path: &OsStr, now: Instant) -> bool {
        let key = normalize_windows_path(path);
        match self.exe_neg_cache.get(&key) {
            Some(&expires_at) if expires_at > now => true,
            Some(_) => {
                self.exe_neg_cache.remove(&key);
                false
            }
            None => false,
        }
    }

    pub(crate) fn mark_exe_failed(&mut self, path: &OsStr, now: Instant) {
        let key = normalize_windows_path(path);
        prune_expiring_map(&mut self.exe_neg_cache, now, NEG_CACHE_CAPACITY);
        self.exe_neg_cache.insert(key, now + EXE_NEG_CACHE_TTL);
    }

    pub(crate) fn is_path_neg_cached(&mut self, pid: u32, now: Instant) -> bool {
        match self.path_neg_cache.get(&pid) {
            Some(&expires_at) if expires_at > now => true,
            Some(_) => {
                self.path_neg_cache.remove(&pid);
                false
            }
            None => false,
        }
    }

    pub(crate) fn mark_path_failed(&mut self, pid: u32, now: Instant) {
        prune_expiring_map(&mut self.path_neg_cache, now, NEG_CACHE_CAPACITY);
        self.path_neg_cache.insert(pid, now + PATH_NEG_CACHE_TTL);
    }

    pub(crate) fn is_window_timed_out(&mut self, raw_pid: u32, hwnd: u64, now: Instant) -> bool {
        let key = (raw_pid, hwnd);
        match self.window_timeout_neg_cache.get(&key) {
            Some(&expires_at) if expires_at > now => true,
            Some(_) => {
                self.window_timeout_neg_cache.remove(&key);
                false
            }
            None => false,
        }
    }

    pub(crate) fn mark_window_timed_out(&mut self, raw_pid: u32, hwnd: u64, now: Instant) {
        prune_expiring_map(&mut self.window_timeout_neg_cache, now, NEG_CACHE_CAPACITY);
        self.window_timeout_neg_cache
            .insert((raw_pid, hwnd), now + WINDOW_TIMEOUT_NEG_CACHE_TTL);
    }

    pub(crate) fn prune_dead_pids(&mut self, live_pids: &HashSet<u32>, now: Instant) {
        self.path_neg_cache
            .retain(|pid, expires_at| *expires_at > now && live_pids.contains(pid));
        self.window_timeout_neg_cache
            .retain(|(pid, _), expires_at| *expires_at > now && live_pids.contains(pid));
        self.exe_neg_cache.retain(|_, expires_at| *expires_at > now);
    }
}

fn prune_expiring_map<K: Eq + std::hash::Hash + Clone>(
    map: &mut HashMap<K, Instant>,
    now: Instant,
    capacity: usize,
) {
    map.retain(|_, expires_at| *expires_at > now);
    if map.len() >= capacity {
        if let Some(oldest) = map
            .iter()
            .min_by_key(|(_, exp)| **exp)
            .map(|(k, _)| k.clone())
        {
            map.remove(&oldest);
        }
    }
}

fn global_icon_cache() -> &'static Mutex<IconCache> {
    static CACHE: OnceLock<Mutex<IconCache>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(IconCache::default()))
}

enum WindowProbeOutcome {
    Icon(Arc<String>),
    NoIcon,
    TimedOut { thread_id: u32 },
}

/// Populates `icon_data_url` on already-merged `AudioProcessSession` rows.
///
/// - Never holds the global cache mutex across Win32 window messaging or file I/O.
/// - Deduplicates window probes, path lookups, and EXE icon decodes within the same refresh round.
/// - Any extraction error gracefully leaves `icon_data_url = None`.
pub(crate) fn populate_process_icons<FPath>(
    sessions: &mut [AudioProcessSession],
    hwnd_raw_pids: &HashMap<u64, u32>,
    live_pids: &HashSet<u32>,
    query_image_path: FPath,
) where
    FPath: Fn(u32) -> Option<OsString>,
{
    populate_process_icons_with(
        sessions,
        hwnd_raw_pids,
        live_pids,
        global_icon_cache(),
        probe_window_icon,
        query_image_path,
        ExeFileIdentity::from_path,
        extract_exe_icon_data_url,
    );
}

#[allow(clippy::too_many_arguments)]
fn populate_process_icons_with<FWin, FPath, FMeta, FExe>(
    sessions: &mut [AudioProcessSession],
    hwnd_raw_pids: &HashMap<u64, u32>,
    live_pids: &HashSet<u32>,
    cache_mutex: &Mutex<IconCache>,
    probe_window: FWin,
    query_image_path: FPath,
    read_file_identity: FMeta,
    extract_exe_icon: FExe,
) where
    FWin: Fn(u64, u32, bool, &HashSet<u32>, &mut Duration) -> WindowProbeOutcome,
    FPath: Fn(u32) -> Option<OsString>,
    FMeta: Fn(&OsStr) -> Option<ExeFileIdentity>,
    FExe: Fn(&OsStr) -> Option<String>,
{
    if sessions.is_empty() {
        return;
    }

    let now = Instant::now();
    if let Ok(mut cache) = cache_mutex.lock() {
        cache.prune_dead_pids(live_pids, now);
    }

    let mut round_window_icons: HashMap<(u32, u64), Option<Arc<String>>> = HashMap::new();
    let mut round_pid_paths: HashMap<u32, Option<OsString>> = HashMap::new();
    let mut round_exe_icons: HashMap<OsString, Option<Arc<String>>> = HashMap::new();
    let mut timed_out_threads: HashSet<u32> = HashSet::new();
    let mut window_probe_spent = Duration::ZERO;

    for session in sessions.iter_mut() {
        let mut resolved: Option<Arc<String>> = None;
        let raw_pid = session
            .window_hwnd
            .and_then(|hwnd| hwnd_raw_pids.get(&hwnd).copied())
            .unwrap_or(session.pid);

        if let Some(hwnd) = session.window_hwnd.filter(|&h| h != 0) {
            let key = (raw_pid, hwnd);
            if let Some(cached_round) = round_window_icons.get(&key) {
                resolved = cached_round.clone();
            } else {
                let skip_msg_probe = window_probe_spent >= ROUND_WINDOW_PROBE_BUDGET
                    || cache_mutex
                        .lock()
                        .ok()
                        .is_some_and(|mut c| c.is_window_timed_out(raw_pid, hwnd, Instant::now()));

                let outcome = probe_window(
                    hwnd,
                    raw_pid,
                    skip_msg_probe,
                    &timed_out_threads,
                    &mut window_probe_spent,
                );
                let icon_opt = match outcome {
                    WindowProbeOutcome::Icon(url) => Some(url),
                    WindowProbeOutcome::NoIcon => None,
                    WindowProbeOutcome::TimedOut { thread_id } => {
                        if thread_id != 0 {
                            timed_out_threads.insert(thread_id);
                        }
                        if let Ok(mut c) = cache_mutex.lock() {
                            c.mark_window_timed_out(raw_pid, hwnd, Instant::now());
                        }
                        None
                    }
                };
                round_window_icons.insert(key, icon_opt.clone());
                resolved = icon_opt;
            }
        }

        if resolved.is_none() {
            let exe_path = resolve_pid_exe_path(
                raw_pid,
                cache_mutex,
                &mut round_pid_paths,
                &query_image_path,
            )
            .or_else(|| {
                if raw_pid != session.pid {
                    resolve_pid_exe_path(
                        session.pid,
                        cache_mutex,
                        &mut round_pid_paths,
                        &query_image_path,
                    )
                } else {
                    None
                }
            });

            if let Some(path) = exe_path {
                resolved = resolve_exe_icon_cached(
                    &path,
                    cache_mutex,
                    &mut round_exe_icons,
                    &read_file_identity,
                    &extract_exe_icon,
                );
            }
        }

        session.icon_data_url = resolved.map(|arc| (*arc).clone());
    }
}

fn resolve_pid_exe_path<FPath>(
    pid: u32,
    cache_mutex: &Mutex<IconCache>,
    round_pid_paths: &mut HashMap<u32, Option<OsString>>,
    query_image_path: &FPath,
) -> Option<OsString>
where
    FPath: Fn(u32) -> Option<OsString>,
{
    if let Some(cached) = round_pid_paths.get(&pid) {
        return cached.clone();
    }
    let neg_cached = cache_mutex
        .lock()
        .ok()
        .is_some_and(|mut c| c.is_path_neg_cached(pid, Instant::now()));
    if neg_cached {
        round_pid_paths.insert(pid, None);
        return None;
    }

    let path = query_image_path(pid);
    if path.is_none() {
        if let Ok(mut c) = cache_mutex.lock() {
            c.mark_path_failed(pid, Instant::now());
        }
    }
    round_pid_paths.insert(pid, path.clone());
    path
}

fn resolve_exe_icon_cached<FMeta, FExe>(
    exe_path: &OsStr,
    cache_mutex: &Mutex<IconCache>,
    round_exe_icons: &mut HashMap<OsString, Option<Arc<String>>>,
    read_file_identity: &FMeta,
    extract_exe_icon: &FExe,
) -> Option<Arc<String>>
where
    FMeta: Fn(&OsStr) -> Option<ExeFileIdentity>,
    FExe: Fn(&OsStr) -> Option<String>,
{
    if is_uwp_host_exe_path(exe_path) {
        return None;
    }
    let norm = normalize_windows_path(exe_path);
    if let Some(cached) = round_exe_icons.get(&norm) {
        return cached.clone();
    }

    let now = Instant::now();
    let identity = read_file_identity(exe_path);
    if let Some(ref id) = identity {
        if let Ok(mut c) = cache_mutex.lock() {
            if let Some(hit) = c.get_exe_icon(id) {
                round_exe_icons.insert(norm, Some(Arc::clone(&hit)));
                return Some(hit);
            }
            if c.is_exe_neg_cached(exe_path, now) {
                round_exe_icons.insert(norm, None);
                return None;
            }
        }
    } else if cache_mutex
        .lock()
        .ok()
        .is_some_and(|mut c| c.is_exe_neg_cached(exe_path, now))
    {
        round_exe_icons.insert(norm, None);
        return None;
    }

    // Perform Win32 icon extraction and PNG encoding completely outside the cache lock.
    let extracted = extract_exe_icon(exe_path).map(Arc::new);
    if let Ok(mut c) = cache_mutex.lock() {
        if let Some(ref url) = extracted {
            if let Some(id) = identity {
                c.insert_exe_icon(id, Arc::clone(url));
            }
        } else {
            c.mark_exe_failed(exe_path, Instant::now());
        }
    }

    round_exe_icons.insert(norm, extracted.clone());
    extracted
}

fn probe_window_icon(
    raw_hwnd: u64,
    expected_raw_pid: u32,
    skip_msg_probe: bool,
    timed_out_threads: &HashSet<u32>,
    window_probe_spent: &mut Duration,
) -> WindowProbeOutcome {
    let hwnd = HWND(raw_hwnd as usize as *mut c_void);
    // SAFETY: Read-only validation on candidate HWND before querying icon.
    if unsafe { !IsWindow(Some(hwnd)).as_bool() } {
        return WindowProbeOutcome::NoIcon;
    }

    let mut actual_pid = 0u32;
    let thread_id = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut actual_pid)) };
    if actual_pid == 0 || actual_pid != expected_raw_pid {
        return WindowProbeOutcome::NoIcon;
    }

    let mut msg_timed_out = false;
    if !skip_msg_probe && !timed_out_threads.contains(&thread_id) {
        for icon_kind in [ICON_SMALL2, ICON_SMALL, ICON_BIG] {
            if *window_probe_spent >= ROUND_WINDOW_PROBE_BUDGET {
                break;
            }
            let started = Instant::now();
            let mut result: usize = 0;
            // SAFETY: `SendMessageTimeoutW` bounds cross-process messaging latency; returned
            // `HICON` is borrowed from the target window and must never be passed to `DestroyIcon`.
            let sent = unsafe {
                SendMessageTimeoutW(
                    hwnd,
                    WM_GETICON,
                    WPARAM(icon_kind as usize),
                    LPARAM(0),
                    SMTO_ABORTIFHUNG | SMTO_BLOCK,
                    SEND_MESSAGE_TIMEOUT_MS,
                    Some(&mut result),
                )
            };
            *window_probe_spent += started.elapsed();

            if sent.0 == 0 {
                // First timeout or access failure short-circuits remaining WM_GETICON sizes.
                msg_timed_out = true;
                break;
            }
            if result != 0 {
                let hicon = HICON(result as *mut c_void);
                if let Some(url) = hicon_to_png_data_url(hicon) {
                    return WindowProbeOutcome::Icon(Arc::new(url));
                }
            }
        }
    }

    // Class icons do not require cross-process message dispatch and stay safe even after timeout.
    for index in [GCLP_HICONSM, GCLP_HICON] {
        // SAFETY: Read-only window class icon query; returned `HICON` is borrowed.
        let raw_ptr = unsafe { GetClassLongPtrW(hwnd, index) };
        if raw_ptr != 0 {
            let hicon = HICON(raw_ptr as *mut c_void);
            if let Some(url) = hicon_to_png_data_url(hicon) {
                return WindowProbeOutcome::Icon(Arc::new(url));
            }
        }
    }

    if msg_timed_out {
        WindowProbeOutcome::TimedOut { thread_id }
    } else {
        WindowProbeOutcome::NoIcon
    }
}

pub(crate) fn extract_exe_icon_data_url(exe_path: &OsStr) -> Option<String> {
    let wide: Vec<u16> = exe_path.encode_wide().chain(std::iter::once(0)).collect();
    let mut large_raw = HICON::default();
    let mut small_raw = HICON::default();
    // SAFETY: `wide` is null-terminated UTF-16. Returned icons are immediately wrapped in
    // `OwnedIcon` so `DestroyIcon` always runs on drop.
    let count = unsafe {
        ExtractIconExW(
            PCWSTR(wide.as_ptr()),
            0,
            Some(&mut large_raw),
            Some(&mut small_raw),
            1,
        )
    };
    let large_icon = OwnedIcon::from_raw(large_raw);
    let small_icon = OwnedIcon::from_raw(small_raw);
    if count == 0 || count == u32::MAX {
        return None;
    }

    large_icon
        .as_ref()
        .and_then(|icon| hicon_to_png_data_url(icon.raw()))
        .or_else(|| {
            small_icon
                .as_ref()
                .and_then(|icon| hicon_to_png_data_url(icon.raw()))
        })
}

/// Converts a borrowed or owned Win32 `HICON` into a 36×36 transparent PNG Data URL.
/// Never destroys `hicon`.
pub(crate) fn hicon_to_png_data_url(hicon: HICON) -> Option<String> {
    if hicon.is_invalid() || hicon.0.is_null() {
        return None;
    }

    let mut info = ICONINFO::default();
    // SAFETY: `GetIconInfo` allocates copies of `hbmColor`/`hbmMask` that caller must delete.
    unsafe { GetIconInfo(hicon, &mut info) }.ok()?;
    let color_bmp = OwnedBitmap::from_raw(info.hbmColor);
    let mask_bmp = OwnedBitmap::from_raw(info.hbmMask);

    let (src_w, src_h) = if let Some(ref bmp) = color_bmp {
        query_bitmap_dimensions(bmp.raw())?
    } else if let Some(ref bmp) = mask_bmp {
        let (w, double_h) = query_bitmap_dimensions(bmp.raw())?;
        (w, (double_h / 2).max(1))
    } else {
        return None;
    };

    if src_w == 0 || src_h == 0 || src_w > MAX_SOURCE_ICON_DIM || src_h > MAX_SOURCE_ICON_DIM {
        return None;
    }

    let black_bgra = render_icon_on_solid_bg(hicon, src_w, src_h, 0x00)?;
    let white_bgra = render_icon_on_solid_bg(hicon, src_w, src_h, 0xFF)?;

    let premul = recover_premultiplied_rgba_from_black_white_bgra(&black_bgra, &white_bgra)?;
    let mut resized = resize_premultiplied_rgba(
        &premul,
        src_w,
        src_h,
        ICON_OUTPUT_SIZE,
        ICON_OUTPUT_SIZE,
    );
    unpremultiply_rgba_in_place(&mut resized);
    encode_rgba_png_data_url(&resized, ICON_OUTPUT_SIZE, ICON_OUTPUT_SIZE)
}

fn query_bitmap_dimensions(bmp: HBITMAP) -> Option<(u32, u32)> {
    let mut bm = BITMAP::default();
    // SAFETY: `bm` has size `size_of::<BITMAP>()`.
    let bytes = unsafe {
        GetObjectW(
            HGDIOBJ(bmp.0),
            size_of::<BITMAP>() as i32,
            Some((&mut bm as *mut BITMAP).cast::<c_void>()),
        )
    };
    if bytes <= 0 || bm.bmWidth <= 0 || bm.bmHeight == 0 {
        return None;
    }
    Some((bm.bmWidth as u32, bm.bmHeight.unsigned_abs()))
}

fn render_icon_on_solid_bg(hicon: HICON, width: u32, height: u32, bg_byte: u8) -> Option<Vec<u8>> {
    let dc = OwnedMemDc::create_compatible()?;
    let bmi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: width as i32,
            // Negative height requests a top-down DIB so row 0 is the top edge.
            biHeight: -(height as i32),
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };

    let mut bits_ptr: *mut c_void = std::ptr::null_mut();
    // SAFETY: Creates a 32bpp top-down DIB section whose pixel buffer stays valid while `bmp` lives.
    let raw_bmp = unsafe {
        CreateDIBSection(Some(dc.raw()), &bmi, DIB_RGB_COLORS, &mut bits_ptr, None, 0)
    }
    .ok()?;
    let bmp = OwnedBitmap::from_raw(raw_bmp)?;
    if bits_ptr.is_null() {
        return None;
    }

    let _selected = SelectedObjectGuard::select(dc.raw(), HGDIOBJ(bmp.raw().0))?;
    let byte_len = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;

    // SAFETY: `CreateDIBSection` guarantees `width * height * 4` bytes at `bits_ptr`.
    unsafe {
        std::ptr::write_bytes(bits_ptr.cast::<u8>(), bg_byte, byte_len);
        DrawIconEx(
            dc.raw(),
            0,
            0,
            hicon,
            width as i32,
            height as i32,
            0,
            None,
            DI_NORMAL,
        )
        .ok()?;
        let _ = GdiFlush();
        let slice = std::slice::from_raw_parts(bits_ptr.cast::<u8>(), byte_len);
        Some(slice.to_vec())
    }
}

/// Recovers premultiplied RGBA8 pixels from `DrawIconEx(DI_NORMAL)` composites over pure black
/// (`0x00`) and pure white (`0xFF`) BGRA backgrounds.
///
/// For standard alpha-blended or masked pixels:
/// `black = C_premul`, `white = C_premul + (255 - A)` => `A = 255 - (white - black)`.
/// For monochrome XOR "invert background" pixels (`white < black`), maps to an opaque neutral gray
/// `(128, 128, 128, 255)` that stays legible on both light and dark UI themes.
///
/// Returns `None` if every pixel is completely transparent.
pub(crate) fn recover_premultiplied_rgba_from_black_white_bgra(
    black_bgra: &[u8],
    white_bgra: &[u8],
) -> Option<Vec<u8>> {
    if black_bgra.len() != white_bgra.len() || black_bgra.len() % 4 != 0 || black_bgra.is_empty() {
        return None;
    }

    let mut out = vec![0u8; black_bgra.len()];
    let mut any_visible = false;

    for ((b_px, w_px), dst) in black_bgra
        .chunks_exact(4)
        .zip(white_bgra.chunks_exact(4))
        .zip(out.chunks_exact_mut(4))
    {
        let (bb, bg, br) = (b_px[0], b_px[1], b_px[2]);
        let (wb, wg, wr) = (w_px[0], w_px[1], w_px[2]);

        // Detect monochrome XOR inversion pixels (bright on black, dark on white).
        if bb > wb.saturating_add(8) || bg > wg.saturating_add(8) || br > wr.saturating_add(8) {
            dst[0] = 128;
            dst[1] = 128;
            dst[2] = 128;
            dst[3] = 255;
            any_visible = true;
            continue;
        }

        let inv_r = wr.saturating_sub(br) as u32;
        let inv_g = wg.saturating_sub(bg) as u32;
        let inv_b = wb.saturating_sub(bb) as u32;
        let avg_inv = (inv_r + inv_g + inv_b + 1) / 3;
        let alpha = 255u32.saturating_sub(avg_inv) as u8;

        if alpha == 0 {
            dst.fill(0);
        } else {
            any_visible = true;
            dst[0] = br.min(alpha);
            dst[1] = bg.min(alpha);
            dst[2] = bb.min(alpha);
            dst[3] = alpha;
        }
    }

    if any_visible {
        Some(out)
    } else {
        None
    }
}

/// Resizes premultiplied RGBA8 pixels without dark edge halos.
/// Uses area averaging when downscaling and bilinear filtering when upscaling.
pub(crate) fn resize_premultiplied_rgba(
    src: &[u8],
    src_w: u32,
    src_h: u32,
    dst_w: u32,
    dst_h: u32,
) -> Vec<u8> {
    if src_w == dst_w && src_h == dst_h {
        return src.to_vec();
    }

    let mut dst = vec![0u8; (dst_w * dst_h * 4) as usize];
    let sw = src_w as usize;
    let sh = src_h as usize;
    let dw = dst_w as usize;
    let dh = dst_h as usize;

    let scale_x = src_w as f32 / dst_w as f32;
    let scale_y = src_h as f32 / dst_h as f32;

    if src_w >= dst_w && src_h >= dst_h {
        // Box / area filter for sharp downscaling.
        for dy in 0..dh {
            let y0 = dy as f32 * scale_y;
            let y1 = (dy + 1) as f32 * scale_y;
            let sy_start = (y0.floor() as usize).min(sh - 1);
            let sy_end = (y1.ceil() as usize).min(sh).max(sy_start + 1);

            for dx in 0..dw {
                let x0 = dx as f32 * scale_x;
                let x1 = (dx + 1) as f32 * scale_x;
                let sx_start = (x0.floor() as usize).min(sw - 1);
                let sx_end = (x1.ceil() as usize).min(sw).max(sx_start + 1);

                let mut acc = [0.0f32; 4];
                let mut total_w = 0.0f32;

                for sy in sy_start..sy_end {
                    let wy = (y1.min((sy + 1) as f32) - y0.max(sy as f32)).max(0.0);
                    if wy <= 0.0 {
                        continue;
                    }
                    for sx in sx_start..sx_end {
                        let wx = (x1.min((sx + 1) as f32) - x0.max(sx as f32)).max(0.0);
                        let w = wx * wy;
                        if w <= 0.0 {
                            continue;
                        }
                        let off = (sy * sw + sx) * 4;
                        acc[0] += src[off] as f32 * w;
                        acc[1] += src[off + 1] as f32 * w;
                        acc[2] += src[off + 2] as f32 * w;
                        acc[3] += src[off + 3] as f32 * w;
                        total_w += w;
                    }
                }

                let dst_off = (dy * dw + dx) * 4;
                if total_w > 0.0 {
                    let a = (acc[3] / total_w).round().clamp(0.0, 255.0) as u8;
                    dst[dst_off] = ((acc[0] / total_w).round().clamp(0.0, 255.0) as u8).min(a);
                    dst[dst_off + 1] = ((acc[1] / total_w).round().clamp(0.0, 255.0) as u8).min(a);
                    dst[dst_off + 2] = ((acc[2] / total_w).round().clamp(0.0, 255.0) as u8).min(a);
                    dst[dst_off + 3] = a;
                }
            }
        }
    } else {
        // Bilinear interpolation in premultiplied space for clean upscaling.
        for dy in 0..dh {
            let fy = ((dy as f32 + 0.5) * scale_y - 0.5).clamp(0.0, (sh - 1) as f32);
            let y0 = fy.floor() as usize;
            let y1 = (y0 + 1).min(sh - 1);
            let ty = fy - y0 as f32;

            for dx in 0..dw {
                let fx = ((dx as f32 + 0.5) * scale_x - 0.5).clamp(0.0, (sw - 1) as f32);
                let x0 = fx.floor() as usize;
                let x1 = (x0 + 1).min(sw - 1);
                let tx = fx - x0 as f32;

                let w00 = (1.0 - tx) * (1.0 - ty);
                let w10 = tx * (1.0 - ty);
                let w01 = (1.0 - tx) * ty;
                let w11 = tx * ty;

                let o00 = (y0 * sw + x0) * 4;
                let o10 = (y0 * sw + x1) * 4;
                let o01 = (y1 * sw + x0) * 4;
                let o11 = (y1 * sw + x1) * 4;

                let mut ch = [0u8; 4];
                for c in 0..4 {
                    let v = src[o00 + c] as f32 * w00
                        + src[o10 + c] as f32 * w10
                        + src[o01 + c] as f32 * w01
                        + src[o11 + c] as f32 * w11;
                    ch[c] = v.round().clamp(0.0, 255.0) as u8;
                }

                let dst_off = (dy * dw + dx) * 4;
                let a = ch[3];
                dst[dst_off] = ch[0].min(a);
                dst[dst_off + 1] = ch[1].min(a);
                dst[dst_off + 2] = ch[2].min(a);
                dst[dst_off + 3] = a;
            }
        }
    }

    dst
}

pub(crate) fn unpremultiply_rgba_in_place(rgba: &mut [u8]) {
    for px in rgba.chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            px[0] = 0;
            px[1] = 0;
            px[2] = 0;
        } else if a < 255 {
            let a_u32 = a as u32;
            let half = a_u32 / 2;
            px[0] = ((px[0] as u32 * 255 + half) / a_u32).min(255) as u8;
            px[1] = ((px[1] as u32 * 255 + half) / a_u32).min(255) as u8;
            px[2] = ((px[2] as u32 * 255 + half) / a_u32).min(255) as u8;
        }
    }
}

/// Minimal zero-extra-dependency RGBA8 PNG encoder backed by `flate2`.
pub(crate) fn encode_rgba_png(rgba: &[u8], width: u32, height: u32) -> Option<Vec<u8>> {
    let row_bytes = (width as usize).checked_mul(4)?;
    let expected = row_bytes.checked_mul(height as usize)?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return None;
    }

    let mut zlib = ZlibEncoder::new(Vec::new(), Compression::fast());
    for row in rgba.chunks_exact(row_bytes) {
        zlib.write_all(&[0u8]).ok()?; // Filter type 0 (None)
        zlib.write_all(row).ok()?;
    }
    let idat = zlib.finish().ok()?;

    let mut png = Vec::with_capacity(64 + idat.len());
    png.extend_from_slice(&[0x89, b'P', b'N', b'G', 0x0D, 0x0A, 0x1A, 0x0A]);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type RGBA
    ihdr[10] = 0; // compression method
    ihdr[11] = 0; // filter method
    ihdr[12] = 0; // interlace method
    write_png_chunk(&mut png, b"IHDR", &ihdr);
    write_png_chunk(&mut png, b"IDAT", &idat);
    write_png_chunk(&mut png, b"IEND", &[]);

    Some(png)
}

fn write_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let mut crc = Crc::new();
    crc.update(chunk_type);
    crc.update(data);
    out.extend_from_slice(&crc.sum().to_be_bytes());
}

pub(crate) fn encode_rgba_png_data_url(rgba: &[u8], width: u32, height: u32) -> Option<String> {
    let png = encode_rgba_png(rgba, width, height)?;
    Some(format!("data:image/png;base64,{}", encode_base64(&png)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tauri::image::Image;

    fn bgra_over(r: u8, g: u8, b: u8, a: u8, bg: u8) -> [u8; 4] {
        let blend = |fg: u8| -> u8 {
            ((fg as u32 * a as u32 + bg as u32 * (255 - a as u32) + 127) / 255) as u8
        };
        [blend(b), blend(g), blend(r), 255]
    }

    #[test]
    fn recovers_semitransparent_masked_and_monochrome_xor_pixels_and_encodes_valid_png() {
        // 2x2 test pattern covering:
        // (0,0) top-left: semi-transparent red edge (R=240, G=40, B=60, A=128) -> no dark halo
        // (1,0) top-right: fully transparent masked pixel (A=0)
        // (0,1) bottom-left: opaque pure black pixel (R=0, G=0, B=0, A=255)
        // (1,1) bottom-right: monochrome XOR invert pixel (255 on black, 0 on white) -> opaque gray
        let mut black_bgra = Vec::new();
        let mut white_bgra = Vec::new();

        // (0,0)
        black_bgra.extend_from_slice(&bgra_over(240, 40, 60, 128, 0));
        white_bgra.extend_from_slice(&bgra_over(240, 40, 60, 128, 255));
        // (1,0)
        black_bgra.extend_from_slice(&bgra_over(0, 0, 0, 0, 0));
        white_bgra.extend_from_slice(&bgra_over(0, 0, 0, 0, 255));
        // (0,1)
        black_bgra.extend_from_slice(&bgra_over(0, 0, 0, 255, 0));
        white_bgra.extend_from_slice(&bgra_over(0, 0, 0, 255, 255));
        // (1,1) monochrome XOR invert
        black_bgra.extend_from_slice(&[255, 255, 255, 255]);
        white_bgra.extend_from_slice(&[0, 0, 0, 255]);

        let mut rgba = recover_premultiplied_rgba_from_black_white_bgra(&black_bgra, &white_bgra)
            .expect("should recover visible pixels");
        unpremultiply_rgba_in_place(&mut rgba);

        let png = encode_rgba_png(&rgba, 2, 2).expect("should encode PNG");
        let decoded = Image::from_bytes(&png).expect("tauri PNG decoder should accept output");
        assert_eq!(decoded.width(), 2);
        assert_eq!(decoded.height(), 2);

        let px = decoded.rgba();
        // Top-left (0,0): verifies top-down orientation and halo-free unpremultiplied color
        assert!((px[0] as i32 - 240).abs() <= 3, "red={}", px[0]);
        assert!((px[1] as i32 - 40).abs() <= 3, "green={}", px[1]);
        assert!((px[2] as i32 - 60).abs() <= 3, "blue={}", px[2]);
        assert!((px[3] as i32 - 128).abs() <= 2, "alpha={}", px[3]);

        // Top-right (1,0): fully transparent with zeroed RGB
        assert_eq!(&px[4..8], &[0, 0, 0, 0]);

        // Bottom-left (0,1): opaque black preserved
        assert_eq!(&px[8..12], &[0, 0, 0, 255]);

        // Bottom-right (1,1): monochrome XOR mapped to opaque neutral gray
        assert_eq!(&px[12..16], &[128, 128, 128, 255]);
    }

    #[test]
    fn premultiplied_resize_avoids_dark_halo_on_transparent_border() {
        // 2x1: opaque white next to fully transparent black (0,0,0,0)
        let src = [255, 255, 255, 255, 0, 0, 0, 0];
        let mut resized = resize_premultiplied_rgba(&src, 2, 1, 1, 1);
        unpremultiply_rgba_in_place(&mut resized);
        // After unpremultiplying, RGB must stay pure white (~255), never darkened to 128.
        assert_eq!(resized[0], 255);
        assert_eq!(resized[1], 255);
        assert_eq!(resized[2], 255);
        assert!((resized[3] as i32 - 128).abs() <= 1);
    }

    #[test]
    fn exe_icon_cache_tracks_file_identity_lru_and_neg_cache_expiry() {
        let mut cache = IconCache::default();
        let now = Instant::now();
        let path = OsStr::new(r"C:\Apps\Demo.exe");
        let id_v1 = ExeFileIdentity::new(path, Some(1_000), 4096);
        let id_v2 = ExeFileIdentity::new(path, Some(2_000), 4096);

        // Negative cache blocks immediate retry and expires cleanly.
        cache.mark_exe_failed(path, now);
        assert!(cache.is_exe_neg_cached(path, now + Duration::from_secs(1)));
        assert!(!cache.is_exe_neg_cached(path, now + EXE_NEG_CACHE_TTL + Duration::from_secs(1)));

        // Positive entry matches case-insensitively on same metadata, misses when file changes.
        cache.insert_exe_icon(id_v1.clone(), Arc::new("data:image/png;base64,AAA".into()));
        let same_lower = ExeFileIdentity::new(OsStr::new(r"c:\apps\demo.exe"), Some(1_000), 4096);
        assert_eq!(
            cache.get_exe_icon(&same_lower).as_deref().map(String::as_str),
            Some("data:image/png;base64,AAA")
        );
        assert!(cache.get_exe_icon(&id_v2).is_none());

        // Bounded capacity evicts LRU entry.
        for i in 0..(EXE_ICON_CACHE_CAPACITY + 5) {
            let p = OsString::from(format!(r"C:\Apps\App{i}.exe"));
            cache.insert_exe_icon(
                ExeFileIdentity::new(&p, Some(i as u128), 100),
                Arc::new(format!("data:image/png;base64,{i}")),
            );
        }
        assert!(cache.exe_icons.len() <= EXE_ICON_CACHE_CAPACITY);
    }

    #[test]
    fn preserves_distinct_window_icons_and_deduplicates_exe_fallback_extraction() {
        use std::sync::atomic::{AtomicUsize, Ordering};

        let cache = Mutex::new(IconCache::default());
        let live_pids = HashSet::from([100, 200, 300]);
        let hwnd_raw_pids = HashMap::from([(0x101, 100), (0x102, 100), (0x201, 200), (0x202, 200), (0x301, 300)]);
        let exe_calls = AtomicUsize::new(0);

        let mut sessions = vec![
            // Same PID (browser + PWA) returning two distinct window icons
            AudioProcessSession {
                pid: 100,
                window_hwnd: Some(0x101),
                process_name: "chrome.exe".into(),
                display_name: "Google Chrome".into(),
                is_active: true,
                has_audio_session: true,
                icon_data_url: None,
            },
            AudioProcessSession {
                pid: 100,
                window_hwnd: Some(0x102),
                process_name: "chrome.exe".into(),
                display_name: "YouTube Music PWA".into(),
                is_active: true,
                has_audio_session: true,
                icon_data_url: None,
            },
            // Same PID with two windows lacking window icons -> EXE extracted only once
            AudioProcessSession {
                pid: 200,
                window_hwnd: Some(0x201),
                process_name: "player.exe".into(),
                display_name: "Player Window 1".into(),
                is_active: false,
                has_audio_session: false,
                icon_data_url: None,
            },
            AudioProcessSession {
                pid: 200,
                window_hwnd: Some(0x202),
                process_name: "player.exe".into(),
                display_name: "Player Window 2".into(),
                is_active: false,
                has_audio_session: false,
                icon_data_url: None,
            },
            // UWP ApplicationFrameHost window with no window icon -> stays None (no generic host icon)
            AudioProcessSession {
                pid: 300,
                window_hwnd: Some(0x301),
                process_name: "ApplicationFrameHost.exe".into(),
                display_name: "Store App".into(),
                is_active: false,
                has_audio_session: false,
                icon_data_url: None,
            },
        ];

        populate_process_icons_with(
            &mut sessions,
            &hwnd_raw_pids,
            &live_pids,
            &cache,
            |hwnd, _raw_pid, _skip, _timed_out, _spent| match hwnd {
                0x101 => WindowProbeOutcome::Icon(Arc::new("data:image/png;base64,CHROME".into())),
                0x102 => WindowProbeOutcome::Icon(Arc::new("data:image/png;base64,YTM".into())),
                _ => WindowProbeOutcome::NoIcon,
            },
            |pid| match pid {
                100 => Some(OsString::from(r"C:\Program Files\Chrome\chrome.exe")),
                200 => Some(OsString::from(r"C:\Apps\Player\player.exe")),
                300 => Some(OsString::from(r"C:\Windows\System32\ApplicationFrameHost.exe")),
                _ => None,
            },
            |path| Some(ExeFileIdentity::new(path, Some(12345), 9999)),
            |_path| {
                exe_calls.fetch_add(1, Ordering::Relaxed);
                Some("data:image/png;base64,PLAYER_EXE".into())
            },
        );

        assert_eq!(sessions[0].icon_data_url.as_deref(), Some("data:image/png;base64,CHROME"));
        assert_eq!(sessions[1].icon_data_url.as_deref(), Some("data:image/png;base64,YTM"));
        assert_eq!(sessions[2].icon_data_url.as_deref(), Some("data:image/png;base64,PLAYER_EXE"));
        assert_eq!(sessions[3].icon_data_url.as_deref(), Some("data:image/png;base64,PLAYER_EXE"));
        assert_eq!(sessions[4].icon_data_url, None);
        assert_eq!(exe_calls.load(Ordering::Relaxed), 1);

        // Window icons must never pollute the EXE cache.
        let exe_id = ExeFileIdentity::new(OsStr::new(r"C:\Program Files\Chrome\chrome.exe"), Some(12345), 9999);
        assert!(cache.lock().unwrap().get_exe_icon(&exe_id).is_none());
    }

    #[test]
    fn extracts_real_icon_from_windows_system_executable_without_handle_leaks() {
        use windows::Win32::System::Threading::{
            GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS,
        };

        let candidates: Vec<&str> = [
            r"C:\Windows\explorer.exe",
            r"C:\Windows\System32\notepad.exe",
            r"C:\Windows\System32\cmd.exe",
            r"C:\Windows\regedit.exe",
            r"C:\Windows\System32\mspaint.exe",
        ]
        .into_iter()
        .filter(|p| Path::new(p).exists())
        .collect();
        assert!(
            !candidates.is_empty(),
            "expected at least one standard Windows executable to exist"
        );

        // Warm up once before measuring baseline GDI/USER handle counts.
        let mut extracted_count = 0usize;
        for &candidate in &candidates {
            if let Some(data_url) = extract_exe_icon_data_url(OsStr::new(candidate)) {
                let b64 = data_url
                    .strip_prefix("data:image/png;base64,")
                    .expect("valid PNG data URL prefix");
                let png_bytes = decode_base64_for_test(b64);
                let decoded = Image::from_bytes(&png_bytes)
                    .expect("extracted system EXE icon must decode as valid PNG");
                assert_eq!(decoded.width(), ICON_OUTPUT_SIZE);
                assert_eq!(decoded.height(), ICON_OUTPUT_SIZE);
                assert!(
                    decoded.rgba().chunks_exact(4).any(|px| px[3] > 0),
                    "decoded icon for {candidate} must have visible pixels"
                );
                extracted_count += 1;
            }
        }
        assert!(
            extracted_count >= 1,
            "expected to extract a real PNG icon from at least one standard Windows executable"
        );

        let proc_handle = unsafe { GetCurrentProcess() };
        let gdi_before = unsafe { GetGuiResources(proc_handle, GR_GDIOBJECTS) };
        let user_before = unsafe { GetGuiResources(proc_handle, GR_USEROBJECTS) };

        let rounds = 10usize;
        let started = Instant::now();
        for _ in 0..rounds {
            for &candidate in &candidates {
                let _ = extract_exe_icon_data_url(OsStr::new(candidate));
            }
        }
        let elapsed_ms = started.elapsed().as_millis();

        let gdi_after = unsafe { GetGuiResources(proc_handle, GR_GDIOBJECTS) };
        let user_after = unsafe { GetGuiResources(proc_handle, GR_USEROBJECTS) };

        eprintln!(
            "[stage4-exe-stress] candidates={} extracted={} rounds={} total_ms={} gdi={}->{} user={}->{}",
            candidates.len(),
            extracted_count,
            rounds,
            elapsed_ms,
            gdi_before,
            gdi_after,
            user_before,
            user_after
        );

        assert!(
            gdi_after <= gdi_before + 2,
            "GDI handle leak detected across {rounds} extraction rounds: {gdi_before} -> {gdi_after}"
        );
        assert!(
            user_after <= user_before + 2,
            "USER handle leak detected across {rounds} extraction rounds: {user_before} -> {user_after}"
        );
    }

    fn decode_base64_for_test(input: &str) -> Vec<u8> {
        let mut out = Vec::with_capacity(input.len() * 3 / 4);
        let mut buf: u32 = 0;
        let mut bits: u8 = 0;
        for b in input.bytes() {
            if b == b'=' {
                break;
            }
            let val = match b {
                b'A'..=b'Z' => b - b'A',
                b'a'..=b'z' => b - b'a' + 26,
                b'0'..=b'9' => b - b'0' + 52,
                b'+' => 62,
                b'/' => 63,
                _ => continue,
            };
            buf = (buf << 6) | (val as u32);
            bits += 6;
            if bits >= 8 {
                bits -= 8;
                out.push(((buf >> bits) & 0xFF) as u8);
            }
        }
        out
    }
}
