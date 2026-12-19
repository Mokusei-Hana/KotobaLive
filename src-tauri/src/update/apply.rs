use super::*;
use crate::asr::models::ModelFileLock;
use std::{process::Command, thread, time::Instant};

fn remove(path: &Path) -> AppResult<()> {
    match fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e.into()),
        _ => Ok(()),
    }
}
pub(super) fn discard(base: &Path) -> AppResult<()> {
    let dir = cache(base);
    if dir.join("journal.json").exists() {
        return Err(error("更新事务尚未完成"));
    }
    remove(&dir.join("pending.json"))
}
pub(super) fn pending(base: &Path, data: &Path, settings: &Settings) -> AppResult<(Plan, Feed)> {
    let plan: Plan = read(&cache(base).join("pending.json"))?;
    let feed = plan.envelope.verify(settings.channel)?;
    if plan.data != data
        || plan.from != CURRENT
        || plan.channel != settings.channel
        || !eligible(CURRENT, &feed)?
        || feed.sequence < settings.sequence[settings.channel as usize]
    {
        return Err(error("更新计划已失效，请取消并重新检查"));
    }
    Ok((plan, feed))
}
fn replace(src: &Path, dest: &Path, asset: Option<&Asset>) -> AppResult<()> {
    let temp = tempfile::NamedTempFile::new_in(dest.parent().unwrap())?;
    fs::copy(src, temp.path())?;
    temp.as_file().sync_all()?;
    if asset.is_some_and(|a| !a.matches(temp.path())) {
        return Err(error("替换前校验失败"));
    }
    temp.persist(dest).map_err(|e| e.error)?;
    Ok(())
}
#[derive(Serialize, Deserialize)]
struct Journal {
    plan: Plan,
    existed: Vec<bool>,
}
fn backup(base: &Path, index: usize) -> PathBuf {
    cache(base).join(format!("{index}.bak"))
}
fn selected(plan: &Plan, feed: &Feed) -> AppResult<Vec<Asset>> {
    plan.names
        .iter()
        .map(|n| {
            feed.files
                .iter()
                .find(|f| f.name == *n)
                .cloned()
                .ok_or_else(|| error("未知文件"))
        })
        .collect()
}
fn finish(base: &Path, plan: &Plan, files: &[Asset], rollback: bool) -> AppResult<()> {
    let dir = cache(base);
    if rollback {
        let journal: Journal = read(&dir.join("journal.json"))?;
        for (i, f) in files.iter().enumerate().rev() {
            let dest = f.target(base, &plan.data);
            if f.kind == Kind::Cuda {
                if !journal.existed[i]
                    && fs::read_to_string(&dest).ok().as_deref() == Some(&f.sha256)
                {
                    let trash = tempfile::tempdir_in(dest.parent().unwrap().parent().unwrap())?;
                    fs::rename(dest.parent().unwrap(), trash.path().join("cuda"))?;
                }
            } else if journal.existed[i] {
                // A failed atomic replacement may have left the original locked.
                if !dest.try_exists()? || f.matches(&dest) {
                    replace(&backup(base, i), &dest, None)?;
                }
            } else if f.matches(&dest) {
                remove(&dest)?
            }
        }
    }
    remove(&dir.join("pending.json"))?;
    remove(&dir.join("journal.json"))?;
    for (i, f) in files.iter().enumerate() {
        let _ = remove(&backup(base, i));
        let _ = remove(&f.blob(base));
    }
    Ok(())
}
fn apply(
    base: &Path,
    plan: &Plan,
    files: &[Asset],
    test: impl FnOnce() -> AppResult<()>,
) -> AppResult<()> {
    let dir = cache(base);
    let mut locks = Vec::new();
    let mut existed = Vec::new();
    for (i, f) in files.iter().enumerate() {
        f.validate()?;
        let dest = f.target(base, &plan.data);
        match f.kind {
            Kind::Model => locks.push(ModelFileLock::try_acquire(
                &plan.data.join("models"),
                &f.name,
                "update",
            )?),
            Kind::Cuda => {
                locks.push(ModelFileLock::try_acquire(
                    &plan.data.join("components"),
                    "release",
                    "update",
                )?);
                if dest.parent().unwrap().exists() {
                    return Err(error("CUDA 版本目录已存在，请通过组件管理修复"));
                }
            }
            _ => (),
        }
        if !f.matches(&f.blob(base)) {
            return Err(error("暂存文件校验失败"));
        }
        existed.push(dest.try_exists()?);
        if dest.exists() {
            replace(&dest, &backup(base, i), None)?
        }
    }
    save(
        &dir.join("journal.json"),
        &Journal {
            plan: plan.clone(),
            existed,
        },
    )?;
    let result = (|| {
        for f in files {
            if f.kind == Kind::Cuda {
                releases::install_version(
                    &plan.data.join("components"),
                    releases::verified(&f.blob(base), &f.sha256)?,
                    &f.sha256,
                    &f.version,
                    |_| {},
                )?;
            } else {
                replace(&f.blob(base), &f.target(base, &plan.data), Some(f))?;
            }
        }
        test()
    })();
    finish(base, plan, files, result.is_err())?;
    result
}
pub(super) fn hot(base: &Path, plan: &Plan, files: &[Asset]) -> AppResult<()> {
    let _lock = ModelFileLock::try_acquire(&cache(base), "apply", "update")?;
    apply(base, plan, files, || Ok(()))
}
fn helper(base: &Path) -> PathBuf {
    cache(base).join("Updater.exe")
}
pub(super) fn launch(base: &Path, data: &Path, settings: &Settings) -> AppResult<()> {
    pending(base, data, settings)?;
    if !std::env::current_exe()?
        .file_name()
        .unwrap()
        .eq_ignore_ascii_case("kotobalive.exe")
    {
        return Err(error("请恢复主程序原文件名 KotobaLive.exe"));
    }
    let dir = cache(base);
    let _lock = ModelFileLock::try_acquire(&dir, "apply", "update")?;
    for entry in fs::read_dir(base)? {
        let entry = entry?;
        let name = entry.file_name();
        if name.to_string_lossy().ends_with(".dll") && app_file(&name.to_string_lossy()) {
            fs::copy(entry.path(), dir.join(name))?;
        }
    }
    fs::copy(std::env::current_exe()?, helper(base))?;
    Command::new(helper(base))
        .arg("--apply")
        .arg(std::process::id().to_string())
        .current_dir(&dir)
        .spawn()?;
    Ok(())
}
#[cfg(windows)]
fn wait_exit(pid: u32) -> AppResult<()> {
    use windows::Win32::{
        Foundation::{CloseHandle, WAIT_OBJECT_0},
        System::Threading::{OpenProcess, WaitForSingleObject, PROCESS_SYNCHRONIZE},
    };
    unsafe {
        match OpenProcess(PROCESS_SYNCHRONIZE, false, pid) {
            Ok(handle) => {
                let result = WaitForSingleObject(handle, 60000);
                let _ = CloseHandle(handle);
                if result != WAIT_OBJECT_0 {
                    return Err(error("等待旧进程退出超时"));
                }
            }
            Err(e) if e.code().0 as u32 == 0x80070057 => (),
            Err(e) => return Err(error(e)),
        }
    }
    Ok(())
}
fn start_and_check(base: &Path) -> AppResult<()> {
    let ready = cache(base).join("healthy");
    remove(&ready)?;
    let mut child = Command::new(base.join("kotobalive.exe"))
        .current_dir(base)
        .arg("--update-test")
        .spawn()?;
    let start = Instant::now();
    loop {
        if child.try_wait()?.is_some() {
            return Err(error("新版启动失败"));
        }
        if ready.exists() {
            remove(&ready)?;
            return Ok(());
        }
        if start.elapsed() > Duration::from_secs(90) {
            child.kill()?;
            child.wait()?;
            return Err(error("新版启动超时"));
        }
        thread::sleep(Duration::from_millis(200));
    }
}
fn recover(base: &Path) -> AppResult<()> {
    let journal: Journal = read(&cache(base).join("journal.json"))?;
    let plan = journal.plan;
    let feed = plan.envelope.verify(plan.channel)?;
    let files = selected(&plan, &feed)?;
    if journal.existed.len() != files.len() {
        return Err(error("更新日志损坏"));
    }
    finish(base, &plan, &files, true)?;
    fs::write(cache(base).join("result"), "更新中断，已恢复")?;
    Ok(())
}
fn worker(base: &Path, recovery: bool) -> AppResult<()> {
    let dir = cache(base);
    let _lock = ModelFileLock::try_acquire(&dir, "apply", "update")?;
    if recovery {
        recover(base)?;
    } else {
        let result = (|| {
            let plan: Plan = read(&dir.join("pending.json"))?;
            let settings = read(&plan.data.join("updates.json"))?;
            let (plan, feed) = pending(base, &plan.data, &settings)?;
            let files = selected(&plan, &feed)?;
            let updating_app = files.iter().any(|a| a.kind == Kind::App);
            for f in &feed.files {
                if updating_app
                    && f.kind == Kind::App
                    && !files.iter().any(|a| a.name == f.name)
                    && !f.matches(&base.join(&f.name))
                {
                    return Err(error("增量基线已变化"));
                }
            }
            apply(base, &plan, &files, || start_and_check(base))
        })();
        if let Err(e) = result {
            if dir.join("journal.json").exists() {
                recover(base)?
            }
            discard(base)?;
            fs::write(dir.join("result"), e.to_string())?;
        } else {
            return Ok(());
        }
    }
    Command::new(base.join("kotobalive.exe"))
        .current_dir(base)
        .spawn()?;
    Ok(())
}
pub fn bootstrap() -> AppResult<bool> {
    let base = root()?;
    let arg = std::env::args_os().nth(1).unwrap_or_default();
    if base.ends_with(".kotoba-update") && std::env::current_exe()?.ends_with("Updater.exe") {
        #[cfg(windows)]
        wait_exit(
            std::env::args()
                .nth(2)
                .ok_or_else(|| error("缺少进程号"))?
                .parse()
                .map_err(error)?,
        )?;
        worker(base.parent().unwrap(), arg == "--recover")?;
        return Ok(true);
    }
    if arg != "--update-test" && cache(&base).join("journal.json").exists() {
        let _lock = ModelFileLock::try_acquire(&cache(&base), "apply", "update")?;
        if helper(&base).is_file() {
            Command::new(helper(&base))
                .arg("--recover")
                .arg(std::process::id().to_string())
                .spawn()?;
            return Ok(true);
        }
        recover(&base)?;
    }
    Ok(false)
}
pub fn healthy(app: &AppHandle) {
    if std::env::args_os()
        .nth(1)
        .is_some_and(|a| a == "--update-test")
    {
        if let Ok(base) = root() {
            let dir = cache(&base);
            if dir.join("journal.json").exists() {
                let _ = fs::write(dir.join("healthy"), "ok");
                change(app, |s| {
                    reset(s);
                    s.phase = Phase::Applied
                });
            }
        }
    }
}
