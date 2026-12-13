use super::*;
use libloading::Library;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::{ptr, sync::OnceLock};

type Handle = *mut c_void;
type Str = *const c_char;
type Set = unsafe extern "C" fn(Handle, Str, Str) -> c_int;

struct Api {
    create: unsafe extern "C" fn() -> Handle,
    init: unsafe extern "C" fn(Handle) -> c_int,
    option: Set,
    set: Set,
    get: unsafe extern "C" fn(Handle, Str) -> *mut c_char,
    property: unsafe extern "C" fn(Handle, Str, c_int, Handle) -> c_int,
    observe: unsafe extern "C" fn(Handle, u64, Str, c_int) -> c_int,
    free: unsafe extern "C" fn(Handle),
    command: unsafe extern "C" fn(Handle, *const Str) -> c_int,
    wait: unsafe extern "C" fn(Handle, f64) -> *const Event,
    destroy: unsafe extern "C" fn(Handle),
    _lib: Library,
}
// Stable prefix of mpv_event. Data belongs to libmpv until the next wait.
#[repr(C)]
struct Event {
    id: c_int,
    error: c_int,
    userdata: u64,
}
static API: OnceLock<Api> = OnceLock::new();

pub(super) fn loaded() -> bool {
    API.get().is_some()
}

impl Api {
    fn shared() -> AppResult<&'static Self> {
        // On Windows a real VO registers native callbacks/classes in the DLL.
        // Unloading and reloading between handles crashes on the next video open.
        // Pin only a successfully resolved API, so a missing runtime is retryable.
        if let Some(api) = API.get() {
            return Ok(api);
        }
        let api = Self::load(&source::runtime("libmpv-2.dll")?)?;
        Ok(API.get_or_init(|| api))
    }

    fn load(path: &std::path::Path) -> AppResult<Self> {
        let err = |e: libloading::Error| AppError::Internal(format!("libmpv: {e}"));
        // SAFETY: resolve the stable libmpv client ABI from the configured runtime.
        // The library outlives the handle and every function pointer.
        unsafe {
            let lib = Library::new(path).map_err(err)?;
            Ok(Self {
                create: *lib.get(b"mpv_create").map_err(err)?,
                init: *lib.get(b"mpv_initialize").map_err(err)?,
                option: *lib.get(b"mpv_set_option_string").map_err(err)?,
                set: *lib.get(b"mpv_set_property_string").map_err(err)?,
                get: *lib.get(b"mpv_get_property_string").map_err(err)?,
                property: *lib.get(b"mpv_get_property").map_err(err)?,
                observe: *lib.get(b"mpv_observe_property").map_err(err)?,
                free: *lib.get(b"mpv_free").map_err(err)?,
                command: *lib.get(b"mpv_command").map_err(err)?,
                wait: *lib.get(b"mpv_wait_event").map_err(err)?,
                destroy: *lib.get(b"mpv_terminate_destroy").map_err(err)?,
                _lib: lib,
            })
        }
    }
}
// Resolve the ABI without initializing a video output or pinning the DLL.
pub(super) fn probe(path: &std::path::Path) -> AppResult<()> {
    Api::load(path).map(drop)
}

// Owned by the playback thread. No cross-thread client calls or concurrent Drop.
pub(super) struct Player {
    api: &'static Api,
    h: Handle,
    // (ffprobe stream index, mpv aid)
    audio: Vec<(u32, String)>,
}

impl Drop for Player {
    fn drop(&mut self) {
        unsafe { (self.api.destroy)(self.h) }
    }
}
fn check(code: i32, op: &str) -> AppResult<()> {
    if code < 0 {
        Err(AppError::Internal(format!("libmpv {op}: {code}")))
    } else {
        Ok(())
    }
}
fn c(s: &str) -> AppResult<CString> {
    CString::new(s).map_err(|_| invalid("Unexpected NUL"))
}

#[derive(Default)]
pub(super) struct Changes {
    pub closed: bool,
    pub properties: bool,
    pub resize: bool,
    pub restart: bool,
}

impl Player {
    pub fn set(&self, k: &str, v: &str) -> AppResult<()> {
        check(
            unsafe { (self.api.set)(self.h, c(k)?.as_ptr(), c(v)?.as_ptr()) },
            k,
        )
    }

    pub fn number(&self, key: &CStr) -> Option<f64> {
        let mut value = 0.0_f64;
        // MPV_FORMAT_DOUBLE writes into the caller's buffer without allocating a string.
        let result = unsafe {
            (self.api.property)(self.h, key.as_ptr(), 5, ptr::addr_of_mut!(value).cast())
        };
        (result >= 0 && value.is_finite()).then_some(value)
    }

    pub fn position(&self) -> Option<u64> {
        self.number(c"time-pos").map(|v| (v * 1000.).round() as u64)
    }

    pub fn flag(&self, key: &CStr) -> bool {
        // MPV_FORMAT_FLAG is an int in the client ABI.
        let mut value: c_int = 0;
        let result = unsafe {
            (self.api.property)(self.h, key.as_ptr(), 3, ptr::addr_of_mut!(value).cast())
        };
        result >= 0 && value != 0
    }

    fn get(&self, k: &str) -> Option<String> {
        unsafe {
            let p = (self.api.get)(self.h, c(k).ok()?.as_ptr());
            if p.is_null() {
                return None;
            }
            let s = CStr::from_ptr(p).to_string_lossy().into_owned();
            (self.api.free)(p.cast());
            Some(s)
        }
    }
    pub fn cmd(&self, args: &[&str]) -> AppResult<()> {
        let strings = args.iter().map(|s| c(s)).collect::<AppResult<Vec<_>>>()?;
        let mut argv: Vec<_> = strings.iter().map(|s| s.as_ptr()).collect();
        argv.push(ptr::null());
        check(
            unsafe { (self.api.command)(self.h, argv.as_ptr()) },
            args[0],
        )
    }
    pub fn open(media: &Media, track: u32, wid: Option<u32>) -> AppResult<Self> {
        let api = Api::shared()?;
        let h = unsafe { (api.create)() };
        if h.is_null() {
            return Err(AppError::Internal("mpv_create failed".into()));
        }
        let mut p = Self {
            api,
            h,
            audio: Vec::new(),
        };
        let option = |k: &str, v: &str| {
            check(
                unsafe { (api.option)(h, c(k)?.as_ptr(), c(v)?.as_ptr()) },
                k,
            )
        };
        for (k, v) in [
            ("config", "no"),
            ("load-scripts", "no"),
            ("audio-file-auto", "no"),
            ("sub-auto", "no"),
            ("sid", "no"),
            ("demuxer", "lavf"), // Use the same stream numbering as ffprobe and FFmpeg.
            ("keep-open", "yes"),
            ("pause", "yes"),
            ("hwdec", "auto-safe"),
            ("input-default-bindings", "no"),
            ("osd-level", "0"),
        ] {
            option(k, v)?;
        }
        let _ = option("ytdl", "no");
        let _ = option("osc", "no");
        if let Some(wid) = wid {
            option("wid", &wid.to_string())?;
            option("force-window", "yes")?;
        }
        #[cfg(test)]
        if wid.is_none() {
            option("ao", "null")?;
            if !tests::native_video() {
                option("vo", "null")?;
            }
        }
        check(unsafe { (api.init)(h) }, "initialize")?;
        p.cmd(&["loadfile", &media.path])?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(12) {
            match p.event(0.1) {
                8 => {
                    // MPV_EVENT_FILE_LOADED
                    p.map_audio();
                    p.select(track)?;
                    // NONE requests change notifications only. Read related properties together.
                    for key in [
                        "pause",
                        "aid",
                        "speed",
                        "volume",
                        "eof-reached",
                        "osd-width",
                        "osd-height",
                    ] {
                        let tag = u64::from(key.starts_with("osd-"));
                        check(unsafe { (api.observe)(h, tag, c(key)?.as_ptr(), 0) }, key)?;
                    }
                    return Ok(p);
                }
                1 | 7 => break,
                _ => {}
            }
        }
        Err(invalid("libmpv could not open media"))
    }

    fn event(&self, timeout: f64) -> i32 {
        unsafe { (*(self.api.wait)(self.h, timeout)).id }
    }

    pub fn changes(&self) -> Changes {
        let mut changes = Changes::default();
        loop {
            // Read the event before the next wait invalidates its storage.
            let ev = unsafe { &*(self.api.wait)(self.h, 0.) };
            match ev.id {
                0 => break,
                1 | 7 => {
                    changes.closed = true;
                    break;
                }
                17 => changes.resize = true,  // VIDEO_RECONFIG
                21 => changes.restart = true, // PLAYBACK_RESTART
                22 if ev.userdata == 1 => changes.resize = true,
                22 => changes.properties = true, // PROPERTY_CHANGE
                _ => {}
            }
        }
        changes
    }

    fn map_audio(&mut self) {
        let count = self
            .get("track-list/count")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or_default();
        for n in 0..count {
            let prop = |k: &str| self.get(&format!("track-list/{n}/{k}"));
            if prop("type").as_deref() == Some("audio") {
                if let (Some(index), Some(id)) =
                    (prop("ff-index").and_then(|s| s.parse().ok()), prop("id"))
                {
                    self.audio.push((index, id));
                }
            }
        }
    }

    pub fn audio_track(&self) -> AppResult<u32> {
        let aid = self.get("aid");
        self.audio
            .iter()
            .find(|(_, id)| Some(id) == aid.as_ref())
            .map(|(index, _)| *index)
            .ok_or_else(|| invalid("No selected audio stream"))
    }

    pub fn select(&self, index: u32) -> AppResult<()> {
        let (_, aid) = self
            .audio
            .iter()
            .find(|(ff, _)| *ff == index)
            .ok_or_else(|| invalid("No matching audio stream"))?;
        self.set("aid", aid)?;
        if self.audio_track()? != index {
            return Err(invalid("libmpv did not select the requested audio stream"));
        }
        Ok(())
    }

    pub fn seek(&self, ms: u64) -> AppResult<()> {
        self.cmd(&["seek", &(ms as f64 / 1000.).to_string(), "absolute+exact"])
    }
}
#[cfg(test)]
mod tests {
    use super::*;

    pub(super) fn native_video() -> bool {
        std::env::var("KOTOBA_TEST_NATIVE_VIDEO").as_deref() == Ok("1")
    }

    #[test]
    #[ignore = "requires ffmpeg, ffprobe and libmpv-2.dll"]
    fn video_playback() -> AppResult<()> {
        let dir = tempfile::tempdir()?;
        let file = dir.path().join("テスト 双轨.mkv");
        let status = std::process::Command::new(source::runtime("ffmpeg.exe")?)
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "color=size=160x90:duration=4",
                "-f",
                "lavfi",
                "-i",
                "anullsrc=d=4",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=4",
                "-map",
                "0:v",
                "-map",
                "1:a",
                "-map",
                "2:a",
                "-c:a",
                "pcm_s16le",
                "-c:v",
                "mpeg4",
            ])
            .arg(&file)
            .status()?;
        assert!(status.success());
        let media = Media::probe(file.to_string_lossy().into_owned())?;
        assert_eq!(media.tracks.len(), 2);
        assert_eq!(media.width, 160);
        let silent = media.pcm(1, 0, 1000, None)?;
        assert_eq!(silent.len(), 16000);
        assert!(silent.iter().all(|v| *v == 0.));
        assert!(media
            .pcm(2, 1600, 900, None)?
            .iter()
            .any(|v| v.abs() > 0.01));
        for _ in 0..3 {
            let p = Player::open(&media, 1, None)?;
            assert_eq!(p.audio_track()?, 1);
            if native_video() {
                // FILE_LOADED can precede the first frame. Exercise a configured
                // real video output on every cycle, including the second open.
                let start = Instant::now();
                while !p.flag(c"vo-configured") && start.elapsed() < Duration::from_secs(5) {
                    p.event(0.05);
                }
                assert!(p.flag(c"vo-configured"));
                let vo = p.get("current-vo").expect("video output");
                assert_ne!(vo, "null");
                eprintln!("libmpv configured {vo} video output");
            }
        }
        let p = Player::open(&media, 1, None)?;
        assert!(p.flag(c"pause"));
        p.select(2)?;
        assert_eq!(p.audio_track()?, 2);
        assert!(p.select(0).is_err());
        assert_eq!(p.audio_track()?, 2);
        p.set("volume", "35")?;
        p.set("speed", "1.5")?;
        p.seek(1800)?;
        p.set("pause", "no")?;
        std::thread::sleep(Duration::from_millis(450));
        p.set("pause", "yes")?;
        assert_eq!(p.number(c"speed"), Some(1.5));
        assert_eq!(p.number(c"volume"), Some(35.));
        assert!(p.flag(c"pause") && p.position().unwrap() > 1800);
        Ok(())
    }
}
