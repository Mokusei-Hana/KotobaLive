use crate::{
    asr::{
        models::{
            build_download_client, remove_part_and_meta_async, ModelDownloadProgressEvent,
            ModelDownloadStatus, ModelManager,
        },
        worker::Worker,
        BackendProbe,
    },
    config::{ModelDownloadNetworkConfig, ProxyMode},
    error::{AppError, AppResult},
    AppState,
};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{self, BufReader},
    path::{Path, PathBuf},
    sync::{Mutex, OnceLock},
};
use tauri::{AppHandle, Emitter, State};
use tokio::sync::watch;

pub(crate) const RESOURCES: &str = "https://github.com/Mokusei-Hana/KotobaLive-Resources";
pub(crate) const REPO: &str = "https://github.com/Mokusei-Hana/KotobaLive";
const VERSION: &str = include_str!("../cuda-version.txt");
const FILES: &[&str] = &[
    "cuda_worker.exe",
    "cudart64_12.dll",
    "cublas64_12.dll",
    "cublasLt64_12.dll",
];
static ROOT: OnceLock<PathBuf> = OnceLock::new();

pub fn init(data: &Path) {
    ROOT.get_or_init(|| data.join("components"));
}

pub(crate) fn components() -> &'static Path {
    ROOT.get().expect("component directory initialized")
}

fn version() -> &'static str {
    VERSION.trim()
}

fn pin() -> AppResult<(&'static str, u64)> {
    let mut fields = option_env!("CUDA_PIN")
        .unwrap_or_default()
        .split_whitespace();
    match (fields.next(), fields.next(), fields.next()) {
        (Some(v), Some(hash), Some(size)) if v == version() => {
            Ok((hash, size.parse().unwrap_or_default()))
        }
        _ => Err(AppError::Asr(
            "开发构建尚未绑定 CUDA 组件，请先运行 package.py pin".into(),
        )),
    }
}

pub fn installed() -> Option<PathBuf> {
    let dir = ROOT.get()?.join(version());
    let (hash, _) = pin().ok()?;
    cuda_complete(&dir, hash).then_some(dir)
}

pub(crate) fn cuda_complete(dir: &Path, hash: &str) -> bool {
    fs::read_to_string(dir.join("installed")).ok().as_deref() == Some(hash)
        && FILES.iter().all(|file| dir.join(file).is_file())
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case", tag = "mode", content = "url")]
pub enum Network {
    #[default]
    Direct,
    Mirror(String),
    System,
    Proxy(String),
}

impl Network {
    pub(crate) fn resolve(&self, resource: &str) -> AppResult<(reqwest::Client, String)> {
        self.resolve_from(REPO, resource)
    }

    pub(crate) fn resolve_from(
        &self,
        repo: &str,
        resource: &str,
    ) -> AppResult<(reqwest::Client, String)> {
        let mut config = ModelDownloadNetworkConfig {
            proxy_mode: ProxyMode::None,
            ..Default::default()
        };
        let mut address = format!("{repo}/{resource}");
        match self {
            Self::Direct => (),
            Self::System => config.proxy_mode = ProxyMode::System,
            Self::Proxy(url) => {
                config.proxy_mode = ProxyMode::Custom;
                config.custom_proxy_url = Some(url.clone());
            }
            Self::Mirror(prefix) => {
                let prefix = prefix.trim().trim_end_matches('/');
                let url = url::Url::parse(prefix)
                    .map_err(|_| AppError::InvalidInput("镜像地址无效".into()))?;
                if !matches!(url.scheme(), "http" | "https")
                    || !url.has_host()
                    || url.query().is_some()
                    || url.fragment().is_some()
                {
                    return Err(AppError::InvalidInput("请填写 HTTP(S) 镜像前缀".into()));
                }
                address = format!("{prefix}/{address}");
            }
        }
        Ok((build_download_client(&config)?, address))
    }

    async fn checksums(&self) -> AppResult<String> {
        let (client, url) = self.resolve("releases/latest/download/SHA256SUMS.txt")?;
        let response = client
            .get(url)
            .timeout(std::time::Duration::from_secs(15))
            .send()
            .await
            .and_then(|r| r.error_for_status())
            .map_err(http_error)?;
        let text = response.text().await.map_err(http_error)?;
        if !text.lines().any(|line| {
            line.contains("KotobaLive_")
                && line
                    .split_whitespace()
                    .next()
                    .is_some_and(|h| h.len() == 64)
        }) {
            return Err(AppError::Asr(
                "未收到有效的 GitHub 发布清单，请切换下载方式".into(),
            ));
        }
        Ok(text)
    }
}

fn http_error(err: reqwest::Error) -> AppError {
    AppError::Asr(err.without_url().to_string())
}

#[tauri::command]
pub async fn github_test(network: Network) -> AppResult<()> {
    network.checksums().await.map(|_| ())
}

#[derive(Serialize)]
pub struct Status {
    version: &'static str,
    installed: bool,
    device: Option<String>,
    supported: bool,
    bytes: u64,
}

#[tauri::command]
pub async fn component_status() -> AppResult<Status> {
    blocking(|| {
        let probe = BackendProbe::detect();
        Ok(Status {
            version: version(),
            installed: installed().is_some(),
            device: probe.cuda_device_name,
            supported: probe.cuda_runtime_available,
            bytes: pin().map_or(0, |p| p.1),
        })
    })
    .await
}

async fn blocking<T: Send + 'static>(
    task: impl FnOnce() -> AppResult<T> + Send + 'static,
) -> AppResult<T> {
    tokio::task::spawn_blocking(task)
        .await
        .map_err(|e| AppError::Internal(e.to_string()))?
}

pub(crate) fn verified(path: &Path, hash: &str) -> AppResult<fs::File> {
    use std::io::Seek;
    let mut file = fs::File::open(path)?;
    let mut digest = Sha256::new();
    io::copy(&mut file, &mut digest)?;
    if format!("{:x}", digest.finalize()) != hash {
        return Err(AppError::Asr(
            "SHA-256 校验失败，请检查版本或切换下载方式重试".into(),
        ));
    }
    file.rewind()?;
    Ok(file)
}

fn step<T>(name: &str, path: &Path, job: impl FnOnce() -> AppResult<T>) -> AppResult<T> {
    let start = std::time::Instant::now();
    tracing::info!(stage=name, path=%path.display(), "CUDA 开始");
    match job() {
        Ok(value) => {
            tracing::info!(
                stage = name,
                elapsed_ms = start.elapsed().as_millis() as u64,
                "CUDA 完成"
            );
            Ok(value)
        }
        Err(err) => {
            tracing::error!(stage=name, path=%path.display(), error=?err, "CUDA 失败");
            let hint = match &err {
                AppError::Io(e) if e.kind() == io::ErrorKind::PermissionDenied => {
                    "。请检查目录写入权限和安全软件拦截记录"
                }
                _ => "",
            };
            Err(AppError::Asr(format!(
                "CUDA {name}失败（{}）：{err}{hint}",
                path.display()
            )))
        }
    }
}

pub(crate) fn install_version(
    root: &Path,
    file: fs::File,
    hash: &str,
    target: &str,
    report: impl Fn(&str),
) -> AppResult<()> {
    report("正在解压 CUDA 组件…");
    let stage = step("解压组件", root, || unpack(root, file))?;
    let dir = stage.path();
    step("检查组件文件", dir, || {
        for name in FILES {
            if !dir.join(name).is_file() {
                return Err(AppError::Asr(format!(
                    "缺少 {name}，请检查安全软件拦截记录"
                )));
            }
        }
        Ok(())
    })?;
    report("正在测试 CUDA 设备…");
    step("设备自检", &dir.join("cuda_worker.exe"), || {
        Worker::start(dir, Path::new("--probe"))?;
        Ok(())
    })?;
    step("写入安装标记", &dir.join("installed"), || {
        Ok(fs::write(dir.join("installed"), hash)?)
    })?;
    report("正在替换 CUDA 组件…");
    let dest = root.join(target);
    step("替换组件", &dest, || replace_dir(root, dir, &dest))
}

pub(crate) fn unpack(root: &Path, file: fs::File) -> AppResult<tempfile::TempDir> {
    let stage = tempfile::tempdir_in(root)?;
    let reader = lzma_rust2::XzReader::new(BufReader::new(file), false);
    let mut archive = tar::Archive::new(reader);
    archive.unpack(stage.path())?;
    Ok(stage)
}

fn move_component(from: &Path, to: &Path) -> io::Result<()> {
    for delay in [80, 200, 500, 1000] {
        match fs::rename(from, to) {
            #[cfg(windows)]
            Err(e) if matches!(e.raw_os_error(), Some(5 | 32 | 33)) => {
                tracing::warn!(from=%from.display(), to=%to.display(), error=%e, delay, "组件移动受阻，稍后重试");
                std::thread::sleep(std::time::Duration::from_millis(delay));
            }
            result => return result,
        }
    }
    fs::rename(from, to)
}

pub(crate) fn replace_dir(root: &Path, stage: &Path, dest: &Path) -> AppResult<()> {
    let backup = tempfile::tempdir_in(root)?;
    let old = backup.path().join("previous");
    if dest.exists() {
        move_component(dest, &old)?;
    }
    if let Err(err) = move_component(stage, dest) {
        if old.exists() {
            if let Err(restore) = move_component(&old, dest) {
                let saved = backup.keep();
                return Err(AppError::Asr(format!(
                    "替换失败：{err}，回滚失败：{restore}，原组件保存在 {}",
                    saved.display()
                )));
            }
        }
        return Err(err.into());
    }
    Ok(())
}

#[derive(Clone, Copy, PartialEq)]
enum Transfer {
    Running,
    Paused,
    Resume,
    Cancelled,
}

#[derive(Default)]
pub struct ComponentDownload(Mutex<Option<(ModelManager, watch::Sender<Transfer>)>>);

impl ComponentDownload {
    pub(crate) fn control(&self, action: &str) -> AppResult<String> {
        let active = self.0.lock().unwrap();
        let (manager, tx) = active
            .as_ref()
            .ok_or_else(|| AppError::Asr("当前没有组件下载任务".into()))?;
        let current = *tx.borrow();
        let (next, message) = match (current, action) {
            (Transfer::Running, "pause" | "cancel")
                if manager.cancel_download_with_options("github", true)? =>
            {
                if action == "pause" {
                    (Transfer::Paused, "正在暂停组件下载")
                } else {
                    (Transfer::Cancelled, "正在中断组件下载")
                }
            }
            (Transfer::Paused, "resume") => (Transfer::Resume, "正在继续组件下载"),
            (Transfer::Paused | Transfer::Resume, "cancel") => {
                (Transfer::Cancelled, "正在中断组件下载")
            }
            _ => return Err(AppError::Asr("当前组件下载状态不支持该操作".into())),
        };
        tx.send_replace(next);
        Ok(message.into())
    }

    pub(crate) async fn run(
        &self,
        manager: ModelManager,
        address: &str,
        name: &str,
        bytes: u64,
        emit: impl Fn(ModelDownloadProgressEvent) + Clone + Send + Sync + 'static,
    ) -> AppResult<Option<PathBuf>> {
        // The component directory lock serializes installs, including while paused.
        let (tx, mut rx) = watch::channel(Transfer::Running);
        *self.0.lock().unwrap() = Some((manager.clone(), tx.clone()));
        let part = manager.models_dir().join(format!("{name}.part"));
        let result = loop {
            let progress = emit.clone();
            let result = manager
                .download_from_urls("github", name, bytes, &[address, address], move |event| {
                    if event.status != ModelDownloadStatus::Cancelled {
                        progress(event);
                    }
                })
                .await;
            // Synchronize with control() before interpreting the downloader's cancellation.
            let current = {
                let _guard = self.0.lock().unwrap();
                *rx.borrow()
            };
            if current == Transfer::Running {
                break result.map(Some);
            }
            let mut event = ModelDownloadProgressEvent {
                model_id: "github".into(),
                downloaded_bytes: tokio::fs::metadata(&part).await.map_or(0, |m| m.len()),
                total_bytes: bytes,
                status: ModelDownloadStatus::Paused,
                active_source: None,
                error: None,
            };
            if current == Transfer::Paused {
                emit(event.clone());
                let _ = rx.wait_for(|state| *state != Transfer::Paused).await;
            }
            {
                let _guard = self.0.lock().unwrap();
                if *rx.borrow() == Transfer::Resume {
                    tx.send_replace(Transfer::Running);
                    continue;
                }
            }
            remove_part_and_meta_async(&part).await;
            event.status = ModelDownloadStatus::Cancelled;
            event.downloaded_bytes = 0;
            emit(event);
            break Ok(None);
        };
        *self.0.lock().unwrap() = None;
        result
    }
}

#[tauri::command]
pub async fn component_action(
    app: AppHandle,
    state: State<'_, AppState>,
    cuda: State<'_, ComponentDownload>,
    action: String,
    path: Option<PathBuf>,
) -> AppResult<String> {
    if matches!(action.as_str(), "pause" | "resume" | "cancel") {
        return cuda.control(&action);
    }
    if action == "update" {
        return crate::update::manual(app).await;
    }
    let root = state.paths.data_dir.join("components");
    step("准备组件目录", &root, || {
        Ok(fs::create_dir_all(&root)?)
    })?;
    let _file_lock = crate::asr::models::ModelFileLock::try_acquire(&root, "release", "GitHub")
        .map_err(|_| AppError::Asr("组件目录已被占用，请等待其他下载或安装完成".into()))?;
    let network = state.config.get()?.github;
    if !matches!(action.as_str(), "remove" | "install" | "import" | "repair") {
        return Err(AppError::InvalidInput("未知组件操作".into()));
    }
    let _session = crate::update::session_guard().await?;
    if (state.audio.status().running || state.asr.active_provider().await.is_some())
        && (action != "install" || installed().is_none())
    {
        return Err(AppError::InvalidInput("请先停止实时字幕".into()));
    }
    if action == "remove" {
        let dest = root.join(version());
        if dest.exists() {
            let trash = tempfile::tempdir_in(&root)?;
            fs::rename(dest, trash.path().join("removed"))?;
            trash.close()?;
        }
        return Ok("CUDA 组件已卸载".into());
    }
    if action == "install" && installed().is_some() {
        return Ok("已复用 CUDA 组件".into());
    }
    let (hash, bytes) = pin()?;
    let online = path.is_none();
    let cache = root.join(format!("{hash}.bin"));
    let file = match path {
        None if cache.is_file() => {
            tracing::info!("复用 CUDA 下载包，重新校验");
            cache
        }
        Some(path) => path,
        None => {
            let resource = format!(
                "releases/download/cuda-v{0}/KotobaLive_CUDA_{0}_x64.tar.xz",
                version()
            );
            let (client, address) = network.resolve_from(RESOURCES, &resource)?;
            let manager = ModelManager::with_client(root.clone(), client)?;
            let progress_app = app.clone();
            tracing::info!(bytes, "开始下载 CUDA 组件");
            let downloaded = cuda
                .run(
                    manager,
                    &address,
                    &format!("{hash}.bin"),
                    bytes,
                    move |event| {
                        let _ = progress_app.emit("github:progress", event);
                    },
                )
                .await
                .inspect_err(|err| tracing::error!(error=%err, "CUDA 下载失败"))?
                .ok_or_else(|| AppError::Asr("CUDA 下载已中断".into()))?;
            tracing::info!(bytes, "CUDA 组件下载完成");
            downloaded
        }
    };
    blocking(move || {
        let report = |message: &str| {
            let _ = app.emit("cuda:stage", message);
        };
        report("正在校验 CUDA 组件包…");
        let archive = step("校验组件包", &file, || {
            verified(&file, hash).inspect_err(|e| {
                if online && matches!(e, AppError::Asr(_)) {
                    let _ = fs::remove_file(&file);
                }
            })
        })?;
        install_version(&root, archive, hash, version(), report)?;
        if online {
            if let Err(error) = fs::remove_file(&file) {
                tracing::warn!(%error, path=%file.display(), "清理 CUDA 下载包失败");
            }
        }
        Ok("CUDA 组件已安装并通过设备测试".into())
    })
    .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(windows)]
    #[test]
    fn replace_after_temporary_lock() -> AppResult<()> {
        use std::os::windows::fs::OpenOptionsExt;
        let tmp = tempfile::tempdir()?;
        let root = tmp.path();
        let dest = root.join("current");
        let stage = root.join("stage");
        fs::create_dir(&dest)?;
        fs::create_dir(&stage)?;
        fs::write(stage.join("installed"), "new")?;
        // FILE_FLAG_BACKUP_SEMANTICS opens a directory without sharing delete access.
        let lock = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .custom_flags(0x02000000)
            .open(&dest)?;
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(120));
            drop(lock);
        });
        replace_dir(root, &stage, &dest)?;
        release.join().unwrap();
        assert_eq!(fs::read_to_string(dest.join("installed"))?, "new");
        assert!(replace_dir(root, &stage, &dest).is_err());
        assert!(dest.join("installed").is_file());
        Ok(())
    }

    #[tokio::test]
    async fn cuda_download_controls() -> AppResult<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        use tokio::time::{timeout, Duration};

        const PREFIX: usize = 256 * 1024;
        for action in ["resume", "cancel", "pause_then_cancel"] {
            let dir = tempfile::tempdir()?;
            let manager = ModelManager::new(dir.path().into())?;
            let server = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let url = format!("http://{}/cuda", server.local_addr()?);
            let serve = async {
                let (mut socket, _) = server.accept().await.unwrap();
                let mut req = [0; 2048];
                assert!(socket.read(&mut req).await.unwrap() > 0);
                socket
                    .write_all(b"HTTP/1.1 200 OK\r\nETag: \"v1\"\r\nContent-Length: 262147\r\n\r\n")
                    .await
                    .unwrap();
                socket.write_all(&vec![1; PREFIX]).await.unwrap();
                // Leave the body incomplete until the client stops the transfer.
                assert_eq!(socket.read(&mut req).await.unwrap(), 0);
                if action == "resume" {
                    let (mut socket, _) = server.accept().await.unwrap();
                    let n = socket.read(&mut req).await.unwrap();
                    let request = String::from_utf8_lossy(&req[..n]).to_lowercase();
                    assert!(request.contains("range: bytes=262144-"));
                    assert!(request.contains("if-range: \"v1\""));
                    socket.write_all(b"HTTP/1.1 206 Partial Content\r\nETag: \"v1\"\r\nContent-Range: bytes 262144-262146/262147\r\nContent-Length: 3\r\n\r\nend").await.unwrap();
                }
            };
            let cuda = ComponentDownload::default();
            let (tx, mut events) = tokio::sync::mpsc::unbounded_channel();
            let download = cuda.run(manager, &url, "cuda.bin", 262147, move |event| {
                tx.send(event).unwrap();
            });
            let controls = async {
                while events.recv().await.unwrap().downloaded_bytes < PREFIX as u64 {}
                if action != "cancel" {
                    cuda.control("pause").unwrap();
                    let paused = events.recv().await.unwrap();
                    assert_eq!(paused.status, ModelDownloadStatus::Paused);
                    assert_eq!(paused.downloaded_bytes, PREFIX as u64);
                }
                cuda.control(if action == "resume" {
                    "resume"
                } else {
                    "cancel"
                })
                .unwrap();
                loop {
                    let status = events.recv().await.unwrap().status;
                    if matches!(
                        status,
                        ModelDownloadStatus::Completed | ModelDownloadStatus::Cancelled
                    ) {
                        break status;
                    }
                }
            };
            let (_, result, status) = timeout(Duration::from_secs(5), async {
                tokio::join!(serve, download, controls)
            })
            .await
            .unwrap();
            assert!(!dir.path().join("cuda.bin.part").exists());
            assert!(!dir.path().join("cuda.bin.part.meta").exists());
            assert!(cuda.control("cancel").is_err());
            if action == "resume" {
                assert_eq!(status, ModelDownloadStatus::Completed);
                assert_eq!(&fs::read(result?.unwrap())?[PREFIX..], b"end");
            } else {
                assert_eq!(status, ModelDownloadStatus::Cancelled);
                assert!(result?.is_none());
                assert!(!dir.path().join("cuda.bin").exists());
            }
        }
        Ok(())
    }

    #[tokio::test]
    async fn github_routes_and_mirror_connection() -> AppResult<()> {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let server = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = server.local_addr()?;
        let task = tokio::spawn(async move {
            let (mut socket, _) = server.accept().await.unwrap();
            let mut req = [0; 2048];
            let n = socket.read(&mut req).await.unwrap();
            let request = String::from_utf8_lossy(&req[..n]);
            assert!(request.starts_with(&format!(
                "GET /mirror/{REPO}/releases/latest/download/SHA256SUMS.txt "
            )));
            let body = format!("{}  KotobaLive_1.0.0_x64-setup.exe", "a".repeat(64));
            socket
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        });
        github_test(Network::Mirror(format!("http://{address}/mirror/"))).await?;
        task.await.unwrap();
        for route in [
            Network::Direct,
            Network::System,
            Network::Proxy("socks5://127.0.0.1:1080".into()),
            Network::Proxy("http://127.0.0.1:7890".into()),
        ] {
            assert_eq!(route.resolve("asset")?.1, format!("{REPO}/asset"));
        }
        Ok(())
    }

    #[test]
    #[ignore = "requires packaged CUDA component and compatible NVIDIA device"]
    fn install_packaged_cuda() -> AppResult<()> {
        let dir = tempfile::tempdir()?;
        let file = PathBuf::from(format!(
            "target/packages/KotobaLive_CUDA_{}_x64.tar.xz",
            version()
        ));
        let (hash, _) = pin()?;
        install_version(
            dir.path(),
            verified(&file, hash)?,
            hash,
            version(),
            |stage| println!("{stage}"),
        )?;
        assert!(dir.path().join(version()).join("installed").is_file());
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires packaged CUDA component, compatible NVIDIA device, KOTO_MODEL and 16kHz mono KOTO_WAV"]
    async fn component_inference() -> AppResult<()> {
        use crate::asr::{
            load_whisper_context_with_fallback,
            local_whisper::{optimal_whisper_threads, Decoder},
        };
        use crate::config::LocalComputeBackend;
        use std::sync::{atomic::AtomicBool, Arc};
        let data = tempfile::tempdir()?;
        init(data.path());
        let root = ROOT.get().unwrap();
        fs::create_dir_all(root)?;
        let model = PathBuf::from(std::env::var_os("KOTO_MODEL").unwrap());
        let mut wav = hound::WavReader::open(std::env::var_os("KOTO_WAV").unwrap()).unwrap();
        assert_eq!((wav.spec().sample_rate, wav.spec().channels), (16000, 1));
        let samples: Vec<_> = wav
            .samples::<i16>()
            .map(|s| s.unwrap() as f32 / 32768.)
            .collect();
        let stop = Arc::new(AtomicBool::new(false));
        let (ctx, state, backend) = load_whisper_context_with_fallback(
            &model,
            LocalComputeBackend::Cuda,
            &BackendProbe::detect(),
        )?;
        assert_eq!(backend.active, "cpu");
        let mut cpu = Decoder::new(ctx, state);
        let now = std::time::Instant::now();
        let baseline = cpu.decode(
            &samples,
            "ja",
            optimal_whisper_threads(false),
            String::new(),
            &stop,
        )?;
        println!("CPU {:?}, speech: {}", now.elapsed(), baseline.is_some());
        drop(cpu);
        let file = PathBuf::from(format!(
            "target/packages/KotobaLive_CUDA_{}_x64.tar.xz",
            version()
        ));
        let (hash, _) = pin()?;
        install_version(root, verified(&file, hash)?, hash, version(), |_| {})?;
        let dir = installed().unwrap();
        use crate::asr::local_whisper::Engine;
        let (engine, active) =
            Engine::load(&model, LocalComputeBackend::Auto, &BackendProbe::detect())?;
        assert_eq!(active.active, "cuda");
        let Engine::Cuda(mut worker) = engine else {
            panic!("expected external CUDA worker")
        };
        for _ in 0..2 {
            let now = std::time::Instant::now();
            let result = worker.decode(&samples, "ja", "", &stop)?;
            println!(
                "GPU {:?}, speech: {}, identical: {}",
                now.elapsed(),
                result.is_some(),
                result == baseline
            );
            assert_eq!(result.is_some(), baseline.is_some());
        }
        drop(worker);

        use crate::{
            asr::{AsrManager, NoopAsrEventSink},
            audio::{create_audio_capture, NoopEventSink},
            config::ConfigStore,
            db::Database,
            glossary::GlossaryStore,
        };
        let config = Arc::new(ConfigStore::load_or_init(data.path().join("config.json"))?);
        let glossary = GlossaryStore::new(Database::open(&data.path().join("test.db"))?);
        let audio = create_audio_capture(Arc::new(NoopEventSink));
        let manager = Arc::new(AsrManager::new(
            data.path().join("models"),
            config,
            Arc::new(NoopAsrEventSink),
        )?);
        let imported = manager.import_local_model(model.to_str().unwrap(), "test")?;
        let started = manager
            .start_local(audio.subscribe_pcm(), &glossary, Some(imported.id), None)
            .await?;
        assert_eq!(started.active, "cuda");
        for target in ["cpu", "cuda"] {
            let info = manager
                .apply_backend(target.into(), audio.as_ref(), &glossary)
                .await?;
            assert_eq!(info.active, target);
        }
        manager.stop().await?;
        let probe = BackendProbe::detect();
        fs::rename(dir.join("cuda_worker.exe"), dir.join("worker.bak"))?;
        let (_, fallback) = Engine::load(&model, LocalComputeBackend::Cuda, &probe)?;
        assert_eq!(fallback.active, "cpu");
        assert!(fallback.fallback_reason.is_some());
        fs::remove_dir_all(dir)?;
        assert!(installed().is_none());
        Ok(())
    }
}
