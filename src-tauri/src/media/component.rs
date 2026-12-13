//! Optional runtime only. Media files, the job database and settings live elsewhere.
use super::{invalid, lock, player, Control, Operation, Service, Status as JobStatus};
use crate::{
    asr::models::{ModelDownloadStatus, ModelFileLock, ModelManager},
    error::{AppError, AppResult},
    releases::{self, ComponentDownload, Network},
    update, AppState,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
    sync::Mutex,
};
use tauri::{AppHandle, Emitter, Manager};
use tokio::sync::{Mutex as AsyncMutex, RwLock, RwLockReadGuard};

const FILES: [&str; 3] = ["ffmpeg.exe", "ffprobe.exe", "libmpv-2.dll"];

pub(super) fn root() -> PathBuf {
    releases::components().join("media")
}

#[derive(Deserialize, Serialize, Clone)]
struct Pack {
    kind: String,
    version: String,
    size: u64,
    sha256: String,
}

impl Pack {
    fn bundled() -> Self {
        serde_json::from_str(include_str!("../../media-runtime.json"))
            .expect("pinned media manifest")
    }

    async fn latest(network: &Network) -> AppResult<Self> {
        let pack: Self = update::request_feed(network, "media")
            .await?
            .ok_or_else(|| invalid("未找到本地媒体更新清单"))?
            .verified()?;
        if pack.kind != "media" || pack.size == 0 || semver::Version::parse(&pack.version).is_err()
        {
            return Err(invalid("无效的本地媒体更新清单"));
        }
        Ok(pack)
    }

    fn path(&self) -> String {
        format!(
            "releases/download/pack-media-v{0}/KotobaLive_Media_{0}_x64.tar.xz",
            self.version
        )
    }

    fn installed(dir: &Path) -> Option<Self> {
        if !FILES.iter().all(|name| dir.join(name).is_file()) {
            return None;
        }
        serde_json::from_slice(&fs::read(dir.join("installed.json")).ok()?).ok()
    }

    fn prepare(&self, root: &Path, archive: &Path) -> AppResult<tempfile::TempDir> {
        if archive.metadata()?.len() != self.size {
            return Err(invalid("本地媒体组件大小不符，请更换下载源后重试"));
        }
        let file = releases::verified(archive, &self.sha256)?;
        let stage = releases::unpack(root, file)?;
        for name in &FILES[..2] {
            let mut command = std::process::Command::new(stage.path().join(name));
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                command.creation_flags(0x08000000);
            }
            if !command.arg("-version").output()?.status.success() {
                return Err(invalid("本地媒体解码器自检失败"));
            }
        }
        player::probe(&stage.path().join(FILES[2]))?;
        fs::write(
            stage.path().join("installed.json"),
            serde_json::to_vec(self)?,
        )?;
        Ok(stage)
    }
}

#[derive(Clone, Copy, Default, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum Phase {
    #[default]
    Idle,
    Checking,
    Downloading,
    Paused,
    Installing,
    Removing,
    Failed,
}

#[derive(Clone, Copy, Deserialize, Serialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum Action {
    Enable,
    Disable,
    Update,
    Repair,
    Remove,
    Pause,
    Resume,
}

#[derive(Clone, Serialize)]
pub struct Snapshot {
    enabled: bool,
    installed_version: Option<String>,
    has_files: bool,
    version: String,
    bytes: u64,
    downloaded: u64,
    phase: Phase,
    restart_required: bool,
    message: String,
    error: Option<String>,
    retry: Option<Action>,
}

impl Default for Snapshot {
    fn default() -> Self {
        let pack = Pack::bundled();
        Self {
            enabled: false,
            installed_version: None,
            has_files: false,
            version: pack.version,
            bytes: pack.size,
            downloaded: 0,
            phase: Phase::Idle,
            restart_required: false,
            message: String::new(),
            error: None,
            retry: None,
        }
    }
}

impl Snapshot {
    fn refresh(&mut self, root: &Path) {
        self.enabled = root.join("enabled").is_file();
        let removing = root.join("remove").exists();
        self.has_files = root.join("current").exists()
            || root.join("runtime.bin").is_file()
            || root.join("runtime.bin.part").is_file()
            || root.join("pending").is_dir();
        self.restart_required = removing || root.join("pending").exists();
        self.installed_version = if removing {
            None
        } else {
            Pack::installed(&root.join("current")).map(|p| p.version)
        };
    }
}

#[derive(Default)]
pub(super) struct Component {
    status: Mutex<Snapshot>,
    transfer: ComponentDownload,
    operation: AsyncMutex<()>,
    // Only runtime activation and shutdown need exclusive access, never downloads.
    access: RwLock<()>,
}

impl Component {
    pub(super) fn access(&self) -> AppResult<RwLockReadGuard<'_, ()>> {
        let guard = self
            .access
            .try_read()
            .map_err(|_| invalid("本地媒体组件正在切换"))?;
        let status = lock(&self.status)?;
        if !status.enabled || status.installed_version.is_none() {
            return Err(invalid("请先在设置中启用本地媒体组件"));
        }
        Ok(guard)
    }

    fn change(&self, app: &AppHandle, f: impl FnOnce(&mut Snapshot)) {
        let mut s = self.status.lock().unwrap();
        f(&mut s);
        let _ = app.emit_to("main", "media:component", &*s);
    }

    async fn install(&self, app: &AppHandle, action: Action) -> AppResult<&'static str> {
        let root = root();
        let current = Pack::installed(&root.join("current"));
        if action == Action::Enable && current.is_some() {
            return Ok("已启用本地媒体");
        }
        let network = app.state::<AppState>().config.get()?.github;
        let pinned = Pack::bundled();
        let installed = current.and_then(|p| semver::Version::parse(&p.version).ok());
        let minimum =
            semver::Version::parse(&pinned.version).map_err(|_| invalid("组件版本无效"))?;
        let pack = if action == Action::Update || installed.as_ref().is_some_and(|v| *v > minimum) {
            let pack = Pack::latest(&network).await?;
            let latest = semver::Version::parse(&pack.version).unwrap();
            if latest < minimum || installed.as_ref().is_some_and(|v| latest < *v) {
                return Err(invalid("本地媒体更新清单版本过旧，请更换下载源"));
            }
            if action == Action::Update && installed.as_ref() == Some(&latest) {
                return Ok("本地媒体已是最新版本");
            }
            pack
        } else {
            pinned
        };

        let (client, address) = network.resolve_from(releases::RESOURCES, &pack.path())?;
        let manager = ModelManager::with_client(root.clone(), client)?;
        self.change(app, |s| {
            s.version = pack.version.clone();
            s.bytes = pack.size;
            s.phase = Phase::Downloading;
        });
        let handle = app.clone();
        let Some(file) = self
            .transfer
            .run(manager, &address, "runtime.bin", pack.size, move |event| {
                let service = handle.state::<Service>();
                service.component.change(&handle, |s| {
                    s.downloaded = event.downloaded_bytes;
                    s.error = event.error;
                    s.phase = if event.status == ModelDownloadStatus::Paused {
                        Phase::Paused
                    } else {
                        Phase::Downloading
                    };
                });
            })
            .await?
        else {
            return Ok("");
        };
        self.change(app, |s| s.phase = Phase::Installing);
        let dir = root.clone();
        let stage = tokio::task::spawn_blocking(move || {
            let result = pack.prepare(&dir, &file);
            let _ = fs::remove_file(file);
            result
        })
        .await
        .map_err(|e| AppError::Internal(e.to_string()))??;
        let _guard = self.access.write().await;
        // Windows pins the libmpv API after the first real player. Leave that
        // process on one consistent set of binaries until it exits.
        let defer = player::loaded() || lock(&app.state::<Service>().queue)?.active.is_some();
        let dest = root.join(if defer { "pending" } else { "current" });
        releases::replace_dir(&root, stage.path(), &dest)?;
        Ok(if defer {
            "组件已就绪，完全退出并重新启动后生效"
        } else {
            "本地媒体组件已安装"
        })
    }

    async fn run(&self, app: &AppHandle, action: Action) -> AppResult<&'static str> {
        let root = root();
        let _file = ModelFileLock::try_acquire(releases::components(), "media", "本地媒体")
            .map_err(|_| invalid("本地媒体组件目录不可用或正在被其他实例使用"))?;
        fs::create_dir_all(&root)?;
        if action == Action::Disable || action == Action::Remove {
            let _guard = self.access.write().await;
            let service = app.state::<Service>();
            if root.join("enabled").exists() {
                fs::remove_file(root.join("enabled"))?;
            }
            {
                let mut queue = lock(&service.queue)?;
                queue.interrupt(None);
                for job in queue.jobs.iter_mut().filter(|j| j.status.active()) {
                    job.status = JobStatus::Paused;
                    job.current_block = None;
                    job.discard_previews();
                    let _ = app.emit("media:job", &*job);
                }
            }
            service
                .player
                .request(app, None, Operation::Control(Control::Close))
                .await?;
            if action == Action::Disable {
                return Ok("已禁用，保留组件和本地数据");
            }
            fs::write(root.join("remove"), [])?;
            if player::loaded() || lock(&service.queue)?.active.is_some() {
                return Ok("已禁用，完全退出后将在下次启动时清理组件");
            }
            remove_files(&root)?;
            return Ok("组件已卸载，字幕、历史和配置已保留");
        }
        if root.join("remove").exists() || root.join("pending").exists() {
            return Err(invalid("请完全退出并重新启动以完成组件变更"));
        }
        if action == Action::Enable {
            fs::write(root.join("enabled"), [])?;
            self.change(app, |s| s.enabled = true);
        }
        self.install(app, action).await
    }
}

fn remove_files(root: &Path) -> AppResult<()> {
    // Only remove files in our private runtime directory, never media source
    // files, user preferences, subtitle data or manually installed tools.
    for name in ["current", "pending"] {
        if root.join(name).exists() {
            fs::remove_dir_all(root.join(name))?;
        }
    }
    for name in [
        "runtime.bin",
        "runtime.bin.part",
        "runtime.bin.part.meta",
        "runtime.bin.lock",
        "remove",
    ] {
        if root.join(name).exists() {
            fs::remove_file(root.join(name))?;
        }
    }
    Ok(())
}

fn finish_pending(root: &Path) -> AppResult<()> {
    let pending = root.join("pending");
    if root.join("remove").exists() {
        remove_files(root)?;
    } else if pending.exists() {
        if Pack::installed(&pending).is_none() {
            return Err(invalid("待安装的媒体组件不完整，请重新安装"));
        }
        releases::replace_dir(root, &pending, &root.join("current"))?;
    }
    Ok(())
}

pub(crate) fn init(app: &AppHandle) {
    let root = root();
    let service = app.state::<Service>();
    let mut s = service.component.status.lock().unwrap();
    if root.join("pending").exists() || root.join("remove").exists() {
        if let Err(e) = ModelFileLock::try_acquire(releases::components(), "media", "本地媒体")
            .and_then(|_lock| finish_pending(&root))
        {
            s.phase = Phase::Failed;
            s.error = Some(e.to_string());
            s.retry = Some(Action::Remove);
        }
    }
    s.refresh(&root);
    if s.enabled && s.installed_version.is_none() && s.error.is_none() {
        let app = app.clone();
        tauri::async_runtime::spawn(async move {
            let _ = media_component_action(app, Action::Enable).await;
        });
    }
}

#[tauri::command]
pub async fn media_component_status(app: AppHandle) -> AppResult<Snapshot> {
    let service = app.state::<Service>();
    let s = lock(&service.component.status)?;
    Ok(s.clone())
}

#[tauri::command]
pub async fn media_component_action(app: AppHandle, action: Action) -> AppResult<()> {
    let service = app.state::<Service>();
    let component = &service.component;
    match action {
        Action::Pause => return component.transfer.control("pause").map(drop),
        Action::Resume => return component.transfer.control("resume").map(drop),
        _ => {}
    }
    let _op = match component.operation.try_lock() {
        Ok(guard) => guard,
        Err(_) if action == Action::Disable => {
            component.transfer.control("cancel")?;
            component.operation.lock().await
        }
        Err(_) => return Err(invalid("本地媒体组件操作正在进行中")),
    };
    component.change(&app, |s| {
        s.phase = if matches!(action, Action::Remove | Action::Disable) {
            Phase::Removing
        } else {
            Phase::Checking
        };
        s.message.clear();
        s.error = None;
        s.retry = None;
        s.downloaded = 0;
    });
    let result = component.run(&app, action).await;
    component.change(&app, |s| {
        s.refresh(&root());
        match result {
            Ok(message) => {
                if action == Action::Remove {
                    let pinned = Pack::bundled();
                    s.version = pinned.version;
                    s.bytes = pinned.size;
                }
                s.phase = Phase::Idle;
                s.message = message.into();
            }
            Err(ref e) => {
                s.phase = Phase::Failed;
                if s.error.is_none() {
                    s.error = Some(match e {
                        AppError::Asr(message) | AppError::InvalidInput(message) => message.clone(),
                        _ => e.to_string(),
                    });
                }
                s.retry = Some(action);
            }
        }
    });
    result.map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restart_activates_staged_runtime_and_uninstall_keeps_user_files() -> AppResult<()> {
        let data = tempfile::tempdir()?;
        let root = data.path().join("components/media");
        let current = root.join("current");
        let pending = root.join("pending");
        fs::create_dir_all(&current)?;
        fs::create_dir(&pending)?;
        fs::write(data.path().join("app.db"), b"subtitles")?;
        fs::write(root.join("enabled"), [])?;
        fs::write(current.join("old"), [])?;
        for name in FILES {
            fs::write(pending.join(name), [])?;
        }
        let pack = Pack::bundled();
        fs::write(pending.join("installed.json"), serde_json::to_vec(&pack)?)?;
        finish_pending(&root)?;

        let mut status = Snapshot::default();
        status.refresh(&root);
        assert!(status.enabled && !status.restart_required && !current.join("old").exists());
        assert_eq!(status.installed_version, Some(pack.version));

        fs::remove_file(root.join("enabled"))?;
        fs::write(root.join("runtime.bin.part"), [])?;
        fs::write(root.join("remove"), [])?;
        finish_pending(&root)?;
        status.refresh(&root);
        assert!(!status.enabled && !status.has_files && !status.restart_required);
        assert_eq!(fs::read(data.path().join("app.db"))?, b"subtitles");
        Ok(())
    }
}
