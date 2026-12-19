use super::*;
use crate::db::Database;
use crate::storage::exporter::format_srt_timestamp;
use rusqlite::{params, OptionalExtension};

pub(super) fn save_media(db: &Database, m: &Media) -> AppResult<()> {
    db.with_conn(|c| {
        c.execute(
            "INSERT OR REPLACE INTO media_files VALUES(?,?)",
            params![m.id, serde_json::to_string(m)?],
        )?;
        Ok(())
    })
}
pub(super) fn file(db: &Database, id: &str) -> AppResult<Media> {
    db.with_conn(|c| {
        let data: String = c
            .query_row("SELECT metadata FROM media_files WHERE id=?", [id], |r| {
                r.get(0)
            })
            .optional()?
            .ok_or_else(|| AppError::NotFound("media".into()))?;
        Ok(serde_json::from_str(&data)?)
    })
}
pub(super) fn restore(db: &Database) -> AppResult<Vec<Job>> {
    db.with_conn(|c| {
        let mut stmt = c.prepare("SELECT payload FROM media_jobs ORDER BY rowid")?;
        let mut jobs = vec![];
        for row in stmt.query_map([], |r| r.get::<_, String>(0))? {
            let mut job: Job = serde_json::from_str(&row?)?;
            if job.status.active() {
                job.current_block = None;
                job.status = Status::Paused
            }
            let mut blocks = c.prepare(
                "SELECT block, json_array_length(cues) FROM media_blocks WHERE cache_key=?",
            )?;
            job.committed_count = 0;
            for block in blocks.query_map([&job.id], |r| Ok((r.get(0)?, r.get::<_, usize>(1)?)))? {
                let (index, count) = block?;
                job.done.insert(index);
                job.committed_count += count;
            }
            job.completed = job.done.len() as u64;
            if job.completed == job.total {
                job.status = Status::Completed;
                job.error = None;
            }
            jobs.push(job);
        }
        Ok(jobs)
    })
}
pub(super) fn save(db: &Database, j: &Job, cues: Option<(u64, &[Cue])>) -> AppResult<()> {
    db.with_conn(|c| {
        let tx = c.transaction()?;
        if let Some((n, lines)) = cues {
            put(&tx, &j.id, n, lines)?;
            if !j.translate {
                // The committed raw block now serves both types of job.
                tx.execute(
                    "DELETE FROM media_blocks WHERE cache_key=? AND block=?",
                    params![format!("raw:{}", j.id), n],
                )?;
            }
        }
        tx.execute(
            "INSERT INTO media_jobs VALUES(?,?) ON CONFLICT(id) DO UPDATE SET payload=excluded.payload",
            params![j.id, serde_json::to_string(j)?],
        )?;
        tx.commit()?;
        Ok(())
    })
}
pub(super) fn put(c: &rusqlite::Connection, k: &str, n: u64, lines: &[Cue]) -> AppResult<()> {
    c.execute(
        "INSERT OR REPLACE INTO media_blocks VALUES(?,?,?)",
        params![k, n, serde_json::to_string(lines)?],
    )?;
    Ok(())
}
pub(super) fn block(db: &Database, k: &str, n: u64) -> AppResult<Option<Vec<Cue>>> {
    db.with_conn(|c| {
        let json: Option<String> = c
            .query_row(
                "SELECT cues FROM media_blocks WHERE cache_key=? AND block=?",
                params![k, n],
                |r| r.get(0),
            )
            .optional()?;
        Ok(json.map(|s| serde_json::from_str(&s)).transpose()?)
    })
}
pub(super) fn lines(db: &Database, k: &str, start: u64, end: u64) -> AppResult<Vec<Cue>> {
    db.with_conn(|c| {
        let mut stmt = c.prepare(
            "SELECT cues FROM media_blocks WHERE cache_key=? AND block BETWEEN ? AND ? ORDER BY block"
        )?;
        let mut out = vec![];
        let range = params![k, (start / BLOCK).saturating_sub(1), end / BLOCK + 1];
        for row in stmt.query_map(range, |r| r.get::<_, String>(0))? {
            let cues: Vec<Cue> = serde_json::from_str(&row?)?;
            out.extend(cues.into_iter().filter(|x| x.start_ms < end && x.end_ms > start))
        }
        Ok(out)
    })
}
pub(super) fn srt(lines: &[Cue]) -> String {
    let mut out = String::new();
    for (i, x) in lines.iter().enumerate() {
        out.push_str(&format!(
            "{}\n{} --> {}\n{}\n",
            i + 1,
            format_srt_timestamp(x.start_ms),
            format_srt_timestamp(x.end_ms),
            x.text.lines().collect::<Vec<_>>().join(" ")
        ));
        if let Some(t) = &x.translation {
            out.push_str(&t.lines().collect::<Vec<_>>().join(" "));
            out.push('\n')
        }
        out.push('\n')
    }
    out
}
