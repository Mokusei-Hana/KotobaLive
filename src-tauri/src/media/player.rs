use super::*;
use libloading::Library;
use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::ptr;

type Handle = *mut c_void;
type Str = *const c_char;
type Set = unsafe extern "C" fn(Handle, Str, Str) -> c_int;

struct Api {
    create: unsafe extern "C" fn() -> Handle,
    init: unsafe extern "C" fn(Handle) -> c_int,
    option: Set,
    set: Set,
    get: unsafe extern "C" fn(Handle, Str) -> *mut c_char,
    free: unsafe extern "C" fn(Handle),
    command: unsafe extern "C" fn(Handle, *const Str) -> c_int,
    wait: unsafe extern "C" fn(Handle, f64) -> *const Event,
    destroy: unsafe extern "C" fn(Handle),
    _lib: Library,
}
// Only the first member of mpv_event is read, before the next wait_event.
#[repr(C)]
struct Event {
    id: c_int,
}
impl Api {
    fn load() -> AppResult<Self> {
        let err = |e: libloading::Error| AppError::Internal(format!("libmpv: {e}"));
        // SAFETY: resolve the stable libmpv client ABI from the configured runtime.
        // The library outlives the handle and every function pointer.
        unsafe {
            let lib = Library::new(source::runtime("libmpv-2.dll")?).map_err(err)?;
            Ok(Self {
                create: *lib.get(b"mpv_create").map_err(err)?,
                init: *lib.get(b"mpv_initialize").map_err(err)?,
                option: *lib.get(b"mpv_set_option_string").map_err(err)?,
                set: *lib.get(b"mpv_set_property_string").map_err(err)?,
                get: *lib.get(b"mpv_get_property_string").map_err(err)?,
                free: *lib.get(b"mpv_free").map_err(err)?,
                command: *lib.get(b"mpv_command").map_err(err)?,
                wait: *lib.get(b"mpv_wait_event").map_err(err)?,
                destroy: *lib.get(b"mpv_terminate_destroy").map_err(err)?,
                _lib: lib,
            })
        }
    }
}
pub struct Player {
    api: Api,
    h: Handle,
    media: Media,
    track: u32,
}
// SAFETY: libmpv client calls are thread safe. One mutex serializes access including wait_event and Drop.
unsafe impl Send for Player {}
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

#[derive(Clone, Serialize, Debug)]
pub struct Playback {
    pub media_id: String,
    pub track: u32,
    pub position_ms: u64,
    pub paused: bool,
    pub speed: f64,
    pub volume: f64,
    pub ended: bool,
}
#[derive(Deserialize)]
#[serde(tag = "type", content = "value", rename_all = "snake_case")]
pub enum Control {
    Play,
    Pause,
    Seek(u64),
    Speed(f64),
    Volume(f64),
    Track(u32),
    Close,
    Status,
}

impl Player {
    fn set(&self, set: Set, k: &str, v: &str) -> AppResult<()> {
        check(unsafe { set(self.h, c(k)?.as_ptr(), c(v)?.as_ptr()) }, k)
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
    fn cmd(&self, args: &[&str]) -> AppResult<()> {
        let strings = args.iter().map(|s| c(s)).collect::<AppResult<Vec<_>>>()?;
        let mut argv: Vec<_> = strings.iter().map(|s| s.as_ptr()).collect();
        argv.push(ptr::null());
        check(
            unsafe { (self.api.command)(self.h, argv.as_ptr()) },
            args[0],
        )
    }
    pub fn open(media: Media, track: u32) -> AppResult<Self> {
        media.check(track)?;
        let api = Api::load()?;
        let h = unsafe { (api.create)() };
        if h.is_null() {
            return Err(AppError::Internal("mpv_create failed".into()));
        }
        let mut p = Self {
            api,
            h,
            media,
            track,
        };
        for (k, v) in [
            ("config", "no"),
            ("load-scripts", "no"),
            ("audio-file-auto", "no"),
            ("sub-auto", "no"),
            ("keep-open", "yes"),
            ("pause", "yes"),
            ("hwdec", "auto-safe"),
            ("input-default-bindings", "no"),
        ] {
            p.set(p.api.option, k, v)?;
        }
        // Builds without scripting omit this option entirely.
        let _ = p.set(p.api.option, "ytdl", "no");
        #[cfg(test)]
        for k in ["vo", "ao"] {
            p.set(p.api.option, k, "null")?
        }
        check(unsafe { (p.api.init)(h) }, "initialize")?;
        p.cmd(&["loadfile", &p.media.path])?;
        let start = Instant::now();
        while start.elapsed() < Duration::from_secs(12) {
            match p.event(0.1) {
                8 => {
                    p.select(track)?;
                    return Ok(p);
                } // MPV_EVENT_FILE_LOADED
                1 | 7 => break,
                _ => {}
            }
        }
        Err(invalid("libmpv could not open media"))
    }
    fn event(&self, timeout: f64) -> i32 {
        unsafe { (*(self.api.wait)(self.h, timeout)).id }
    }
    pub fn closed(&self) -> bool {
        loop {
            match self.event(0.) {
                0 => return false,
                1 | 7 => return true,
                _ => {}
            }
        }
    }
    fn select(&mut self, index: u32) -> AppResult<()> {
        let count = self
            .get("track-list/count")
            .and_then(|s| s.parse::<usize>().ok())
            .unwrap_or_default();
        for n in 0..count {
            let prop = |k: &str| self.get(&format!("track-list/{n}/{k}"));
            if prop("type").as_deref() == Some("audio")
                && prop("ff-index") == Some(index.to_string())
            {
                self.set(
                    self.api.set,
                    "aid",
                    &prop("id").ok_or_else(|| invalid("Missing mpv track id"))?,
                )?;
                self.track = index;
                return Ok(());
            }
        }
        Err(invalid("No matching audio track"))
    }
    pub fn state(&self) -> Playback {
        let num = |k: &str, default| {
            self.get(k)
                .and_then(|s| s.parse::<f64>().ok())
                .unwrap_or(default)
        };
        Playback {
            media_id: self.media.id.clone(),
            track: self.track,
            position_ms: (num("time-pos", 0.) * 1000.).round() as u64,
            paused: self.get("pause").as_deref() == Some("yes"),
            speed: num("speed", 1.),
            volume: num("volume", 100.),
            ended: self.get("eof-reached").as_deref() == Some("yes"),
        }
    }
    pub fn apply(&mut self, action: Control) -> AppResult<()> {
        let set = self.api.set;
        match action {
            Control::Play => {
                if self.state().ended {
                    self.apply(Control::Seek(0))?
                }
                self.set(set, "pause", "no")
            }
            Control::Pause => self.set(set, "pause", "yes"),
            Control::Seek(ms) if ms <= self.media.duration_ms => {
                self.cmd(&["seek", &(ms as f64 / 1000.).to_string(), "absolute+exact"])
            }
            Control::Speed(v) if (0.25..=4.).contains(&v) => self.set(set, "speed", &v.to_string()),
            Control::Volume(v) if (0.0..=100.).contains(&v) => {
                self.set(set, "volume", &v.to_string())
            }
            Control::Track(i) => self.select(i),
            Control::Status => Ok(()),
            _ => Err(invalid("Control value out of bounds")),
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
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
        let mut p = Player::open(media, 1)?;
        assert!(p.state().paused);
        p.apply(Control::Track(2))?;
        assert_eq!(p.get("aid").as_deref(), Some("2"));
        p.apply(Control::Volume(35.))?;
        p.apply(Control::Speed(1.5))?;
        p.apply(Control::Seek(1800))?;
        p.apply(Control::Play)?;
        std::thread::sleep(Duration::from_millis(450));
        p.apply(Control::Pause)?;
        let state = p.state();
        assert_eq!(state.speed, 1.5);
        assert_eq!(state.volume, 35.);
        assert!(state.paused && state.position_ms > 1800, "{state:?}");
        Ok(())
    }
}
