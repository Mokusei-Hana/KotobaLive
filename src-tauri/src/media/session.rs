//! One owner serializes IPC, native window actions and the mpv event queue.
//! No client handle, database lock or queue guard is shared with the UI thread.
use super::*;
use captions::{Captions, Settings};
use player::Player;
use std::{sync::mpsc, thread};
use surface::Surface;
use tokio::sync::oneshot;

const POSITION_INTERVAL: Duration = Duration::from_millis(250);
const CAPTION_INTERVAL: Duration = Duration::from_millis(40);

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Layout {
    #[default]
    Embedded,
    Detached,
}

#[derive(Clone, Serialize, Default, Debug, PartialEq)]
pub struct Playback {
    pub session_id: u64,
    pub revision: u64,
    pub media_id: String,
    pub track: u32,
    pub duration_ms: u64,
    pub position_ms: u64,
    pub paused: bool,
    pub speed: f64,
    pub volume: f64,
    pub ended: bool,
    pub layout: Layout,
    pub fullscreen: bool,
    pub subtitle_job_id: Option<String>,
    pub subtitles: Settings,
}

impl Playback {
    pub(super) fn matches(&self, j: &Job) -> bool {
        self.media_id == j.media_id && self.track == j.track
    }

    fn embedded(&self) -> bool {
        self.layout == Layout::Embedded && !self.fullscreen
    }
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
    Layout(Layout),
    Fullscreen(bool),
    SubtitleJob(String),
    Subtitles(Settings),
    #[serde(skip)]
    TogglePause,
    #[serde(skip)]
    ToggleFullscreen,
}

pub(super) enum Operation {
    Open {
        media_id: String,
        track: u32,
        job_id: Option<String>,
        layout: Option<Layout>,
        viewport: Option<Viewport>,
    },
    Control(Control),
    Viewport(Option<Viewport>),
    Stop,
}

type Response = AppResult<Option<Playback>>;

struct Request {
    id: Option<u64>,
    op: Operation,
    reply: Option<oneshot::Sender<Response>>,
}

struct Worker {
    tx: mpsc::Sender<Request>,
    thread: thread::JoinHandle<()>,
}

#[derive(Default)]
pub(super) struct Controller(Mutex<Option<Worker>>);

impl Controller {
    pub async fn request(&self, app: &AppHandle, id: Option<u64>, op: Operation) -> Response {
        let (reply, result) = oneshot::channel();
        let disconnected = || AppError::Internal("Playback worker stopped".into());
        {
            let mut worker = lock(&self.0)?;
            if app.state::<Service>().shutdown.load(Ordering::Acquire) {
                return Err(disconnected());
            }
            if worker.is_none() {
                if !matches!(op, Operation::Open { .. }) {
                    return match op {
                        Operation::Control(Control::Status | Control::Close) if id.is_none() => {
                            Ok(None)
                        }
                        _ => Err(invalid("No player")),
                    };
                }
                let (tx, rx) = mpsc::channel();
                let sender = tx.clone();
                let app = app.clone();
                let thread = thread::Builder::new()
                    .name("media-playback".into())
                    .spawn(move || run(app, sender, rx))?;
                *worker = Some(Worker { tx, thread });
            }
            worker
                .as_ref()
                .unwrap()
                .tx
                .send(Request {
                    id,
                    op,
                    reply: Some(reply),
                })
                .map_err(|_| disconnected())?;
        }
        result.await.map_err(|_| disconnected())?
    }

    // Called off the UI thread, while the event loop still services HWND destruction.
    pub fn stop(&self) {
        let worker = self.0.lock().ok().and_then(|mut guard| guard.take());
        if let Some(worker) = worker {
            let _ = worker.tx.send(Request {
                id: None,
                op: Operation::Stop,
                reply: None,
            });
            let _ = worker.thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn send_position_only_when_due_but_seek_and_binding_changes_immediately() {
        let old = Playback {
            session_id: 7,
            track: 2,
            ..Default::default()
        };
        let mut state = old.clone();
        assert_eq!(change(None, &state, false, false), Change::State);
        assert_eq!(change(Some(&old), &state, false, true), Change::None);
        state.position_ms = 250;
        assert_eq!(change(Some(&old), &state, false, false), Change::None);
        assert_eq!(change(Some(&old), &state, false, true), Change::Position);
        assert_eq!(change(Some(&old), &state, true, false), Change::State);
        state.track = 0;
        assert_eq!(change(Some(&old), &state, false, false), Change::State);
        state.track = 2;
        state.fullscreen = true;
        assert_eq!(change(Some(&old), &state, false, true), Change::State);
    }
}

struct Session {
    // Field drop order matters: terminate mpv before destroying the --wid parent.
    player: Player,
    surface: Surface,
    state: Playback,
    captions: Captions,
    seeking: bool,
    last_sync: Instant,
}

fn subtitle_job(
    q: &Queue,
    media: &str,
    track: u32,
    requested: Option<&str>,
) -> AppResult<Option<String>> {
    let job =
        q.jobs.iter().rev().find(|j| {
            j.media_id == media && j.track == track && requested.is_none_or(|id| id == j.id)
        });
    if job.is_none() && requested.is_some() {
        return Err(invalid(
            "Subtitle job does not match the playing media and audio stream",
        ));
    }
    Ok(job.map(|j| j.id.clone()))
}

impl Session {
    fn position(&mut self) {
        if !self.seeking {
            if let Some(ms) = self.player.position() {
                self.state.position_ms = ms.min(self.state.duration_ms);
            }
        }
    }

    fn properties(&mut self) -> AppResult<()> {
        let p = &self.player;
        let track = p.audio_track()?;
        if track != self.state.track {
            self.state.track = track;
            self.state.subtitle_job_id = None;
        }
        self.state.paused = p.flag(c"pause");
        self.state.ended = !self.seeking && p.flag(c"eof-reached");
        self.state.speed = p.number(c"speed").unwrap_or(1.);
        self.state.volume = p.number(c"volume").unwrap_or(100.);
        Ok(())
    }

    fn seek(&mut self, ms: u64) -> AppResult<()> {
        self.player.seek(ms)?;
        self.seeking = true;
        self.state.ended = false;
        self.state.position_ms = ms;
        Ok(())
    }

    fn present(&mut self, layout: Layout, fullscreen: bool) -> AppResult<()> {
        if (layout, fullscreen) != (self.state.layout, self.state.fullscreen) {
            self.surface.present(layout, fullscreen)?;
            self.state.layout = layout;
            self.state.fullscreen = fullscreen;
        }
        Ok(())
    }

    fn apply(&mut self, service: &Service, action: Control) -> AppResult<bool> {
        let mut seek = false;
        match action {
            Control::Play | Control::TogglePause if self.state.paused || self.state.ended => {
                if self.state.ended {
                    self.seek(0)?;
                    seek = true;
                }
                self.player.set("pause", "no")?;
            }
            Control::Play => {}
            Control::Pause | Control::TogglePause => self.player.set("pause", "yes")?,
            Control::Seek(ms) if ms <= self.state.duration_ms => {
                self.seek(ms)?;
                seek = true;
            }
            Control::Speed(v) if (0.25..=4.).contains(&v) => {
                self.player.set("speed", &v.to_string())?
            }
            Control::Volume(v) if (0.0..=100.).contains(&v) => {
                self.player.set("volume", &v.to_string())?
            }
            Control::Track(i) => {
                if i != self.state.track {
                    self.player.select(i)?;
                }
            }
            Control::Layout(layout) => self.present(layout, false)?,
            Control::Fullscreen(on) => self.present(self.state.layout, on)?,
            Control::ToggleFullscreen => self.present(self.state.layout, !self.state.fullscreen)?,
            Control::SubtitleJob(id) => {
                let q = lock(&service.queue)?;
                self.state.subtitle_job_id =
                    subtitle_job(&q, &self.state.media_id, self.state.track, Some(&id))?;
            }
            Control::Subtitles(settings) => {
                settings.validate()?;
                self.state.subtitles = settings;
            }
            _ => return Err(invalid("Control value out of bounds")),
        }
        self.properties()?;
        self.position();
        Ok(seek)
    }

    fn interval(&self) -> Duration {
        if self.seeking
            || (!self.state.paused
                && !self.state.ended
                && self.state.subtitle_job_id.is_some()
                && self.state.subtitles.mode != captions::DisplayMode::Off)
        {
            CAPTION_INTERVAL
        } else {
            POSITION_INTERVAL
        }
    }

    fn tick(&mut self, app: &AppHandle) -> AppResult<bool> {
        let changes = self.player.changes();
        if changes.closed {
            return Ok(false);
        }
        // A queued PLAYBACK_RESTART may belong to the previous seek.
        let settled = self.seeking && !self.player.flag(c"seeking");
        let changed = changes.properties || changes.restart || settled;
        if changed {
            self.seeking &= !settled;
            self.properties()?;
        }
        if changed || (!self.state.paused && !self.state.ended) {
            self.position();
        }
        if changed || self.last_sync.elapsed() >= POSITION_INTERVAL {
            self.sync(app, false, changes.resize)?;
        } else if changes.resize || !self.state.paused {
            self.captions
                .update(app, &self.player, &self.state, false, changes.resize);
        }
        Ok(true)
    }

    fn sync(&mut self, app: &AppHandle, seek: bool, resize: bool) -> AppResult<()> {
        let service = app.state::<Service>();
        if self.state.subtitle_job_id.is_none() {
            let q = lock(&service.queue)?;
            self.state.subtitle_job_id =
                subtitle_job(&q, &self.state.media_id, self.state.track, None)?;
        }
        self.captions
            .update(app, &self.player, &self.state, true, resize);
        let due = self.last_sync.elapsed() >= POSITION_INTERVAL;
        let mut q = lock(&service.queue)?;
        let event = change(q.playback.as_ref(), &self.state, seek, due);
        if event != Change::None {
            self.state.revision += 1;
            if let (Change::Position, Some(previous)) = (&event, q.playback.as_mut()) {
                previous.revision = self.state.revision;
                previous.position_ms = self.state.position_ms;
            } else {
                q.set_playback(Some(self.state.clone()), seek);
            }
        }
        drop(q);
        if due || event != Change::None {
            self.last_sync = Instant::now();
        }
        match event {
            Change::State => app.emit_to("main", "media:playback", &self.state)?,
            Change::Position => app.emit_to(
                "main",
                "media:position",
                serde_json::json!({
                    "session_id": self.state.session_id,
                    "revision": self.state.revision,
                    "position_ms": self.state.position_ms
                }),
            )?,
            Change::None => {}
        }
        Ok(())
    }
}

#[derive(PartialEq, Debug)]
enum Change {
    None,
    State,
    Position,
}

fn change(old: Option<&Playback>, state: &Playback, seek: bool, due: bool) -> Change {
    let Some(old) = old else { return Change::State };
    if seek
        || old.session_id != state.session_id
        || old.media_id != state.media_id
        || old.track != state.track
        || old.duration_ms != state.duration_ms
        || old.paused != state.paused
        || old.speed != state.speed
        || old.volume != state.volume
        || old.ended != state.ended
        || old.layout != state.layout
        || old.fullscreen != state.fullscreen
        || old.subtitle_job_id != state.subtitle_job_id
        || old.subtitles != state.subtitles
    {
        Change::State
    } else if due && old.position_ms != state.position_ms {
        Change::Position
    } else {
        Change::None
    }
}

impl Queue {
    pub(super) fn set_playback(&mut self, next: Option<Playback>, seek: bool) {
        fn binding(p: &Playback) -> (&str, u32) {
            (&p.media_id, p.track)
        }
        let changed = self.playback.as_ref().map(binding) != next.as_ref().map(binding);
        if changed || seek {
            let previous = self.playback.as_ref();
            // Layout/size, clock ticks, volume and subtitle changes never restart ASR.
            // A full job continues after close; watch jobs need a matching clock.
            if let Some((active, _)) = &self.active {
                let preempt = self.jobs.iter().any(|j| {
                    j.status.active()
                        && ((j.id == *active
                            && (seek || j.mode == Mode::Watch)
                            && previous.is_some_and(|p| p.matches(j)))
                            || (j.mode == Mode::Watch
                                && next.as_ref().is_some_and(|p| p.matches(j))))
                });
                if preempt {
                    self.interrupt(None);
                }
            }
        }
        self.playback = next;
    }
}

fn close(app: &AppHandle, current: &mut Option<Session>) -> AppResult<()> {
    if current.take().is_some() {
        let service = app.state::<Service>();
        lock(&service.queue)?.set_playback(None, false);
        app.emit_to("main", "media:playback", Option::<Playback>::None)?;
    }
    Ok(())
}

fn handle(
    app: &AppHandle,
    tx: &mpsc::Sender<Request>,
    current: &mut Option<Session>,
    next_id: &mut u64,
    id: Option<u64>,
    op: Operation,
) -> Response {
    if id.is_some() && current.as_ref().map(|s| s.state.session_id) != id {
        return Err(invalid("Stale playback session"));
    }
    let service = app.state::<Service>();
    let mut seek = false;
    match op {
        Operation::Open {
            media_id,
            track,
            job_id,
            layout,
            viewport,
        } => {
            let media = store::file(&app.state::<AppState>().db, &media_id)?;
            media.check(track)?;
            let job = {
                let q = lock(&service.queue)?;
                subtitle_job(&q, &media_id, track, job_id.as_deref())?
            };
            if let Some(s) = current.as_mut().filter(|s| s.state.media_id == media_id) {
                let switching = s.state.track != track;
                if switching {
                    s.apply(&service, Control::Track(track))?;
                }
                if switching || job_id.is_some() {
                    s.state.subtitle_job_id = job;
                }
                if viewport.is_some() {
                    s.surface.viewport(viewport, s.state.embedded())?;
                }
                if let Some(layout) = layout {
                    s.present(layout, false)?;
                }
            } else {
                *next_id += 1;
                let session_id = *next_id;
                let tx = tx.clone();
                let mut surface = Surface::new(app, move |action| {
                    let _ = tx.send(Request {
                        id: Some(session_id),
                        op: Operation::Control(action),
                        reply: None,
                    });
                })?;
                let player = Player::open(&media, track, Some(surface.wid()))?;
                let layout = layout.unwrap_or_default();
                surface.viewport(viewport, false)?;
                surface.present(layout, false)?;
                let mut s = Session {
                    player,
                    surface,
                    state: Playback {
                        session_id,
                        media_id,
                        track,
                        duration_ms: media.duration_ms,
                        subtitle_job_id: job,
                        layout,
                        ..Default::default()
                    },
                    captions: Captions::default(),
                    seeking: false,
                    last_sync: Instant::now(),
                };
                s.properties()?;
                s.position();
                *current = Some(s);
            }
        }
        Operation::Control(Control::Close) => {
            close(app, current)?;
            return Ok(None);
        }
        Operation::Control(Control::Status) => {
            if let Some(s) = current.as_mut() {
                s.properties()?;
                s.position();
            }
            return Ok(current.as_ref().map(|s| s.state.clone()));
        }
        Operation::Control(action) => {
            let s = current.as_mut().ok_or_else(|| invalid("No player"))?;
            seek = s.apply(&service, action)?;
        }
        Operation::Viewport(rect) => {
            let s = current.as_mut().ok_or_else(|| invalid("No player"))?;
            s.surface.viewport(rect, s.state.embedded())?;
            return Ok(None);
        }
        Operation::Stop => unreachable!(),
    }
    let s = current.as_mut().unwrap();
    s.sync(app, seek, false)?;
    Ok(Some(s.state.clone()))
}

fn run(app: AppHandle, tx: mpsc::Sender<Request>, rx: mpsc::Receiver<Request>) {
    let mut current: Option<Session> = None;
    let mut next_id = 0;
    let mut last_tick = Instant::now();
    loop {
        let message = if let Some(s) = current.as_mut() {
            let wait = s.interval().saturating_sub(last_tick.elapsed());
            if wait.is_zero() {
                last_tick = Instant::now();
                let alive = s.tick(&app).unwrap_or_else(|err| {
                    tracing::warn!(error=%err, "Media playback stopped");
                    false
                });
                if !alive {
                    let _ = close(&app, &mut current);
                }
                continue;
            }
            match rx.recv_timeout(wait) {
                Ok(m) => m,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => break,
            }
        } else if let Ok(m) = rx.recv() {
            m
        } else {
            break;
        };
        if matches!(message.op, Operation::Stop) {
            break;
        }
        let result = handle(
            &app,
            &tx,
            &mut current,
            &mut next_id,
            message.id,
            message.op,
        );
        if let Some(reply) = message.reply {
            let _ = reply.send(result);
        }
    }
}
