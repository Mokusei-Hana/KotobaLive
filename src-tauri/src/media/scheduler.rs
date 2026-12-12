use super::*;
use pipeline::{Model, Work};

impl Job {
    pub(super) fn discard_previews(&mut self) {
        if !self.preview.is_empty() {
            self.preview.clear();
            self.subtitle_revision += 1;
        }
    }

    fn cue_event(&self, block: u64, cues: &[Cue]) -> serde_json::Value {
        serde_json::json!({
            "job_id": self.id, "block": block, "cues": cues,
            "preview_count": self.preview.len(), "committed_count": self.committed_count,
            "subtitle_revision": self.subtitle_revision,
        })
    }
}

fn preview(app: &AppHandle, id: &str, n: u64, lines: &[Cue]) {
    let service = app.state::<Service>();
    let Ok(mut q) = service.queue.lock() else {
        return;
    };
    if !q
        .active
        .as_ref()
        .is_some_and(|(active, stop)| active == id && !stop.load(Ordering::Acquire))
    {
        return;
    }
    if let Some(j) = q
        .jobs
        .iter_mut()
        .find(|j| j.id == id && j.current_block == Some(n))
    {
        j.preview.extend_from_slice(lines);
        j.subtitle_revision += 1;
        let _ = app.emit("media:preview", j.cue_event(n, lines));
    }
}

fn next(j: &Job, p: Option<&Playback>, rtf: f64) -> Option<u64> {
    let missing = |n: &u64| !j.done.contains(n);
    if let Some(p) = p.filter(|p| p.matches(j)) {
        let current = (p.position_ms / BLOCK).min(j.total - 1);
        let ahead = (3. + rtf * p.speed * 3.).ceil().min(10.) as u64;
        if let Some(n) = (current..(current + ahead).min(j.total))
            .chain(current.checked_sub(1))
            .find(missing)
        {
            return Some(n);
        }
    }
    if j.mode == Mode::Full {
        (0..j.total).find(missing)
    } else {
        None
    }
}
fn pick(q: &mut Queue, busy: bool, rtf: f64, mut notify: impl FnMut(&Job)) -> Option<(Job, u64)> {
    let mut selected = None;
    // Prioritize active playback even when an earlier full-file job has a backlog.
    for priority in 0..3 {
        for j in &mut q.jobs {
            let rank = if j.mode == Mode::Watch {
                0
            } else if q.playback.as_ref().is_some_and(|p| p.matches(j)) {
                1
            } else {
                2
            };
            if !j.status.active() || rank != priority {
                continue;
            }
            let old = (j.status, j.current_block);
            j.current_block = None;
            if busy {
                j.status = Status::Blocked
            } else if let Some(n) = next(j, q.playback.as_ref(), rtf) {
                if selected.is_none() {
                    j.status = Status::Running;
                    j.current_block = Some(n);
                    selected = Some((j.clone(), n));
                } else {
                    j.status = Status::Queued
                }
            } else {
                j.status = Status::Waiting
            }
            if old != (j.status, j.current_block) {
                notify(j);
            }
        }
    }
    selected
}
pub(super) async fn run(app: AppHandle) {
    let service = app.state::<Service>();
    let s = app.state::<AppState>();
    let mut model = None;
    let mut rtf = 0.5;
    loop {
        let stop = Arc::new(AtomicBool::new(false));
        let item = {
            let Ok(mut q) = service.queue.lock() else {
                return;
            };
            if service.shutdown.load(Ordering::Acquire) || !q.jobs.iter().any(|j| j.status.active())
            {
                q.running = false;
                return;
            }
            let item = pick(&mut q, s.asr.realtime_busy(), rtf, |j| {
                let _ = app.emit("media:job", j);
            });
            q.active = item.as_ref().map(|(j, _)| (j.id.clone(), stop.clone()));
            item
        };
        let Some((job, n)) = item else {
            model = None;
            tokio::time::sleep(Duration::from_millis(250)).await;
            continue;
        };
        let started = Instant::now();
        let result = process(&app, &s, &job, n, &mut model, stop.clone()).await;
        let Ok(mut q) = service.queue.lock() else {
            return;
        };
        q.active = None;
        if stop.load(Ordering::Acquire) {
            if let Some(j) = q
                .jobs
                .iter_mut()
                .find(|j| j.id == job.id && !j.preview.is_empty())
            {
                j.discard_previews();
                let _ = app.emit("media:preview", j.cue_event(n, &[]));
            }
            drop(q);
            model = None;
            continue;
        }
        let j = q.jobs.iter_mut().find(|j| j.id == job.id).unwrap();
        j.current_block = None;
        let result = result.and_then(|lines| {
            let mut updated = j.clone();
            updated.preview.clear();
            updated.subtitle_revision += 1;
            updated.committed_count += lines.len();
            updated.done.insert(n);
            updated.completed = updated.done.len() as u64;
            updated.status = if updated.completed == updated.total {
                Status::Completed
            } else {
                Status::Queued
            };
            store::save(&s.db, &updated, Some((n, &lines)))?;
            *j = updated;
            rtf = 0.7 * rtf + 0.3 * started.elapsed().as_secs_f64() / (BLOCK as f64 / 1000.);
            let _ = app.emit("media:subtitles", j.cue_event(n, &lines));
            Ok(())
        });
        if let Err(e) = result {
            j.discard_previews();
            j.status = Status::Failed;
            j.error = Some(serde_json::json!(e));
            let _ = store::save(&s.db, j, None);
        }
        let _ = app.emit("media:job", &*j);
        if j.status == Status::Completed {
            let _ = app.emit("media:completed", &*j);
        }
        let failed = j.status == Status::Failed;
        drop(q);
        if failed {
            model = None
        }
    }
}

async fn process(
    app: &AppHandle,
    s: &AppState,
    j: &Job,
    n: u64,
    model: &mut Option<Model>,
    stop: Arc<AtomicBool>,
) -> AppResult<Vec<Cue>> {
    let media = store::file(&s.db, &j.media_id)?;
    let plan = Plan::new(s, &media, j.track, j.translate)?;
    if plan.id != j.id {
        return Err(invalid("Settings changed, start a new job"));
    }
    let previous = if n > 0 {
        store::block(&s.db, &j.id, n - 1)?.unwrap_or_default()
    } else {
        vec![]
    };
    // A translated job may finish recognition before its translation succeeds.
    // Stage raw text separately so it cannot silently commit another job's block.
    let raw_cache = format!("raw:{}", plan.raw);
    let cached = match store::block(&s.db, &plan.raw, n)? {
        Some(lines) => Some(lines),
        None => store::block(&s.db, &raw_cache, n)?,
    };
    let (plan, previous, mut lines) = if let Some(cached) = cached {
        if j.translate {
            preview(app, &j.id, n, &cached);
        }
        (plan, previous, cached)
    } else {
        let work = Work {
            plan,
            media,
            track: j.track,
            block: n,
            previous,
            stop: stop.clone(),
        };
        let asr = s.asr.clone();
        let handle = app.clone();
        let mut resident = model.take();
        let mut task = tauri::async_runtime::spawn_blocking(move || {
            let result = work.recognize(&asr, &mut resident, |cue| {
                preview(&handle, &work.plan.id, n, std::slice::from_ref(cue));
            });
            (work, resident, result)
        });
        let (work, resident, result) = loop {
            tokio::select! {
                result=&mut task=>break result.map_err(|e|AppError::Internal(e.to_string()))?,
                _=tokio::time::sleep(Duration::from_millis(60))=>if s.asr.realtime_busy(){stop.store(true,Ordering::Release)}
            }
        };
        *model = resident;
        let lines = result?;
        if stop.load(Ordering::Acquire) {
            return Ok(vec![]);
        }
        if j.translate {
            s.db.with_conn(|c| store::put(c, &raw_cache, n, &lines))?
        }
        (work.plan, work.previous, lines)
    };
    translate(s, &plan, &mut lines, &previous, &stop).await?;
    Ok(lines)
}

async fn translate(
    s: &AppState,
    plan: &Plan,
    lines: &mut [Cue],
    previous: &[Cue],
    stop: &AtomicBool,
) -> AppResult<()> {
    let client = s.translation.llm_client();
    tokio::select! {
        result=plan.translate(client.as_ref(),lines,previous)=>result,
        _=async{while !stop.load(Ordering::Acquire)&&!s.asr.realtime_busy(){tokio::time::sleep(Duration::from_millis(60)).await}}=>{
            stop.store(true,Ordering::Release);Ok(())
        }
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    fn job() -> Job {
        Job {
            id: "test".into(),
            media_id: "clip".into(),
            track: 2,
            language: "ja".into(),
            translate: false,
            mode: Mode::Watch,
            status: Status::Running,
            total: 20,
            completed: 0,
            committed_count: 0,
            subtitle_revision: 0,
            preview: Vec::new(),
            current_block: None,
            error: None,
            done: BTreeSet::new(),
        }
    }
    #[test]
    fn realtime_preempts_queue_then_playback_wins() {
        let mut first = job();
        first.mode = Mode::Full;
        first.media_id = "other".into();
        let mut current = job();
        current.mode = Mode::Full;
        let mut q = Queue {
            playback: Some(Playback {
                media_id: current.media_id.clone(),
                track: 2,
                position_ms: 4 * BLOCK,
                paused: false,
                speed: 1.,
                volume: 100.,
                ended: false,
                ..Default::default()
            }),
            jobs: vec![first, current],
            ..Default::default()
        };
        assert!(pick(&mut q, true, 0.5, |_| {}).is_none());
        assert!(q.jobs.iter().all(|j| j.status == Status::Blocked));
        let (selected, n) = pick(&mut q, false, 0.5, |_| {}).unwrap();
        assert_eq!(selected.media_id, "clip");
        assert_eq!(n, 4);
        q.jobs[1].status = Status::Paused;
        assert_eq!(
            pick(&mut q, false, 0.5, |_| {}).unwrap().0.media_id,
            "other"
        );
    }
    #[test]
    fn watch_follows_seek_and_full_fills_holes() {
        let mut j = job();
        let mut p = Playback {
            media_id: j.media_id.clone(),
            track: 2,
            position_ms: 0,
            paused: false,
            speed: 1.,
            volume: 100.,
            ended: false,
            ..Default::default()
        };
        assert_eq!(next(&j, Some(&p), 0.), Some(0));
        j.done.extend(0..3);
        assert_eq!(next(&j, Some(&p), 0.), None);
        assert_eq!(next(&j, Some(&p), 1.), Some(3));
        p.position_ms = 12 * BLOCK;
        assert_eq!(next(&j, Some(&p), 1.), Some(12));
        p.track = 1;
        assert_eq!(next(&j, Some(&p), 1.), None);
        j.mode = Mode::Full;
        assert_eq!(next(&j, None, 1.), Some(3));
    }
    #[test]
    fn changing_layout_keeps_asr_but_watch_follows_the_actual_stream() {
        let job = job();
        let stop = Arc::new(AtomicBool::new(false));
        let mut p = Playback {
            media_id: job.media_id.clone(),
            track: job.track,
            ..Default::default()
        };
        let mut q = Queue {
            active: Some((job.id.clone(), stop.clone())),
            playback: Some(p.clone()),
            jobs: vec![job],
            ..Default::default()
        };
        p.layout = Layout::Detached;
        p.fullscreen = true;
        p.speed = 1.5;
        q.set_playback(Some(p.clone()), false);
        assert!(!stop.load(Ordering::Acquire));
        p.track = 0;
        q.set_playback(Some(p.clone()), false);
        assert!(stop.load(Ordering::Acquire));
        stop.store(false, Ordering::Release);
        q.jobs[0].mode = Mode::Full;
        p.track = 2;
        q.set_playback(Some(p.clone()), false);
        q.set_playback(None, false);
        assert!(!stop.load(Ordering::Acquire));
        q.set_playback(Some(p.clone()), false);
        p.position_ms = 9 * BLOCK;
        q.set_playback(Some(p), true);
        assert!(stop.load(Ordering::Acquire));
    }

    #[test]
    fn restore_sparse_silent_and_bilingual_blocks() -> AppResult<()> {
        let db = crate::db::Database::open_in_memory()?;
        let j = job();
        let cue = Cue {
            id: "a".into(),
            start_ms: 39900,
            end_ms: 42000,
            text: "こんにちは".into(),
            translation: Some("你好".into()),
        };
        store::save(&db, &j, Some((2, &[cue])))?;
        store::save(&db, &j, Some((0, &[])))?;
        let recovered = store::restore(&db)?.pop().unwrap();
        assert_eq!(recovered.status, Status::Paused);
        assert_eq!(recovered.completed, 2);
        assert_eq!(recovered.committed_count, 1);
        assert!(recovered.preview.is_empty());
        assert_eq!(recovered.done, BTreeSet::from([0, 2]));
        let lines = store::lines(&db, &j.id, 39800, 40000)?;
        assert_eq!(
            store::srt(&lines),
            "1\n00:00:39,900 --> 00:00:42,000\nこんにちは\n你好\n\n"
        );
        assert!(store::lines(&db, &j.id, 42000, 50000)?.is_empty());
        Ok(())
    }
}
