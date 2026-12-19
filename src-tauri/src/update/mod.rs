//! Signed Windows updates. Only the helper touches active program/model files.
mod apply;

use crate::{
    asr::models::{preset_model_catalog, ModelManager},
    error::{AppError, AppResult},
    releases::{self, Network},
    AppState,
};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::Write,
    path::{Path, PathBuf},
    sync::Mutex,
    time::Duration,
};
use tauri::{AppHandle, Emitter, Manager, State};
use tokio::sync::RwLock;

fn key() -> Option<&'static str> {
    option_env!("KOTOBA_UPDATE_PUBLIC_KEY").filter(|s| !s.is_empty())
}
const CURRENT: &str = env!("CARGO_PKG_VERSION");
static START: RwLock<bool> = RwLock::const_new(false);
static OP: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub async fn session_guard() -> AppResult<tokio::sync::RwLockReadGuard<'static, bool>> {
    let guard = START.read().await;
    if *guard {
        return Err(error("更新重启中"));
    }
    Ok(guard)
}
fn error(msg: impl ToString) -> AppError {
    AppError::InvalidInput(msg.to_string())
}
fn root() -> AppResult<PathBuf> {
    Ok(std::env::current_exe()?.parent().unwrap().to_owned())
}
fn cache(root: &Path) -> PathBuf {
    root.join(".kotoba-update")
}
fn save(path: &Path, value: &impl Serialize) -> AppResult<()> {
    let mut file = tempfile::NamedTempFile::new_in(path.parent().unwrap())?;
    serde_json::to_writer(&mut file, value)?;
    file.flush()?;
    file.as_file().sync_all()?;
    file.persist(path).map_err(|e| e.error)?;
    Ok(())
}
fn read<T: serde::de::DeserializeOwned>(path: &Path) -> AppResult<T> {
    Ok(serde_json::from_slice(&fs::read(path)?)?)
}

#[derive(Clone, Copy, Serialize, Deserialize, Default, PartialEq, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Channel {
    #[default]
    Stable,
    Beta,
}
impl Channel {
    fn name(self) -> &'static str {
        match self {
            Self::Stable => "stable",
            Self::Beta => "beta",
        }
    }
}
#[derive(Clone, Serialize, Deserialize)]
pub struct Settings {
    channel: Channel,
    automatic: bool,
    #[serde(default)]
    sequence: [u64; 2],
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            channel: Channel::Stable,
            automatic: true,
            sequence: [0; 2],
        }
    }
}

#[derive(Clone, Serialize, Deserialize)]
pub(crate) struct Envelope {
    payload: String,
    signature: String,
}
#[derive(Clone, Serialize, Deserialize)]
struct Feed {
    channel: Channel,
    sequence: u64,
    version: String,
    notes: String,
    delta_tag: Option<String>,
    files: Vec<Asset>,
    full: Asset,
}
#[derive(Clone, Serialize, Deserialize)]
struct Asset {
    kind: Kind,
    name: String,
    version: String,
    asset: String,
    #[serde(default)]
    tag: Option<String>,
    sha256: String,
    size: u64,
}
#[derive(Clone, Copy, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum Kind {
    App,
    Resource,
    Model,
    Cuda,
}
fn hex(s: &str) -> AppResult<Vec<u8>> {
    if !s.is_ascii() || s.len() % 2 != 0 {
        return Err(error("签名编码错误"));
    }
    (0..s.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&s[i..i + 2], 16).map_err(error))
        .collect()
}
fn version(s: &str) -> AppResult<semver::Version> {
    s.parse().map_err(error)
}
fn safe(s: &str) -> bool {
    !s.is_empty()
        && !s.contains("..")
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b))
}
impl Envelope {
    pub(crate) fn verified<T: serde::de::DeserializeOwned>(&self) -> AppResult<T> {
        let key = hex(key().ok_or_else(|| error("构建未配置更新公钥"))?)?;
        ring::signature::UnparsedPublicKey::new(&ring::signature::ED25519, key)
            .verify(self.payload.as_bytes(), &hex(&self.signature)?)
            .map_err(|_| error("清单签名无效"))?;
        Ok(serde_json::from_str(&self.payload)?)
    }

    fn verify(&self, channel: Channel) -> AppResult<Feed> {
        let feed: Feed = self.verified()?;
        let v = version(&feed.version)?;
        if feed.channel != channel
            || !safe(&feed.version)
            || feed
                .delta_tag
                .as_ref()
                .is_some_and(|tag| *tag != format!("delta-v{}", feed.version))
            || match channel {
                Channel::Stable => !v.pre.is_empty(),
                Channel::Beta => !v.pre.as_str().starts_with("beta."),
            }
        {
            return Err(error("更新通道或版本无效"));
        }
        let mut names = std::collections::HashSet::new();
        for file in feed.files.iter().chain([&feed.full]) {
            if file
                .tag
                .as_ref()
                .is_some_and(|tag| file.kind != Kind::Model || !safe(tag))
                || !safe(&file.asset)
                || file.sha256.len() != 64
                || hex(&file.sha256).is_err()
                || file.size == 0
                || !names.insert(file.name.to_ascii_lowercase())
            {
                return Err(error("更新文件描述无效"));
            }
            version(&file.version)?;
        }
        for f in &feed.files {
            f.validate()?;
        }
        if !feed
            .files
            .iter()
            .any(|f| f.kind == Kind::App && f.name == "kotobalive.exe" && f.version == feed.version)
        {
            return Err(error("缺少主程序"));
        }
        Ok(feed)
    }
}
impl Feed {
    fn repository(&self, file: &Asset) -> &'static str {
        match file.kind {
            Kind::Cuda | Kind::Model => releases::RESOURCES,
            _ if self.channel == Channel::Beta
                || (file.asset.starts_with("delta-") && self.delta_tag.is_some()) =>
            {
                releases::RESOURCES
            }
            _ => releases::REPO,
        }
    }

    fn download_path(&self, file: &Asset) -> String {
        if file.kind == Kind::Cuda {
            return format!("releases/download/cuda-v{}/{}", file.version, file.asset);
        }
        let tag = match file.kind {
            Kind::App | Kind::Resource if file.asset.starts_with("delta-") => &self.delta_tag,
            _ => &file.tag,
        };
        let tag = tag.clone().unwrap_or_else(|| format!("v{}", self.version));
        format!("releases/download/{tag}/{}", file.asset)
    }
}
impl Asset {
    fn validate(&self) -> AppResult<()> {
        let name = self.name.as_str();
        let valid = match self.kind {
            Kind::App => app_file(name),
            Kind::Resource => matches!(
                name,
                "LICENSE" | "BUILTIN_DICT_LICENSE.md" | "README.md" | "README_ZH.md"
            ),
            Kind::Model => preset_model_catalog().iter().any(|m| m.file_name == name),
            Kind::Cuda => name == "cuda" && safe(&self.version),
        };
        if !valid {
            return Err(error("更新目标不在白名单"));
        }
        Ok(())
    }
    fn target(&self, base: &Path, data: &Path) -> PathBuf {
        match self.kind {
            Kind::Model => data.join("models").join(&self.name),
            Kind::Cuda => data
                .join("components")
                .join(&self.version)
                .join("installed"),
            _ => base.join(&self.name),
        }
    }
    fn blob(&self, base: &Path) -> PathBuf {
        cache(base).join(format!("{}.bin", self.sha256))
    }
    fn matches(&self, path: &Path) -> bool {
        path.metadata().is_ok_and(|m| m.len() == self.size)
            && releases::verified(path, &self.sha256).is_ok()
    }
}
#[derive(Clone, Serialize, Deserialize)]
struct Plan {
    envelope: Envelope,
    channel: Channel,
    names: Vec<String>,
    data: PathBuf,
    from: String,
}
#[derive(Clone, Serialize, Default)]
#[serde(rename_all = "snake_case")]
enum Phase {
    #[default]
    Idle,
    Checking,
    FeedUnavailable,
    Available,
    Current,
    Downloading,
    Ready,
    Deferred,
    Restarting,
    Applied,
    RolledBack,
    Failed,
}
#[derive(Clone, Serialize, Default)]
pub struct Status {
    phase: Phase,
    settings: Settings,
    portable: bool,
    current: &'static str,
    configured: bool,
    target: Option<String>,
    notes: String,
    changes: Vec<Asset>,
    file: String,
    downloaded: u64,
    total: u64,
    fallback: bool,
    message: String,
    #[serde(skip)]
    source: Option<Envelope>,
}
struct Updates(Mutex<Status>);
fn change(app: &AppHandle, edit: impl FnOnce(&mut Status)) {
    let state = app.state::<Updates>();
    let mut s = state.0.lock().unwrap();
    edit(&mut s);
    let _ = app.emit("update:state", &*s);
}
#[tauri::command]
pub fn update_status(app: AppHandle) -> Status {
    app.state::<Updates>().0.lock().unwrap().clone()
}
fn settings_path(app: &AppHandle) -> PathBuf {
    app.state::<AppState>().paths.data_dir.join("updates.json")
}
fn reset(s: &mut Status) {
    *s = Status {
        settings: s.settings.clone(),
        portable: s.portable,
        current: CURRENT,
        configured: key().is_some(),
        ..Default::default()
    }
}
fn operation() -> AppResult<tokio::sync::MutexGuard<'static, ()>> {
    if START.try_read().map_or(true, |closing| *closing) {
        return Err(error("更新重启中"));
    }
    OP.try_lock().map_err(|_| error("更新任务正在执行"))
}
#[tauri::command]
pub async fn update_configure(app: AppHandle, channel: Channel, automatic: bool) -> AppResult<()> {
    let _op = operation()?;
    let mut settings = update_status(app.clone()).settings;
    if settings.channel != channel {
        apply::discard(&root()?)?;
        change(&app, reset);
    }
    settings.channel = channel;
    settings.automatic = automatic;
    save(&settings_path(&app), &settings)?;
    change(&app, |s| s.settings = settings);
    Ok(())
}

fn eligible(current: &str, feed: &Feed) -> AppResult<bool> {
    let now = version(current)?;
    Ok(version(&feed.version)? >= now || (!now.pre.is_empty() && feed.channel == Channel::Stable))
}
fn diff(base: &Path, data: &Path, portable: bool, feed: &Feed) -> Vec<Asset> {
    feed.files
        .iter()
        .filter(|f| {
            if !portable && f.name.starts_with("README") {
                return false;
            }
            let dest = f.target(base, data);
            match f.kind {
                Kind::Cuda => !releases::cuda_complete(dest.parent().unwrap(), &f.sha256),
                _ => !f.matches(&dest),
            }
        })
        .cloned()
        .collect()
}
async fn read_feed(response: reqwest::Response) -> AppResult<Option<Envelope>> {
    if response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(None);
    }
    let mut response = response
        .error_for_status()
        .map_err(|e| error(e.without_url()))?;
    let mut buf = Vec::new();
    while let Some(bytes) = response.chunk().await.map_err(|e| error(e.without_url()))? {
        if buf.len() + bytes.len() > 1024 * 1024 {
            return Err(error("清单过大"));
        }
        buf.extend_from_slice(&bytes);
    }
    Ok(Some(serde_json::from_slice(&buf)?))
}
pub(crate) async fn request_feed(network: &Network, channel: &str) -> AppResult<Option<Envelope>> {
    let (client, url) = network.resolve_from(
        releases::RESOURCES,
        &format!("releases/download/updates-{channel}/feed.json"),
    )?;
    let response = client
        .get(url)
        .timeout(Duration::from_secs(30))
        .send()
        .await
        .map_err(|e| error(e.without_url()))?;
    read_feed(response).await
}

async fn check(app: &AppHandle, network: &Network) -> AppResult<()> {
    let mut settings = update_status(app.clone()).settings;
    let channel = settings.channel;
    change(app, |s| {
        reset(s);
        s.phase = Phase::Checking
    });
    if key().is_none() {
        return Err(error("构建未配置更新公钥"));
    }
    let Some(source) = request_feed(network, channel.name()).await? else {
        change(app, |s| {
            s.phase = Phase::FeedUnavailable;
            let name = match channel {
                Channel::Stable => "正式版",
                Channel::Beta => "测试版",
            };
            s.message = format!(
                "暂未找到{name}的签名更新清单，当前仍使用 v{CURRENT}。请稍后重新检查或更换下载源。"
            );
        });
        return Ok(());
    };
    let feed = source.verify(channel)?;
    let high = &mut settings.sequence[channel as usize];
    if feed.sequence < *high {
        return Err(error("拒绝旧清单"));
    }
    *high = feed.sequence;
    save(&settings_path(app), &settings)?;
    let paths = app.state::<AppState>().paths.clone();
    let base = root()?;
    let changes = if eligible(CURRENT, &feed)? {
        let copy = feed.clone();
        tokio::task::spawn_blocking(move || diff(&base, &paths.data_dir, paths.is_portable, &copy))
            .await
            .map_err(error)?
    } else {
        vec![]
    };
    change(app, |s| {
        s.settings = settings;
        s.target = Some(feed.version);
        s.notes = feed.notes;
        s.source = Some(source);
        s.phase = if changes.is_empty() {
            Phase::Current
        } else {
            Phase::Available
        };
        s.changes = changes;
    });
    Ok(())
}

async fn fetch(app: &AppHandle, network: &Network, feed: &Feed, file: &Asset) -> AppResult<()> {
    let base = root()?;
    let blob = file.blob(&base);
    if blob.exists() {
        let cached = file.clone();
        let path = blob.clone();
        if tokio::task::spawn_blocking(move || cached.matches(&path))
            .await
            .map_err(error)?
        {
            return Ok(());
        }
        fs::remove_file(&blob)?
    }
    let (client, url) = network.resolve_from(feed.repository(file), &feed.download_path(file))?;
    let manager = ModelManager::with_client(cache(&base), client)?;
    let handle = app.clone();
    change(app, |s| {
        s.file = file.name.clone();
        s.total = file.size;
        s.downloaded = 0
    });
    manager
        .download_from_urls(
            "update",
            &format!("{}.bin", file.sha256),
            file.size,
            &[&url, &url],
            move |event| {
                change(&handle, |s| s.downloaded = event.downloaded_bytes);
            },
        )
        .await?;
    let asset = file.clone();
    tokio::task::spawn_blocking(move || {
        if !asset.matches(&blob) {
            fs::remove_file(blob)?;
            return Err(error("更新文件校验失败"));
        }
        Ok(())
    })
    .await
    .map_err(error)?
}
fn unpack(base: &Path, feed: &Feed, files: &[Asset]) -> AppResult<()> {
    let mut archive = zip::ZipArchive::new(fs::File::open(feed.full.blob(base))?).map_err(error)?;
    for file in files {
        let name = if file.name == "kotobalive.exe" {
            "KotobaLive.exe"
        } else {
            &file.name
        };
        let mut entry = archive
            .by_name(&format!("KotobaLive_{}_x64-portable/{name}", feed.version))
            .map_err(error)?;
        if entry.size() != file.size {
            return Err(error("完整包文件大小不符"));
        }
        let mut temp = tempfile::NamedTempFile::new_in(cache(base))?;
        std::io::copy(&mut entry, &mut temp)?;
        if !file.matches(temp.path()) {
            return Err(error("完整包文件校验失败"));
        }
        temp.persist(file.blob(base)).map_err(|e| e.error)?;
    }
    Ok(())
}
async fn stage(
    app: &AppHandle,
    network: &Network,
    names: Option<Vec<String>>,
    allow_downgrade: bool,
) -> AppResult<()> {
    let status = update_status(app.clone());
    if !matches!(status.phase, Phase::Available | Phase::Failed) {
        return Err(error("请先检查更新"));
    }
    let envelope = status.source.ok_or_else(|| error("请先检查更新"))?;
    let channel = status.settings.channel;
    let feed = envelope.verify(channel)?;
    let downgrade = version(&feed.version)? < version(CURRENT)?;
    let ids = names.unwrap_or_else(|| vec!["app".into()]);
    let core_selected = ids.iter().any(|id| id == "app");
    let files: Vec<_> = status
        .changes
        .iter()
        .filter(|f| match f.kind {
            Kind::App => core_selected,
            Kind::Resource => core_selected || ids.contains(&f.name),
            Kind::Cuda | Kind::Model => ids.contains(&f.name),
        })
        .cloned()
        .collect();
    if !core_selected
        && files.iter().any(|f| {
            f.kind == Kind::Cuda && f.version != include_str!("../../cuda-version.txt").trim()
        })
    {
        return Err(error("此 CUDA 组件需要同时更新主程序"));
    }
    if files.is_empty() {
        return Err(error("没有选中的更新"));
    }
    if downgrade && !allow_downgrade {
        return Err(error("需要显式确认回退正式版"));
    }
    let base = root()?;
    let data = app.state::<AppState>().paths.data_dir.clone();
    fs::create_dir_all(cache(&base))?;
    change(app, |s| {
        s.phase = Phase::Downloading;
        s.fallback = false;
        s.message.clear()
    });
    let core: Vec<_> = files
        .iter()
        .filter(|f| matches!(f.kind, Kind::App | Kind::Resource))
        .cloned()
        .collect();
    for f in &core {
        if fetch(app, network, &feed, f).await.is_err() {
            change(app, |s| s.fallback = true);
            fetch(app, network, &feed, &feed.full).await?;
            let copy = feed.clone();
            let dir = base.clone();
            tokio::task::spawn_blocking(move || unpack(&dir, &copy, &core))
                .await
                .map_err(error)??;
            fs::remove_file(feed.full.blob(&base))?;
            break;
        }
    }
    for f in files
        .iter()
        .filter(|f| matches!(f.kind, Kind::Model | Kind::Cuda))
    {
        fetch(app, network, &feed, f).await?;
    }
    let plan = Plan {
        envelope,
        channel,
        names: files.iter().map(|f| f.name.clone()).collect(),
        data,
        from: CURRENT.into(),
    };
    change(app, |s| s.changes = files.clone());
    if files.iter().all(|f| f.kind == Kind::Resource) {
        apply::hot(&base, &plan, &files)?;
        change(app, |s| s.phase = Phase::Applied);
    } else {
        save(&cache(&base).join("pending.json"), &plan)?;
        change(app, |s| s.phase = Phase::Ready);
    }
    Ok(())
}
fn report(app: &AppHandle, result: AppResult<()>) -> AppResult<()> {
    if let Err(e) = &result {
        change(app, |s| {
            s.phase = Phase::Failed;
            s.message = e.to_string()
        })
    }
    result
}
#[tauri::command]
pub async fn update_check(app: AppHandle) -> AppResult<()> {
    let _op = operation()?;
    if cache(&root()?).join("pending.json").exists() {
        return Err(error("请先应用或取消待处理更新"));
    }
    let network = app.state::<AppState>().config.get()?.github;
    report(&app, check(&app, &network).await)
}
#[tauri::command]
pub async fn update_download(
    app: AppHandle,
    components: Option<Vec<String>>,
    allow_downgrade: Option<bool>,
) -> AppResult<()> {
    let _op = operation()?;
    if cache(&root()?).join("pending.json").exists() {
        return Err(error("已有待处理更新"));
    }
    let network = app.state::<AppState>().config.get()?.github;
    report(
        &app,
        stage(&app, &network, components, allow_downgrade.unwrap_or(false)).await,
    )
}
#[tauri::command]
pub async fn update_defer(app: AppHandle) -> AppResult<()> {
    let _op = operation()?;
    if !cache(&root()?).join("pending.json").exists() {
        return Err(error("没有待处理更新"));
    }
    change(&app, |s| s.phase = Phase::Deferred);
    Ok(())
}
#[tauri::command]
pub async fn update_discard(app: AppHandle) -> AppResult<()> {
    let _op = operation()?;
    apply::discard(&root()?)?;
    change(&app, reset);
    Ok(())
}
#[tauri::command]
pub async fn update_restart(app: AppHandle, state: State<'_, AppState>) -> AppResult<()> {
    let _op = operation()?;
    let mut gate = START.try_write().map_err(|_| error("字幕正在启动"))?;
    if *gate || state.audio.status().running || state.asr.active_provider().await.is_some() {
        return Err(error("请先停止实时字幕"));
    }
    let base = root()?;
    let settings = update_status(app.clone()).settings;
    apply::launch(&base, &state.paths.data_dir, &settings)?;
    *gate = true;
    change(&app, |s| s.phase = Phase::Restarting);
    crate::tray::graceful_shutdown_and_exit(app);
    Ok(())
}
pub fn init(app: &AppHandle) -> AppResult<()> {
    let base = root()?;
    let dir = cache(&base);
    let paths = app.state::<AppState>().paths.clone();
    let mut status = Status {
        portable: paths.is_portable,
        ..Default::default()
    };
    reset(&mut status);
    let path = settings_path(app);
    if path.exists() {
        match read(&path) {
            Ok(settings) => status.settings = settings,
            Err(e) => {
                status.settings.automatic = false;
                status.phase = Phase::Failed;
                status.message = e.to_string()
            }
        }
    }
    let pending = dir.join("pending.json");
    if pending.exists() {
        match apply::pending(&base, &paths.data_dir, &status.settings) {
            Ok((plan, feed)) => {
                status.phase = Phase::Deferred;
                status.target = Some(feed.version);
                status.notes = feed.notes;
                status.changes = feed
                    .files
                    .into_iter()
                    .filter(|f| plan.names.contains(&f.name))
                    .collect()
            }
            Err(e) => {
                status.phase = Phase::Failed;
                status.message = e.to_string()
            }
        }
    }
    let result = dir.join("result");
    if let Ok(msg) = fs::read_to_string(&result) {
        status.phase = if msg == "applied" {
            Phase::Applied
        } else {
            Phase::RolledBack
        };
        status.message = msg;
        let _ = fs::remove_file(result);
    }
    app.manage(Updates(Mutex::new(status)));
    let handle = app.clone();
    if key().is_some() {
        tauri::async_runtime::spawn(async move {
            tokio::time::sleep(Duration::from_secs(20)).await;
            loop {
                let s = update_status(handle.clone());
                if s.settings.automatic
                    && !matches!(
                        s.phase,
                        Phase::RolledBack | Phase::Restarting | Phase::Deferred | Phase::Ready
                    )
                    && update_check(handle.clone()).await.is_ok()
                {
                    let s = update_status(handle.clone());
                    if matches!(s.phase, Phase::Available)
                        && s.changes
                            .iter()
                            .any(|f| matches!(f.kind, Kind::App | Kind::Resource))
                        && s.target
                            .as_ref()
                            .is_some_and(|t| version(t).unwrap() >= version(CURRENT).unwrap())
                    {
                        let _ = update_download(handle.clone(), None, None).await;
                    }
                }
                tokio::time::sleep(Duration::from_secs(86400)).await;
            }
        });
    }
    Ok(())
}
pub use apply::{bootstrap, healthy};

pub async fn manual(app: AppHandle) -> AppResult<String> {
    if matches!(
        update_status(app.clone()).phase,
        Phase::Ready | Phase::Deferred
    ) {
        return Ok("已暂存更新，等待重启确认".into());
    }
    update_check(app.clone()).await?;
    let status = update_status(app.clone());
    if matches!(status.phase, Phase::FeedUnavailable) {
        return Ok(status.message);
    }
    if !status
        .changes
        .iter()
        .any(|f| matches!(f.kind, Kind::App | Kind::Resource))
    {
        return Ok("主程序已是最新版本".into());
    }
    update_download(app.clone(), None, None).await?;
    Ok(if matches!(update_status(app).phase, Phase::Applied) {
        "资源已更新"
    } else {
        "已暂存更新，等待重启确认"
    }
    .into())
}

fn app_file(name: &str) -> bool {
    matches!(
        name,
        "kotobalive.exe"
            | "msvcp140.dll"
            | "msvcp140_1.dll"
            | "msvcp140_2.dll"
            | "msvcp140_atomic_wait.dll"
            | "msvcp140_codecvt_ids.dll"
            | "vcruntime140.dll"
            | "vcruntime140_1.dll"
            | "vcruntime140_threads.dll"
            | "concrt140.dll"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use sha2::{Digest, Sha256};

    #[tokio::test]
    async fn only_missing_feed_is_unavailable() {
        let response = |status: u16| {
            tauri::http::Response::builder()
                .status(status)
                .body("invalid")
                .unwrap()
                .into()
        };
        assert!(matches!(read_feed(response(404)).await, Ok(None)));
        assert!(read_feed(response(503)).await.is_err());
        assert!(read_feed(response(200)).await.is_err());
    }

    #[test]
    fn full_fallback_only_stages_selected_files() -> AppResult<()> {
        let tmp = tempfile::tempdir()?;
        let base = tmp.path();
        fs::create_dir(cache(base))?;
        let content = b"replacement";
        let app = Asset {
            kind: Kind::App,
            name: "kotobalive.exe".into(),
            asset: "delta-kotobalive.exe".into(),
            tag: None,
            size: content.len() as u64,
            version: "2.0.0".into(),
            sha256: format!("{:x}", Sha256::digest(content)),
        };
        let mut feed = Feed {
            channel: Channel::Stable,
            sequence: 1,
            version: "2.0.0".into(),
            delta_tag: None,
            notes: String::new(),
            files: vec![app.clone()],
            full: Asset {
                name: "full".into(),
                asset: "KotobaLive_2.0.0_x64-portable.zip".into(),
                sha256: "1".repeat(64),
                ..app.clone()
            },
        };
        assert_eq!(
            feed.download_path(&app),
            "releases/download/v2.0.0/delta-kotobalive.exe"
        );
        feed.delta_tag = Some("delta-v2.0.0".into());
        assert_eq!(
            feed.download_path(&app),
            "releases/download/delta-v2.0.0/delta-kotobalive.exe"
        );
        assert_eq!(
            feed.download_path(&feed.full),
            "releases/download/v2.0.0/KotobaLive_2.0.0_x64-portable.zip"
        );
        assert_eq!(feed.repository(&app), releases::RESOURCES);
        assert_eq!(feed.repository(&feed.full), releases::REPO);
        feed.channel = Channel::Beta;
        assert_eq!(feed.repository(&feed.full), releases::RESOURCES);
        feed.channel = Channel::Stable;
        let cuda = Asset {
            kind: Kind::Cuda,
            version: "1.0.0".into(),
            asset: "component".into(),
            ..app.clone()
        };
        assert_eq!(
            feed.download_path(&cuda),
            "releases/download/cuda-v1.0.0/component"
        );
        let mut zip = zip::ZipWriter::new(fs::File::create(feed.full.blob(base))?);
        let options = zip::write::SimpleFileOptions::default();
        zip.start_file("KotobaLive_2.0.0_x64-portable/KotobaLive.exe", options)
            .unwrap();
        zip.write_all(content)?;
        zip.start_file("KotobaLive_2.0.0_x64-portable/portable", options)
            .unwrap();
        zip.start_file("../config.json", options).unwrap();
        zip.finish().unwrap();
        unpack(base, &feed, &feed.files)?;
        assert_eq!(fs::read(app.blob(base))?, content);
        assert!(!base.join("portable").exists() && !base.join("config.json").exists());
        assert!(!eligible("2.1.0", &feed)?);
        assert!(eligible("2.1.0-beta.1", &feed)?);
        Ok(())
    }

    #[tokio::test]
    async fn starting_session_excludes_restart() {
        let session = session_guard().await.unwrap();
        assert!(START.try_write().is_err());
        drop(session);
        assert!(START.try_write().is_ok());
    }
}
