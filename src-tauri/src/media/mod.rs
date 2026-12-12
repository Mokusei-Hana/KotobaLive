mod pipeline;
mod player;
mod scheduler;
mod source;
mod store;

use crate::{
    error::{AppError, AppResult},
    AppState,
};
use pipeline::Plan;
use player::{Control, Playback, Player};
use serde::{Deserialize, Serialize};
use source::Media;
use std::{
    collections::BTreeSet,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::{Duration, Instant},
};
use tauri::{AppHandle, Emitter, Manager, State};

const BLOCK: u64 = 20000;
fn invalid(s: &str) -> AppError {
    AppError::InvalidInput(s.into())
}
fn lock<T>(m: &Mutex<T>) -> AppResult<std::sync::MutexGuard<'_, T>> {
    m.lock()
        .map_err(|_| AppError::Internal("media lock poisoned".into()))
}

#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Cue {
    pub id: String,
    pub start_ms: u64,
    pub end_ms: u64,
    pub text: String,
    pub translation: Option<String>,
}

#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Mode {
    Watch,
    Full,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
enum Status {
    Queued,
    Running,
    Waiting,
    Blocked,
    Paused,
    Cancelled,
    Completed,
    Failed,
}
impl Status {
    fn active(self) -> bool {
        matches!(
            self,
            Self::Queued | Self::Running | Self::Waiting | Self::Blocked
        )
    }
}
#[derive(Clone, Serialize, Deserialize, Debug)]
pub struct Job {
    id: String,
    media_id: String,
    track: u32,
    translate: bool,
    language: String,
    mode: Mode,
    status: Status,
    total: u64,
    completed: u64,
    current_block: Option<u64>,
    error: Option<serde_json::Value>,
    #[serde(skip)]
    done: BTreeSet<u64>,
}
#[derive(Default)]
struct Queue {
    jobs: Vec<Job>,
    running: bool,
    playback: Option<Playback>,
    active: Option<(String, Arc<AtomicBool>)>,
}
impl Queue {
    fn interrupt(&self, id: Option<&str>) {
        if let Some((current, stop)) = &self.active {
            if id.is_none_or(|id| id == current) {
                stop.store(true, Ordering::Release)
            }
        }
    }
}
#[derive(Default)]
pub(crate) struct Service {
    player: Mutex<Option<Player>>,
    polling: AtomicBool,
    queue: Mutex<Queue>,
    shutdown: AtomicBool,
}
impl Service {
    pub fn new(db: &crate::db::Database) -> AppResult<Self> {
        Ok(Self {
            queue: Mutex::new(Queue {
                jobs: store::restore(db)?,
                ..Default::default()
            }),
            ..Default::default()
        })
    }
    pub fn shutdown(&self) {
        self.shutdown.store(true, Ordering::Release);
        if let Ok(q) = self.queue.lock() {
            q.interrupt(None)
        }
        if let Ok(mut p) = self.player.lock() {
            *p = None
        }
    }
    fn publish(&self, app: &AppHandle, state: Option<Playback>, interrupt: bool) -> AppResult<()> {
        let mut q = lock(&self.queue)?;
        let affects_queue = interrupt
            && q.jobs.iter().any(|j| {
                j.status.active()
                    && [state.as_ref(), q.playback.as_ref()]
                        .into_iter()
                        .flatten()
                        .any(|p| p.media_id == j.media_id && p.track == j.track)
            });
        q.playback = state.clone();
        if affects_queue {
            q.interrupt(None)
        }
        app.emit("media:playback", state)?;
        Ok(())
    }
}
#[tauri::command]
pub async fn media_capabilities() -> serde_json::Value {
    serde_json::json!({
        "ffmpeg":source::runtime("ffmpeg.exe").is_ok(),
        "ffprobe":source::runtime("ffprobe.exe").is_ok(),
        "libmpv":source::runtime("libmpv-2.dll").is_ok(),
        "block_ms":BLOCK
    })
}

#[tauri::command]
pub async fn media_audio_clip(
    state: State<'_, AppState>,
    media_id: String,
    track: u32,
    start_ms: u64,
    end_ms: u64,
) -> AppResult<tauri::ipc::Response> {
    let m = store::file(&state.db, &media_id)?;
    if end_ms <= start_ms || end_ms > m.duration_ms || end_ms - start_ms > 30000 {
        return Err(invalid("Expected a 1–30000 ms range within the media"));
    }
    tauri::async_runtime::spawn_blocking(move || {
        let samples = m.pcm(track, start_ms, end_ms - start_ms, None)?;
        Ok(tauri::ipc::Response::new(
            crate::asr::cloud_common::encode_wav_pcm16_mono_16k(&samples),
        ))
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))?
}

#[tauri::command]
pub async fn media_import(state: State<'_, AppState>, path: String) -> AppResult<Media> {
    let m = tauri::async_runtime::spawn_blocking(move || Media::probe(path))
        .await
        .map_err(|e| AppError::Internal(e.to_string()))??;
    store::save_media(&state.db, &m)?;
    Ok(m)
}
#[tauri::command]
pub async fn media_info(state: State<'_, AppState>, media_id: String) -> AppResult<Media> {
    store::file(&state.db, &media_id)
}
#[tauri::command]
pub async fn media_open(app: AppHandle, media_id: String, track: u32) -> AppResult<Playback> {
    tauri::async_runtime::spawn_blocking(move || {
        let service = app.state::<Service>();
        let mut guard = lock(&service.player)?;
        let p = Player::open(store::file(&app.state::<AppState>().db, &media_id)?, track)?;
        let state = p.state();
        *guard = Some(p);
        service.publish(&app, Some(state.clone()), true)?;
        if !service.polling.swap(true, Ordering::AcqRel) {
            let handle = app.clone();
            tauri::async_runtime::spawn_blocking(move || poll(handle));
        }
        Ok(state)
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))?
}
fn poll(app: AppHandle) {
    let service = app.state::<Service>();
    loop {
        std::thread::sleep(Duration::from_millis(200));
        let Ok(mut g) = service.player.lock() else {
            return;
        };
        let Some(p) = g.as_ref() else {
            service.polling.store(false, Ordering::Release);
            return;
        };
        if p.closed() {
            service.polling.store(false, Ordering::Release);
            *g = None;
            let _ = service.publish(&app, None, true);
            return;
        }
        let _ = service.publish(&app, Some(p.state()), false);
    }
}
#[tauri::command]
pub async fn media_control(app: AppHandle, action: Control) -> AppResult<Option<Playback>> {
    tauri::async_runtime::spawn_blocking(move || {
        let service = app.state::<Service>();
        let mut g = lock(&service.player)?;
        let seek_target = match &action {
            Control::Seek(ms) => Some(*ms),
            _ => None,
        };
        let interrupt = matches!(
            action,
            Control::Seek(_) | Control::Track(_) | Control::Close
        );
        if matches!(action, Control::Close) {
            *g = None
        } else if let Some(p) = g.as_mut() {
            p.apply(action)?
        } else if !matches!(action, Control::Status) {
            return Err(invalid("No player"));
        }
        let mut state = g.as_ref().map(Player::state);
        // mpv may still report the old clock until the next frame is decoded.
        if let (Some(p), Some(ms)) = (&mut state, seek_target) {
            p.position_ms = ms;
        }
        service.publish(&app, state.clone(), interrupt)?;
        Ok(state)
    })
    .await
    .map_err(|e| AppError::Internal(e.to_string()))?
}

#[tauri::command]
pub async fn media_jobs(service: State<'_, Service>) -> AppResult<Vec<Job>> {
    Ok(lock(&service.queue)?.jobs.clone())
}
#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Pause,
    Resume,
    Cancel,
    Watch,
    Full,
}
#[tauri::command]
pub async fn media_start(
    app: AppHandle,
    state: State<'_, AppState>,
    service: State<'_, Service>,
    media_id: String,
    track: u32,
    translate: bool,
    mode: Mode,
) -> AppResult<Job> {
    let m = store::file(&state.db, &media_id)?;
    let plan = Plan::new(&state, &m, track, translate)?;
    let mut q = lock(&service.queue)?;
    let existing = q.jobs.iter().find(|j| j.id == plan.id).cloned();
    if let Some(j) = &existing {
        if j.status == Status::Completed || (j.status.active() && j.mode == mode) {
            return Ok(j.clone());
        }
    }
    let mut j = existing.unwrap_or_else(|| Job {
        id: plan.id,
        media_id,
        track,
        translate,
        language: plan.language,
        mode,
        status: Status::Queued,
        total: m.duration_ms.div_ceil(BLOCK),
        completed: 0,
        current_block: None,
        error: None,
        done: BTreeSet::new(),
    });
    j.mode = mode;
    j.status = Status::Queued;
    update(&app, &state, &mut q, j)
}
#[tauri::command]
pub async fn media_job_control(
    app: AppHandle,
    state: State<'_, AppState>,
    service: State<'_, Service>,
    job_id: String,
    action: Action,
) -> AppResult<Job> {
    let mut q = lock(&service.queue)?;
    let mut j = q
        .jobs
        .iter()
        .find(|j| j.id == job_id)
        .cloned()
        .ok_or_else(|| AppError::NotFound("job".into()))?;
    if j.status == Status::Completed {
        return Err(invalid("Already completed"));
    }
    match action {
        Action::Pause if j.status.active() => j.status = Status::Paused,
        Action::Cancel => j.status = Status::Cancelled,
        Action::Resume if !j.status.active() => j.status = Status::Queued,
        Action::Watch => j.mode = Mode::Watch,
        Action::Full => j.mode = Mode::Full,
        _ => return Err(invalid("Invalid job transition")),
    }
    update(&app, &state, &mut q, j)
}
fn update(app: &AppHandle, s: &AppState, q: &mut Queue, mut j: Job) -> AppResult<Job> {
    if j.status != Status::Failed {
        j.error = None;
    }
    // A mode change may keep the current block; only future priorities change.
    let continuing = j.status.active()
        && q.active
            .as_ref()
            .is_some_and(|(id, stop)| *id == j.id && !stop.load(Ordering::Acquire));
    if continuing {
        j.status = Status::Running;
    } else {
        j.current_block = None;
    }
    store::save(&s.db, &j, None)?;
    let preempt = j.mode == Mode::Watch
        && j.status.active()
        && q.playback
            .as_ref()
            .is_some_and(|p| p.media_id == j.media_id && p.track == j.track);
    if !continuing {
        if preempt {
            q.interrupt(None)
        } else {
            q.interrupt(Some(&j.id))
        }
    }
    if let Some(old) = q.jobs.iter_mut().find(|x| x.id == j.id) {
        *old = j.clone()
    } else {
        q.jobs.push(j.clone())
    }
    if !q.running && j.status.active() {
        q.running = true;
        tauri::async_runtime::spawn(scheduler::run(app.clone()));
    }
    app.emit("media:job", &j)?;
    Ok(j)
}

#[tauri::command]
pub async fn media_subtitles(
    state: State<'_, AppState>,
    service: State<'_, Service>,
    job_id: String,
    start_ms: Option<u64>,
    end_ms: Option<u64>,
) -> AppResult<Vec<Cue>> {
    if !lock(&service.queue)?.jobs.iter().any(|j| j.id == job_id) {
        return Err(AppError::NotFound("job".into()));
    }
    let (start, end) = (start_ms.unwrap_or(0), end_ms.unwrap_or(i64::MAX as u64));
    if end <= start {
        return Err(invalid("Invalid time range"));
    }
    store::lines(&state.db, &job_id, start, end)
}
#[tauri::command]
pub async fn media_export(
    state: State<'_, AppState>,
    service: State<'_, Service>,
    job_id: String,
    path: String,
) -> AppResult<usize> {
    let lines = media_subtitles(state, service, job_id, None, None).await?;
    let output = match std::path::Path::new(&path)
        .extension()
        .and_then(|e| e.to_str())
        .map(str::to_lowercase)
        .as_deref()
    {
        Some("srt") => store::srt(&lines),
        Some("json") => serde_json::to_string_pretty(&lines)?,
        _ => return Err(invalid("Expected .srt or .json")),
    };
    tokio::fs::write(path, output).await?;
    Ok(lines.len())
}
