use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use std::path::{Component, Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use reqwest::header::{CONTENT_RANGE, CONTENT_TYPE, ETAG, IF_RANGE, RANGE};
use serde::{Deserialize, Serialize};
use tokio::io::AsyncWriteExt;
use tokio::sync::watch;
use tracing::{info, warn};

use crate::config::{ModelDownloadNetworkConfig, ModelMirrorMode, ProxyMode};
use crate::error::{AppError, AppResult};

const PROGRESS_THROTTLE_MS: u64 = 150;
const PROGRESS_THROTTLE_BYTES: u64 = 256 * 1024;
const CUSTOM_MODELS_MANIFEST: &str = "custom_models.json";
const HF_OFFICIAL_ORIGIN: &str = "https://huggingface.co";
const HF_MIRROR_ORIGIN: &str = "https://hf-mirror.com";
const MAX_RANGE_SEGMENTS: usize = 1024;
const PRESET_MIN_SIZE_PERCENT: u64 = 80;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct LocalModelInfo {
    pub id: String,
    pub name: String,
    pub file_name: String,
    pub description: String,
    pub tier: String,         // "recommended" | "balanced" | "high_accuracy" | "cpu_light" | "custom"
    pub quantization: String, // "Q5_0" | "Q8_0" | "Q5_1" | "custom"
    pub expected_size_bytes: u64,
    pub downloaded: bool,
    pub size_bytes: Option<u64>,
    pub path: Option<String>,
    pub download_url: Option<String>,
    pub mirror_url: Option<String>,
    pub is_custom: bool,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ModelDownloadStatus {
    Starting,
    Downloading,
    Paused,
    Verifying,
    Completed,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelDownloadProgressEvent {
    pub model_id: String,
    pub downloaded_bytes: u64,
    pub total_bytes: u64,
    pub status: ModelDownloadStatus,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active_source: Option<ModelMirrorMode>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone)]
pub struct PresetModelSpec {
    pub id: &'static str,
    pub name: &'static str,
    pub file_name: &'static str,
    pub description: &'static str,
    pub tier: &'static str,
    pub quantization: &'static str,
    pub expected_size_bytes: u64,
    pub download_url: &'static str,
    pub mirror_url: &'static str,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct CustomModelRecord {
    id: String,
    name: String,
    file_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct PartResumeMeta {
    url: String,
    #[serde(default)]
    etag: Option<String>,
    #[serde(default)]
    total_bytes: Option<u64>,
}

const GGML_MAGIC: [u8; 4] = *b"lmgg";

fn preset_min_valid_size_bytes(expected_size_bytes: u64) -> u64 {
    expected_size_bytes.saturating_mul(PRESET_MIN_SIZE_PERCENT) / 100
}

fn is_safe_model_file_name(name: &str) -> bool {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed != name || trimmed.contains(['/', '\\']) {
        return false;
    }
    let path = Path::new(trimmed);
    let mut comps = path.components();
    matches!(comps.next(), Some(Component::Normal(_)))
        && comps.next().is_none()
        && path
            .extension()
            .and_then(|s| s.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("bin"))
}

fn part_meta_path(part_path: &Path) -> PathBuf {
    PathBuf::from(format!("{}.meta", part_path.to_string_lossy()))
}

fn remove_part_meta(part_path: &Path) {
    let _ = fs::remove_file(part_meta_path(part_path));
}

async fn read_part_meta_async(part_path: &Path) -> Option<PartResumeMeta> {
    let content = tokio::fs::read_to_string(part_meta_path(part_path))
        .await
        .ok()?;
    serde_json::from_str(&content).ok()
}

async fn write_part_meta_async(part_path: &Path, meta: &PartResumeMeta) {
    if let Ok(bytes) = serde_json::to_vec(meta) {
        let _ = tokio::fs::write(part_meta_path(part_path), bytes).await;
    }
}

async fn remove_part_meta_async(part_path: &Path) {
    let _ = tokio::fs::remove_file(part_meta_path(part_path)).await;
}

pub(crate) async fn remove_part_and_meta_async(part_path: &Path) {
    let _ = tokio::fs::remove_file(part_path).await;
    remove_part_meta_async(part_path).await;
}

async fn async_file_len(path: &Path) -> u64 {
    tokio::fs::metadata(path)
        .await
        .ok()
        .filter(|m| m.is_file())
        .map(|m| m.len())
        .unwrap_or(0)
}

fn is_strong_etag(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty() && !trimmed.starts_with("W/") && !trimmed.starts_with("w/")
}

fn extract_strong_etag(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let raw = headers.get(ETAG)?.to_str().ok()?.trim();
    if !is_strong_etag(raw) {
        return None;
    }
    Some(raw.to_string())
}

fn sanitize_url_for_log(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(parsed) => match parsed.host_str() {
            Some(host) => match parsed.port() {
                Some(port) => format!("{}://{}:{}", parsed.scheme(), host, port),
                None => format!("{}://{}", parsed.scheme(), host),
            },
            None => format!("{}://<invalid-host>", parsed.scheme()),
        },
        Err(_) => "<invalid-url>".to_string(),
    }
}

fn canonical_source_key(raw: &str) -> String {
    match url::Url::parse(raw) {
        Ok(mut parsed) => {
            let _ = parsed.set_username("");
            let _ = parsed.set_password(None);
            parsed.set_query(None);
            parsed.set_fragment(None);
            parsed.to_string()
        }
        Err(_) => "<invalid-url>".to_string(),
    }
}

fn format_reqwest_error(err: reqwest::Error) -> String {
    err.without_url().to_string()
}

/// Cross-process exclusive lock on a model file's `.lock` sentinel so dual portable
/// instances sharing the same `models/` directory cannot truncate or delete each other's
/// `.part` / `.part.meta` / `.bin` files.
pub(crate) struct ModelFileLock {
    _file: fs::File,
}

impl ModelFileLock {
    pub(crate) fn try_acquire(models_dir: &Path, file_name: &str, model_id: &str) -> AppResult<Self> {
        fs::create_dir_all(models_dir)?;
        let lock_path = models_dir.join(format!("{file_name}.lock"));

        #[cfg(target_os = "windows")]
        {
            use std::os::windows::fs::OpenOptionsExt;
            match OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .share_mode(0)
                .open(&lock_path)
            {
                Ok(file) => Ok(Self { _file: file }),
                Err(err) if matches!(err.raw_os_error(), Some(32 | 33)) => {
                    Err(AppError::InvalidInput(format!(
                        "模型 '{model_id}' 正在被另一实例下载或删除，请稍后重试"
                    )))
                }
                Err(err) => Err(err.into()),
            }
        }

        #[cfg(unix)]
        {
            use std::os::unix::io::AsRawFd;
            extern "C" {
                fn flock(
                    fd: std::os::raw::c_int,
                    operation: std::os::raw::c_int,
                ) -> std::os::raw::c_int;
            }
            const LOCK_EX: std::os::raw::c_int = 2;
            const LOCK_NB: std::os::raw::c_int = 4;

            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock_path)?;
            let rc = unsafe { flock(file.as_raw_fd(), LOCK_EX | LOCK_NB) };
            if rc != 0 {
                let err = std::io::Error::last_os_error();
                if err.kind() == std::io::ErrorKind::WouldBlock {
                    return Err(AppError::InvalidInput(format!(
                        "模型 '{model_id}' 正在被另一实例下载或删除，请稍后重试"
                    )));
                }
                return Err(err.into());
            }
            Ok(Self { _file: file })
        }

        #[cfg(not(any(target_os = "windows", unix)))]
        {
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(&lock_path)?;
            Ok(Self { _file: file })
        }
    }
}

fn is_html_content_type(headers: &reqwest::header::HeaderMap) -> bool {
    let Some(ct) = headers.get(CONTENT_TYPE).and_then(|v| v.to_str().ok()) else {
        return false;
    };
    let lower = ct.to_ascii_lowercase();
    lower.contains("text/html") || lower.contains("application/xhtml")
}

fn has_valid_ggml_magic(path: &Path) -> std::io::Result<bool> {
    let mut file = fs::File::open(path)?;
    let mut header = [0u8; 4];
    match file.read_exact(&mut header) {
        Ok(()) => Ok(header == GGML_MAGIC),
        Err(err) if err.kind() == std::io::ErrorKind::UnexpectedEof => Ok(false),
        Err(err) => Err(err),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DownloadPhase {
    Running,
    Cancelled { remove_part: bool },
    Committing,
    Finalized,
    Failed,
    Deleting,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum FailureResolution {
    Failed,
    Cancelled { remove_part: bool },
}

#[derive(Clone)]
struct CancelSignal {
    phase: Arc<Mutex<DownloadPhase>>,
    tx: watch::Sender<bool>,
}

impl CancelSignal {
    fn new() -> Self {
        let (tx, _) = watch::channel(false);
        Self {
            phase: Arc::new(Mutex::new(DownloadPhase::Running)),
            tx,
        }
    }

    fn deleting() -> Self {
        let (tx, _) = watch::channel(false);
        Self {
            phase: Arc::new(Mutex::new(DownloadPhase::Deleting)),
            tx,
        }
    }

    fn is_deleting(&self) -> bool {
        self.phase
            .lock()
            .map(|p| *p == DownloadPhase::Deleting)
            .unwrap_or(false)
    }

    /// Transitions `Running -> Cancelled` atomically. Returns `false` if already committing,
    /// finalized, failed, or cancelled so `cancel_download` never races with terminal states.
    fn cancel(&self, remove_part: bool) -> bool {
        let Ok(mut guard) = self.phase.lock() else {
            return false;
        };
        if *guard != DownloadPhase::Running {
            return false;
        }
        *guard = DownloadPhase::Cancelled { remove_part };
        let _ = self.tx.send(true);
        true
    }

    fn is_cancelled(&self) -> bool {
        self.phase
            .lock()
            .map(|p| matches!(*p, DownloadPhase::Cancelled { .. }))
            .unwrap_or(true)
    }

    fn should_remove_part_on_cancel(&self) -> bool {
        self.phase
            .lock()
            .map(|p| matches!(*p, DownloadPhase::Cancelled { remove_part: true }))
            .unwrap_or(true)
    }

    fn subscribe(&self) -> watch::Receiver<bool> {
        self.tx.subscribe()
    }

    /// Atomically checks cancellation and transitions `Running -> Committing` without
    /// holding the mutex across blocking filesystem rename operations.
    fn begin_commit(&self) -> Result<(), DownloadAttemptError> {
        let mut guard = self
            .phase
            .lock()
            .map_err(|_| DownloadAttemptError::Failed("download state lock poisoned".to_string()))?;
        match *guard {
            DownloadPhase::Cancelled { .. } => Err(DownloadAttemptError::Cancelled),
            DownloadPhase::Running => {
                *guard = DownloadPhase::Committing;
                Ok(())
            }
            _ => Err(DownloadAttemptError::Failed(
                "download is no longer in running state".to_string(),
            )),
        }
    }

    fn finish_commit(&self) {
        if let Ok(mut guard) = self.phase.lock() {
            *guard = DownloadPhase::Finalized;
        }
    }

    fn abort_commit(&self) {
        if let Ok(mut guard) = self.phase.lock() {
            if *guard == DownloadPhase::Committing {
                *guard = DownloadPhase::Running;
            }
        }
    }

    /// Atomically arbitrates `Failed` vs `Cancelled` under the same `phase` mutex so
    /// concurrent `cancel_download` either wins (cleanup + `Cancelled`) or returns `false` (`Failed`).
    fn resolve_failure(&self) -> FailureResolution {
        let Ok(mut guard) = self.phase.lock() else {
            return FailureResolution::Failed;
        };
        match *guard {
            DownloadPhase::Cancelled { remove_part } => {
                FailureResolution::Cancelled { remove_part }
            }
            DownloadPhase::Running => {
                *guard = DownloadPhase::Failed;
                FailureResolution::Failed
            }
            _ => FailureResolution::Failed,
        }
    }
}

async fn wait_cancelled(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    let _ = rx.wait_for(|&cancelled| cancelled).await;
}

struct ActiveDownloadGuard {
    active: Arc<Mutex<HashMap<String, CancelSignal>>>,
    model_id: String,
}

impl Drop for ActiveDownloadGuard {
    fn drop(&mut self) {
        if let Ok(mut map) = self.active.lock() {
            map.remove(&self.model_id);
        }
    }
}

/// Parses an HTTP `Content-Range: bytes <start>-<end>/<total>` header.
/// Returns `None` for malformed headers or wildcard (`/*`) totals.
fn parse_content_range(header: &str) -> Option<(u64, u64, u64)> {
    let rest = header.trim().strip_prefix("bytes ")?.trim();
    let (range_part, total_part) = rest.split_once('/')?;
    let total: u64 = total_part.trim().parse().ok()?;
    let (start_str, end_str) = range_part.split_once('-')?;
    let start: u64 = start_str.trim().parse().ok()?;
    let end: u64 = end_str.trim().parse().ok()?;
    if start > end || end >= total {
        return None;
    }
    Some((start, end, total))
}

pub fn preset_model_catalog() -> &'static [PresetModelSpec] {
    &[
        PresetModelSpec {
            id: "kotoba-whisper-v2-q5_0",
            name: "Kotoba-Whisper v2.0 (Q5_0)",
            file_name: "ggml-kotoba-whisper-v2.0-q5_0.bin",
            description: "日语专精蒸馏模型（推荐默认），直播与日常口语准确率与速度兼顾",
            tier: "recommended",
            quantization: "Q5_0",
            expected_size_bytes: 537_819_875,
            download_url: "https://huggingface.co/kotoba-tech/kotoba-whisper-v2.0-ggml/resolve/main/ggml-kotoba-whisper-v2.0-q5_0.bin",
            mirror_url: "https://hf-mirror.com/kotoba-tech/kotoba-whisper-v2.0-ggml/resolve/main/ggml-kotoba-whisper-v2.0-q5_0.bin",
        },
        PresetModelSpec {
            id: "kotoba-whisper-v2.2-q5_0",
            name: "Kotoba-Whisper v2.2 (Q5_0)",
            file_name: "ggml-kotoba-v2.2-q5_0.bin",
            description: "Kotoba-Whisper v2.2 量化版，进一步强化日语长句与自然停顿表现",
            tier: "recommended",
            quantization: "Q5_0",
            expected_size_bytes: 537_819_875,
            download_url: "https://huggingface.co/Pomni/kotoba-whisper-v2.2-ggml-allquants/resolve/main/ggml-kotoba-v2.2-q5_0.bin",
            mirror_url: "https://hf-mirror.com/Pomni/kotoba-whisper-v2.2-ggml-allquants/resolve/main/ggml-kotoba-v2.2-q5_0.bin",
        },
        PresetModelSpec {
            id: "kotoba-whisper-v2.2-q8_0",
            name: "Kotoba-Whisper v2.2 (Q8_0)",
            file_name: "ggml-kotoba-v2.2-q8_0.bin",
            description: "Kotoba-Whisper v2.2 高精度量化版，适合显存充裕的独显环境",
            tier: "high_accuracy",
            quantization: "Q8_0",
            expected_size_bytes: 818_305_955,
            download_url: "https://huggingface.co/Pomni/kotoba-whisper-v2.2-ggml-allquants/resolve/main/ggml-kotoba-v2.2-q8_0.bin",
            mirror_url: "https://hf-mirror.com/Pomni/kotoba-whisper-v2.2-ggml-allquants/resolve/main/ggml-kotoba-v2.2-q8_0.bin",
        },
        PresetModelSpec {
            id: "whisper-large-v3-turbo-q5_0",
            name: "Whisper large-v3-turbo (Q5_0)",
            file_name: "ggml-large-v3-turbo-q5_0.bin",
            description: "OpenAI 多语种高速大模型，日语与混杂外来语场景均衡稳健",
            tier: "balanced",
            quantization: "Q5_0",
            expected_size_bytes: 574_041_195,
            download_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
            mirror_url: "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q5_0.bin",
        },
        PresetModelSpec {
            id: "whisper-large-v3-turbo-q8_0",
            name: "Whisper large-v3-turbo (Q8_0)",
            file_name: "ggml-large-v3-turbo-q8_0.bin",
            description: "Whisper large-v3-turbo 高精度版本，适合高性能 GPU",
            tier: "high_accuracy",
            quantization: "Q8_0",
            expected_size_bytes: 874_188_075,
            download_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q8_0.bin",
            mirror_url: "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-large-v3-turbo-q8_0.bin",
        },
        PresetModelSpec {
            id: "whisper-medium-q5_0",
            name: "Whisper Medium (Q5_0)",
            file_name: "ggml-medium-q5_0.bin",
            description: "多核 CPU 或入门显卡可用的中型备选模型",
            tier: "cpu_light",
            quantization: "Q5_0",
            expected_size_bytes: 539_212_467,
            download_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-medium-q5_0.bin",
            mirror_url: "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-medium-q5_0.bin",
        },
        PresetModelSpec {
            id: "whisper-small-q5_1",
            name: "Whisper Small (Q5_1)",
            file_name: "ggml-small-q5_1.bin",
            description: "轻量纯 CPU 备选模型（~181 MB），兼顾响应速度与基础日语准确率",
            tier: "cpu_light",
            quantization: "Q5_1",
            expected_size_bytes: 190_085_487,
            download_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin",
            mirror_url: "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-small-q5_1.bin",
        },
        PresetModelSpec {
            id: "whisper-base-q5_1",
            name: "Whisper Base (Q5_1)",
            file_name: "ggml-base-q5_1.bin",
            description: "极轻量纯 CPU 快速模型（~57 MB），适合低配轻薄本或快速试跑",
            tier: "cpu_light",
            quantization: "Q5_1",
            expected_size_bytes: 59_707_625,
            download_url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base-q5_1.bin",
            mirror_url: "https://hf-mirror.com/ggerganov/whisper.cpp/resolve/main/ggml-base-q5_1.bin",
        },
    ]
}

#[derive(Clone)]
pub struct ModelManager {
    models_dir: PathBuf,
    client: reqwest::Client,
    active_downloads: Arc<Mutex<HashMap<String, CancelSignal>>>,
    custom_lock: Arc<Mutex<()>>,
}

impl ModelManager {
    pub fn new(models_dir: PathBuf) -> AppResult<Self> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(20))
            .user_agent(format!("KotobaLive/{}", env!("CARGO_PKG_VERSION")))
            .build()
            .map_err(|err| AppError::Asr(format!("failed to create HTTP client: {err}")))?;
        Self::with_client(models_dir, client)
    }

    pub fn with_client(models_dir: PathBuf, client: reqwest::Client) -> AppResult<Self> {
        fs::create_dir_all(&models_dir)?;
        Ok(Self {
            models_dir,
            client,
            active_downloads: Arc::new(Mutex::new(HashMap::new())),
            custom_lock: Arc::new(Mutex::new(())),
        })
    }

    pub fn models_dir(&self) -> &Path {
        &self.models_dir
    }

    pub fn list_models(&self) -> AppResult<Vec<LocalModelInfo>> {
        fs::create_dir_all(&self.models_dir)?;

        let mut models = Vec::new();
        let mut known_files = std::collections::HashSet::new();

        for spec in preset_model_catalog() {
            known_files.insert(spec.file_name.to_ascii_lowercase());
            let file_path = self.models_dir.join(spec.file_name);
            let meta = fs::metadata(&file_path)
                .ok()
                .filter(|m| m.is_file() && m.len() > 0);
            models.push(LocalModelInfo {
                id: spec.id.to_string(),
                name: spec.name.to_string(),
                file_name: spec.file_name.to_string(),
                description: spec.description.to_string(),
                tier: spec.tier.to_string(),
                quantization: spec.quantization.to_string(),
                expected_size_bytes: spec.expected_size_bytes,
                downloaded: meta.is_some(),
                size_bytes: meta.as_ref().map(|m| m.len()),
                path: meta
                    .as_ref()
                    .map(|_| file_path.to_string_lossy().to_string()),
                download_url: Some(spec.download_url.to_string()),
                mirror_url: Some(spec.mirror_url.to_string()),
                is_custom: false,
            });
        }

        let custom_records = {
            let _guard = self
                .custom_lock
                .lock()
                .map_err(|_| AppError::Internal("custom model lock poisoned".to_string()))?;
            self.read_custom_records()?
        };
        for rec in custom_records {
            let file_path = self.models_dir.join(&rec.file_name);
            let Some(meta) = fs::metadata(&file_path)
                .ok()
                .filter(|m| m.is_file() && m.len() > 0)
            else {
                continue;
            };
            known_files.insert(rec.file_name.to_ascii_lowercase());
            models.push(LocalModelInfo {
                id: rec.id,
                name: rec.name,
                file_name: rec.file_name,
                description: "用户手动导入的本地 GGML 模型".to_string(),
                tier: "custom".to_string(),
                quantization: "custom".to_string(),
                expected_size_bytes: meta.len(),
                downloaded: true,
                size_bytes: Some(meta.len()),
                path: Some(file_path.to_string_lossy().to_string()),
                download_url: None,
                mirror_url: None,
                is_custom: true,
            });
        }

        if let Ok(entries) = fs::read_dir(&self.models_dir) {
            for entry in entries.flatten() {
                let path = entry.path();
                if !path.is_file() {
                    continue;
                }
                let ext = path
                    .extension()
                    .and_then(|s| s.to_str())
                    .map(|s| s.to_ascii_lowercase());
                if ext.as_deref() != Some("bin") {
                    continue;
                }
                let Some(file_name) = path.file_name().and_then(|s| s.to_str()) else {
                    continue;
                };
                if known_files.contains(&file_name.to_ascii_lowercase()) {
                    continue;
                }
                let Ok(meta) = entry.metadata() else {
                    continue;
                };
                if meta.len() == 0 {
                    continue;
                }
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or(file_name);
                models.push(LocalModelInfo {
                    id: format!("local-{stem}"),
                    name: stem.to_string(),
                    file_name: file_name.to_string(),
                    description: "本地模型目录发现的 GGML 文件".to_string(),
                    tier: "custom".to_string(),
                    quantization: "custom".to_string(),
                    expected_size_bytes: meta.len(),
                    downloaded: true,
                    size_bytes: Some(meta.len()),
                    path: Some(path.to_string_lossy().to_string()),
                    download_url: None,
                    mirror_url: None,
                    is_custom: true,
                });
            }
        }

        Ok(models)
    }

    pub fn resolve_model_path(&self, model_id_or_path: &str) -> AppResult<PathBuf> {
        let trimmed = model_id_or_path.trim();
        if trimmed.is_empty() {
            return Err(AppError::InvalidInput("model_id cannot be empty".to_string()));
        }

        let direct = PathBuf::from(trimmed);
        if direct.is_file() {
            return Ok(direct);
        }

        let models = self.list_models()?;
        if let Some(found) = models
            .into_iter()
            .find(|m| m.id == trimmed || m.file_name == trimmed)
        {
            if let Some(path) = found.path {
                return Ok(PathBuf::from(path));
            }
            return Err(AppError::NotFound(format!(
                "本地模型 '{}' 尚未下载，请先下载或导入模型文件",
                found.id
            )));
        }

        Err(AppError::NotFound(format!("未找到本地模型 '{trimmed}'")))
    }

    pub async fn download_model<F>(&self, model_id: &str, on_progress: F) -> AppResult<LocalModelInfo>
    where
        F: Fn(ModelDownloadProgressEvent) + Send + Sync + 'static,
    {
        self.download_model_with_network(
            model_id,
            &ModelDownloadNetworkConfig::default(),
            on_progress,
        )
        .await
    }

    pub async fn download_model_with_network<F>(
        &self,
        model_id: &str,
        network: &ModelDownloadNetworkConfig,
        on_progress: F,
    ) -> AppResult<LocalModelInfo>
    where
        F: Fn(ModelDownloadProgressEvent) + Send + Sync + 'static,
    {
        let spec = preset_model_catalog()
            .iter()
            .find(|m| m.id == model_id)
            .ok_or_else(|| AppError::NotFound(format!("unknown preset model '{model_id}'")))?;

        let targets = resolve_model_download_targets(spec, network)?;
        let client = build_download_client(network)?;

        self.download_from_targets_with_client(
            &client,
            spec.id,
            spec.file_name,
            spec.expected_size_bytes,
            preset_min_valid_size_bytes(spec.expected_size_bytes),
            &targets,
            true,
            on_progress,
        )
        .await?;

        let mgr = self.clone();
        let spec_id = spec.id.to_string();
        let models = tokio::task::spawn_blocking(move || mgr.list_models())
            .await
            .map_err(|e| AppError::Internal(format!("list_models task failed: {e}")))??;
        models
            .into_iter()
            .find(|m| m.id == spec_id)
            .ok_or_else(|| AppError::NotFound(format!("model '{}' missing after download", spec.id)))
    }

    pub async fn download_from_urls<F>(
        &self,
        model_id: &str,
        file_name: &str,
        expected_size_bytes: u64,
        urls: &[&str],
        on_progress: F,
    ) -> AppResult<PathBuf>
    where
        F: Fn(ModelDownloadProgressEvent) + Send + Sync + 'static,
    {
        let targets: Vec<DownloadTarget> = urls
            .iter()
            .map(|&url| DownloadTarget {
                url: url.to_string(),
                source: None,
            })
            .collect();
        self.download_from_targets_with_client(
            &self.client,
            model_id,
            file_name,
            expected_size_bytes,
            0,
            &targets,
            false,
            on_progress,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_from_targets_with_client<F>(
        &self,
        client: &reqwest::Client,
        model_id: &str,
        file_name: &str,
        expected_size_bytes: u64,
        min_valid_size_bytes: u64,
        targets: &[DownloadTarget],
        verify_ggml_magic: bool,
        on_progress: F,
    ) -> AppResult<PathBuf>
    where
        F: Fn(ModelDownloadProgressEvent) + Send + Sync + 'static,
    {
        if targets.is_empty() {
            return Err(AppError::InvalidInput("no download URL provided".to_string()));
        }
        if !is_safe_model_file_name(file_name) {
            return Err(AppError::InvalidInput(format!(
                "非法模型文件名 '{file_name}'"
            )));
        }

        let cancel_signal = CancelSignal::new();
        {
            let mut active = self
                .active_downloads
                .lock()
                .map_err(|_| AppError::Internal("download state lock poisoned".to_string()))?;
            if let Some(existing) = active.get(model_id) {
                let msg = if existing.is_deleting() {
                    format!("model '{model_id}' is currently being deleted")
                } else {
                    format!("model '{model_id}' is already downloading")
                };
                return Err(AppError::InvalidInput(msg));
            }
            active.insert(model_id.to_string(), cancel_signal.clone());
        }

        let _guard = ActiveDownloadGuard {
            active: Arc::clone(&self.active_downloads),
            model_id: model_id.to_string(),
        };

        let lock_dir = self.models_dir.clone();
        let lock_file_name = file_name.to_string();
        let lock_model_id = model_id.to_string();
        let _file_lock = tokio::task::spawn_blocking(move || {
            ModelFileLock::try_acquire(&lock_dir, &lock_file_name, &lock_model_id)
        })
        .await
        .map_err(|e| AppError::Internal(format!("file lock task failed: {e}")))??;

        tokio::fs::create_dir_all(&self.models_dir).await?;
        let final_path = self.models_dir.join(file_name);
        let part_path = self.models_dir.join(format!("{file_name}.part"));

        let mut last_error: Option<String> = None;
        let mut last_active_source: Option<ModelMirrorMode> = targets[0].source;

        for (idx, target) in targets.iter().enumerate() {
            let url = target.url.as_str();
            let active_source = target.source;
            last_active_source = active_source;
            let safe_host = sanitize_url_for_log(url);

            if cancel_signal.is_cancelled() {
                if cancel_signal.should_remove_part_on_cancel() {
                    remove_part_and_meta_async(&part_path).await;
                }
                let remaining_bytes = async_file_len(&part_path).await;
                on_progress(ModelDownloadProgressEvent {
                    model_id: model_id.to_string(),
                    downloaded_bytes: remaining_bytes,
                    total_bytes: expected_size_bytes,
                    status: ModelDownloadStatus::Cancelled,
                    active_source,
                    error: None,
                });
                return Err(AppError::Asr(format!("模型 '{model_id}' 下载已取消")));
            }

            let existing_part = async_file_len(&part_path).await;
            on_progress(ModelDownloadProgressEvent {
                model_id: model_id.to_string(),
                downloaded_bytes: existing_part,
                total_bytes: expected_size_bytes,
                status: ModelDownloadStatus::Starting,
                active_source,
                error: None,
            });

            let attempt = self
                .stream_single_url(
                    client,
                    model_id,
                    url,
                    active_source,
                    &part_path,
                    &final_path,
                    expected_size_bytes,
                    min_valid_size_bytes,
                    verify_ggml_magic,
                    &cancel_signal,
                    &on_progress,
                )
                .await;

            match attempt {
                Ok(path) => {
                    info!(
                        model_id,
                        source_host = %safe_host,
                        path = %path.display(),
                        "Model download completed"
                    );
                    return Ok(path);
                }
                Err(DownloadAttemptError::Cancelled) => {
                    if cancel_signal.should_remove_part_on_cancel() {
                        remove_part_and_meta_async(&part_path).await;
                    }
                    let remaining_bytes = async_file_len(&part_path).await;
                    on_progress(ModelDownloadProgressEvent {
                        model_id: model_id.to_string(),
                        downloaded_bytes: remaining_bytes,
                        total_bytes: expected_size_bytes,
                        status: ModelDownloadStatus::Cancelled,
                        active_source,
                        error: None,
                    });
                    return Err(AppError::Asr(format!("模型 '{model_id}' 下载已取消")));
                }
                Err(DownloadAttemptError::Failed(msg)) => {
                    warn!(
                        model_id,
                        source_host = %safe_host,
                        attempt = idx + 1,
                        total_urls = targets.len(),
                        error = %msg,
                        "Model download attempt failed"
                    );
                    last_error = Some(msg);
                }
            }
        }

        match cancel_signal.resolve_failure() {
            FailureResolution::Cancelled { remove_part } => {
                if remove_part {
                    remove_part_and_meta_async(&part_path).await;
                }
                let remaining_bytes = async_file_len(&part_path).await;
                on_progress(ModelDownloadProgressEvent {
                    model_id: model_id.to_string(),
                    downloaded_bytes: remaining_bytes,
                    total_bytes: expected_size_bytes,
                    status: ModelDownloadStatus::Cancelled,
                    active_source: last_active_source,
                    error: None,
                });
                Err(AppError::Asr(format!("模型 '{model_id}' 下载已取消")))
            }
            FailureResolution::Failed => {
                let err_msg = last_error.unwrap_or_else(|| "unknown download error".to_string());
                let downloaded_now = async_file_len(&part_path).await;
                on_progress(ModelDownloadProgressEvent {
                    model_id: model_id.to_string(),
                    downloaded_bytes: downloaded_now,
                    total_bytes: expected_size_bytes,
                    status: ModelDownloadStatus::Failed,
                    active_source: last_active_source,
                    error: Some(err_msg.clone()),
                });
                Err(AppError::Asr(format!(
                    "下载模型 '{model_id}' 失败: {err_msg}"
                )))
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    async fn stream_single_url<F>(
        &self,
        client: &reqwest::Client,
        model_id: &str,
        url: &str,
        active_source: Option<ModelMirrorMode>,
        part_path: &Path,
        final_path: &Path,
        expected_size_bytes: u64,
        min_valid_size_bytes: u64,
        verify_ggml_magic: bool,
        cancel_signal: &CancelSignal,
        on_progress: &F,
    ) -> Result<PathBuf, DownloadAttemptError>
    where
        F: Fn(ModelDownloadProgressEvent) + Send + Sync,
    {
        // Allow automatic restart from byte 0 if a stale `.part` triggers 416, conflicting ETag,
        // or bad Content-Range.
        let mut allow_range = true;
        let mut range_segments_completed: usize = 0;
        let source_key = canonical_source_key(url);
        let safe_host = sanitize_url_for_log(url);

        loop {
            let mut cancel_rx = cancel_signal.subscribe();
            if cancel_signal.is_cancelled() {
                return Err(DownloadAttemptError::Cancelled);
            }

            let part_meta = read_part_meta_async(part_path).await;
            let mut existing_bytes = async_file_len(part_path).await;
            let mut resume_etag: Option<String> = None;
            let mut resume_prev_source: Option<String> = None;
            let mut resume_prev_total: Option<u64> = None;

            if existing_bytes > 0 {
                let reset_reason: Option<&'static str> = if !allow_range {
                    Some("full restart requested")
                } else {
                    match part_meta {
                        None => Some("missing or corrupted .part.meta"),
                        Some(ref meta) => {
                            let valid_etag = meta
                                .etag
                                .as_deref()
                                .filter(|e| is_strong_etag(e))
                                .map(str::to_string);
                            match valid_etag {
                                None => Some("missing strong ETag in .part.meta"),
                                Some(etag) => {
                                    let oversized = match meta.total_bytes {
                                        Some(prev_total) if prev_total > 0 => {
                                            existing_bytes >= prev_total
                                        }
                                        _ => {
                                            expected_size_bytes > 0
                                                && existing_bytes >= expected_size_bytes
                                        }
                                    };
                                    if oversized {
                                        Some("existing .part size >= expected total")
                                    } else {
                                        resume_etag = Some(etag);
                                        resume_prev_source = Some(meta.url.clone());
                                        resume_prev_total = meta.total_bytes;
                                        None
                                    }
                                }
                            }
                        }
                    }
                };

                if let Some(reason) = reset_reason {
                    warn!(
                        model_id,
                        source_host = %safe_host,
                        existing_bytes,
                        reason,
                        "Resetting unverified or stale .part file and downloading from byte 0"
                    );
                    remove_part_and_meta_async(part_path).await;
                    existing_bytes = 0;
                }
            }

            let resume_offset = existing_bytes;
            let mut req = client.get(url);
            if resume_offset > 0 {
                req = req.header(RANGE, format!("bytes={resume_offset}-"));
                if let Some(ref etag) = resume_etag {
                    req = req.header(IF_RANGE, etag);
                }
            }

            let response = tokio::select! {
                biased;
                _ = wait_cancelled(&mut cancel_rx) => return Err(DownloadAttemptError::Cancelled),
                res = req.send() => res.map_err(|e| DownloadAttemptError::Failed(format_reqwest_error(e)))?,
            };

            let status = response.status();
            if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && resume_offset > 0 {
                warn!(
                    model_id,
                    source_host = %safe_host,
                    resume_offset,
                    "Server returned 416 Range Not Satisfiable; clearing stale .part and restarting full download"
                );
                remove_part_and_meta_async(part_path).await;
                allow_range = false;
                continue;
            }
            if !status.is_success() {
                return Err(DownloadAttemptError::Failed(format!(
                    "HTTP status {status}"
                )));
            }
            if is_html_content_type(response.headers()) {
                return Err(DownloadAttemptError::Failed(
                    "服务器返回了 HTML 页面而非模型二进制文件（可能被镜像站或代理拦截）"
                        .to_string(),
                ));
            }

            let response_etag = extract_strong_etag(response.headers());
            let response_content_length = response.content_length();

            let (is_partial, mut downloaded, progress_total, authoritative_total, expected_segment_len, mut file) =
                if status == reqwest::StatusCode::PARTIAL_CONTENT {
                    let parsed_range = response
                        .headers()
                        .get(CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                        .and_then(parse_content_range);

                    let Some((start, end, auth_total)) = parsed_range else {
                        if allow_range && resume_offset > 0 {
                            warn!(
                                model_id,
                                source_host = %safe_host,
                                resume_offset,
                                "HTTP 206 missing or invalid Content-Range; restarting full download"
                            );
                            remove_part_and_meta_async(part_path).await;
                            allow_range = false;
                            continue;
                        }
                        return Err(DownloadAttemptError::Failed(
                            "HTTP 206 响应缺少合法 Content-Range".to_string(),
                        ));
                    };

                    let segment_len = end - start + 1;
                    let content_len_mismatch =
                        response_content_length.is_some_and(|cl| cl != segment_len);
                    let total_mismatch = resume_prev_total
                        .filter(|&prev| prev > 0)
                        .is_some_and(|prev| prev != auth_total);
                    let same_source =
                        resume_prev_source.as_deref() == Some(source_key.as_str());
                    let etag_verified = match (resume_etag.as_deref(), response_etag.as_deref()) {
                        (Some(expected_etag), Some(resp_etag)) => resp_etag == expected_etag,
                        // Only keep prior strong ETag on confirmed same-source 206 when server omits ETag.
                        (Some(_), None) => same_source,
                        _ => false,
                    };

                    if resume_offset == 0
                        || start != resume_offset
                        || content_len_mismatch
                        || total_mismatch
                        || !etag_verified
                    {
                        if allow_range && resume_offset > 0 {
                            warn!(
                                model_id,
                                source_host = %safe_host,
                                resume_offset,
                                start,
                                same_source,
                                etag_verified,
                                total_mismatch,
                                "HTTP 206 entity validation failed; clearing .part and restarting full download"
                            );
                            remove_part_and_meta_async(part_path).await;
                            allow_range = false;
                            continue;
                        }
                        return Err(DownloadAttemptError::Failed(
                            "HTTP 206 续传实体校验失败（Content-Range 或 ETag 不一致）".to_string(),
                        ));
                    }

                    if min_valid_size_bytes > 0 && auth_total < min_valid_size_bytes {
                        remove_part_and_meta_async(part_path).await;
                        return Err(DownloadAttemptError::Failed(format!(
                            "服务端声明的模型体积异常过小（{auth_total} 字节，低于安全下限 {min_valid_size_bytes} 字节）"
                        )));
                    }

                    let file = tokio::fs::OpenOptions::new()
                        .create(true)
                        .append(true)
                        .open(part_path)
                        .await
                        .map_err(|e| DownloadAttemptError::Failed(e.to_string()))?;

                    // Only preserve `resume_etag` here after 206 identity confirmation.
                    write_part_meta_async(
                        part_path,
                        &PartResumeMeta {
                            url: source_key.clone(),
                            etag: response_etag.or(resume_etag),
                            total_bytes: Some(auth_total),
                        },
                    )
                    .await;

                    (
                        true,
                        resume_offset,
                        auth_total,
                        Some(auth_total),
                        Some(segment_len),
                        file,
                    )
                } else {
                    if let Some(cl) = response_content_length {
                        if min_valid_size_bytes > 0 && cl < min_valid_size_bytes {
                            return Err(DownloadAttemptError::Failed(format!(
                                "服务端返回的模型体积异常过小（{cl} 字节，低于安全下限 {min_valid_size_bytes} 字节）"
                            )));
                        }
                    }

                    // For full `200 OK`: remove old `.part.meta` and truncate `.part` BEFORE
                    // writing new metadata, and never inherit ETag from a previous source/attempt.
                    remove_part_meta_async(part_path).await;
                    let file = tokio::fs::File::create(part_path)
                        .await
                        .map_err(|e| DownloadAttemptError::Failed(e.to_string()))?;
                    write_part_meta_async(
                        part_path,
                        &PartResumeMeta {
                            url: source_key.clone(),
                            etag: response_etag,
                            total_bytes: response_content_length,
                        },
                    )
                    .await;

                    (
                        false,
                        0,
                        response_content_length.unwrap_or(expected_size_bytes),
                        response_content_length,
                        response_content_length,
                        file,
                    )
                };

            let mut response = response;
            let mut segment_received: u64 = 0;
            let mut last_emit = Instant::now();
            let mut last_emit_bytes = downloaded;

            on_progress(ModelDownloadProgressEvent {
                model_id: model_id.to_string(),
                downloaded_bytes: downloaded,
                total_bytes: progress_total,
                status: ModelDownloadStatus::Downloading,
                active_source,
                error: None,
            });

            loop {
                if cancel_signal.is_cancelled() {
                    break;
                }

                let next_chunk = tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => break,
                    chunk = response.chunk() => chunk.map_err(|e| DownloadAttemptError::Failed(format_reqwest_error(e)))?,
                };

                let Some(bytes) = next_chunk else {
                    break;
                };

                let chunk_len = bytes.len() as u64;
                if let Some(max_segment) = expected_segment_len {
                    if segment_received.saturating_add(chunk_len) > max_segment {
                        drop(file);
                        return Err(DownloadAttemptError::Failed(format!(
                            "下载响应超出声明分片长度（预期 {max_segment} 字节）"
                        )));
                    }
                }

                file.write_all(&bytes)
                    .await
                    .map_err(|e| DownloadAttemptError::Failed(e.to_string()))?;
                segment_received += chunk_len;
                downloaded += chunk_len;

                if last_emit.elapsed() >= Duration::from_millis(PROGRESS_THROTTLE_MS)
                    || downloaded.saturating_sub(last_emit_bytes) >= PROGRESS_THROTTLE_BYTES
                {
                    last_emit = Instant::now();
                    last_emit_bytes = downloaded;
                    on_progress(ModelDownloadProgressEvent {
                        model_id: model_id.to_string(),
                        downloaded_bytes: downloaded,
                        total_bytes: progress_total,
                        status: ModelDownloadStatus::Downloading,
                        active_source,
                        error: None,
                    });
                }
            }

            // Finish pending Tokio writes before reporting a resumable offset or removing the file.
            file.flush()
                .await
                .map_err(|e| DownloadAttemptError::Failed(e.to_string()))?;

            if cancel_signal.is_cancelled() {
                return Err(DownloadAttemptError::Cancelled);
            }

            if is_partial {
                let expected_seg = expected_segment_len.unwrap_or(0);
                if segment_received != expected_seg {
                    let _ = file.sync_all().await;
                    drop(file);
                    return Err(DownloadAttemptError::Failed(format!(
                        "分片下载不完整（本段实收 {segment_received} / 预期 {expected_seg} 字节）"
                    )));
                }
                if let Some(auth_total) = authoritative_total {
                    if downloaded < auth_total {
                        drop(file);
                        range_segments_completed += 1;
                        if range_segments_completed >= MAX_RANGE_SEGMENTS {
                            return Err(DownloadAttemptError::Failed(
                                "分片续传段数超过上限，下载未完成".to_string(),
                            ));
                        }
                        allow_range = true;
                        continue;
                    }
                }
            }

            on_progress(ModelDownloadProgressEvent {
                model_id: model_id.to_string(),
                downloaded_bytes: downloaded,
                total_bytes: progress_total.max(downloaded),
                status: ModelDownloadStatus::Verifying,
                active_source,
                error: None,
            });

            file.sync_all()
                .await
                .map_err(|e| DownloadAttemptError::Failed(e.to_string()))?;
            drop(file);

            if downloaded == 0 || authoritative_total.is_some_and(|total| downloaded != total) {
                let expected_display = authoritative_total.unwrap_or(progress_total);
                return Err(DownloadAttemptError::Failed(format!(
                    "下载文件不完整（已写入 {downloaded} / 预期 {expected_display} 字节）"
                )));
            }

            if min_valid_size_bytes > 0 && downloaded < min_valid_size_bytes {
                remove_part_and_meta_async(part_path).await;
                return Err(DownloadAttemptError::Failed(format!(
                    "下载文件体积异常过小（已写入 {downloaded} 字节，低于预置模型安全下限 {min_valid_size_bytes} 字节），已清理临时文件"
                )));
            }

            if verify_ggml_magic {
                let check_path = part_path.to_path_buf();
                let hosted = if active_source.is_none() {
                    let name = final_path.file_name().unwrap_or_default().to_string_lossy();
                    hosted_model(&name).map_err(|e| DownloadAttemptError::Failed(e.to_string()))?
                } else {
                    None
                };
                let valid = tokio::task::spawn_blocking(move || {
                    if let Some(model) = hosted {
                        if crate::releases::verified(&check_path, &model.sha256).is_err() {
                            return Ok(false);
                        }
                    }
                    has_valid_ggml_magic(&check_path)
                })
                .await
                .map_err(|e| DownloadAttemptError::Failed(format!("模型校验任务异常: {e}")))?
                .map_err(|e| DownloadAttemptError::Failed(e.to_string()))?;
                if !valid {
                    remove_part_and_meta_async(part_path).await;
                    return Err(DownloadAttemptError::Failed(
                        "Whisper GGML 模型文件头或摘要校验失败，已清理临时文件"
                            .to_string(),
                    ));
                }
            }

            // Transition `Running -> Committing` under the lock, then execute blocking rename
            // on `spawn_blocking` without holding the `phase` mutex across filesystem I/O.
            cancel_signal.begin_commit()?;
            let src_part = part_path.to_path_buf();
            let dst_final = final_path.to_path_buf();
            let rename_res = tokio::task::spawn_blocking(move || {
                fs::rename(&src_part, &dst_final)?;
                remove_part_meta(&src_part);
                Ok::<(), std::io::Error>(())
            })
            .await
            .map_err(|e| {
                cancel_signal.abort_commit();
                DownloadAttemptError::Failed(format!("模型提交任务异常: {e}"))
            })?;
            match rename_res {
                Ok(()) => cancel_signal.finish_commit(),
                Err(e) => {
                    cancel_signal.abort_commit();
                    return Err(DownloadAttemptError::Failed(e.to_string()));
                }
            }

            on_progress(ModelDownloadProgressEvent {
                model_id: model_id.to_string(),
                downloaded_bytes: downloaded,
                total_bytes: progress_total.max(downloaded),
                status: ModelDownloadStatus::Completed,
                active_source,
                error: None,
            });

            return Ok(final_path.to_path_buf());
        }
    }

    pub fn cancel_download(&self, model_id: &str) -> AppResult<bool> {
        self.cancel_download_with_options(model_id, false)
    }

    pub fn cancel_download_with_options(
        &self,
        model_id: &str,
        keep_partial: bool,
    ) -> AppResult<bool> {
        let signal = {
            let active = self
                .active_downloads
                .lock()
                .map_err(|_| AppError::Internal("download state lock poisoned".to_string()))?;
            active.get(model_id).cloned()
        };
        if let Some(signal) = signal {
            if signal.cancel(!keep_partial) {
                info!(
                    model_id,
                    keep_partial, "Signalled model download cancellation"
                );
                return Ok(true);
            }
        }
        Ok(false)
    }

    pub fn delete_model(&self, model_id: &str) -> AppResult<()> {
        {
            let mut active = self
                .active_downloads
                .lock()
                .map_err(|_| AppError::Internal("download state lock poisoned".to_string()))?;
            if let Some(existing) = active.get(model_id) {
                if existing.is_deleting() {
                    return Err(AppError::InvalidInput(format!(
                        "模型 '{model_id}' 正在删除中"
                    )));
                }
                return Err(AppError::InvalidInput(format!(
                    "模型 '{model_id}' 正在下载中，请先取消下载后再删除"
                )));
            }
            active.insert(model_id.to_string(), CancelSignal::deleting());
        }
        let _delete_guard = ActiveDownloadGuard {
            active: Arc::clone(&self.active_downloads),
            model_id: model_id.to_string(),
        };

        let target = self
            .list_models()?
            .into_iter()
            .find(|m| m.id == model_id)
            .ok_or_else(|| AppError::NotFound(format!("未找到模型 '{model_id}'")))?;

        if !is_safe_model_file_name(&target.file_name) {
            return Err(AppError::InvalidInput(format!(
                "非法模型文件名 '{}'",
                target.file_name
            )));
        }

        let _file_lock = ModelFileLock::try_acquire(&self.models_dir, &target.file_name, model_id)?;

        let file_path = self.models_dir.join(&target.file_name);
        let part_path = self.models_dir.join(format!("{}.part", target.file_name));

        let mut removed_any = false;
        match fs::remove_file(&file_path) {
            Ok(()) => removed_any = true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        match fs::remove_file(&part_path) {
            Ok(()) => removed_any = true,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(err.into()),
        }
        remove_part_meta(&part_path);

        if target.is_custom {
            let _guard = self
                .custom_lock
                .lock()
                .map_err(|_| AppError::Internal("custom model lock poisoned".to_string()))?;
            let mut records = self.read_custom_records()?;
            let prev_len = records.len();
            records.retain(|r| r.id != model_id);
            if records.len() != prev_len {
                self.write_custom_records(&records)?;
                removed_any = true;
            }
        }

        if !removed_any {
            return Err(AppError::NotFound(format!(
                "模型 '{model_id}' 尚未在本地下载"
            )));
        }

        info!(model_id, file = %target.file_name, "Deleted local model file");
        Ok(())
    }

    pub fn import_local_model(&self, source_path: &str, name: &str) -> AppResult<LocalModelInfo> {
        let src = PathBuf::from(source_path.trim());
        if !src.is_file() {
            return Err(AppError::NotFound(format!(
                "待导入的模型文件不存在: {}",
                src.display()
            )));
        }

        let ext = src
            .extension()
            .and_then(|s| s.to_str())
            .map(|s| s.to_ascii_lowercase());
        if ext.as_deref() != Some("bin") {
            return Err(AppError::InvalidInput(
                "仅支持导入 Whisper GGML `.bin` 模型文件".to_string(),
            ));
        }

        let src_meta = fs::metadata(&src)?;
        if src_meta.len() == 0 {
            return Err(AppError::InvalidInput("模型文件为空".to_string()));
        }

        let display_name = {
            let trimmed = name.trim();
            if trimmed.is_empty() {
                src.file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("custom-whisper")
                    .to_string()
            } else {
                trimmed.to_string()
            }
        };

        let slug = sanitize_slug(&display_name);
        let short_id = &uuid::Uuid::new_v4().to_string()[..8];
        let id = format!("custom-{slug}-{short_id}");
        let file_name = format!("{id}.bin");
        let dest = self.models_dir.join(&file_name);
        let temp_dest = self.models_dir.join(format!("{file_name}.part"));

        fs::create_dir_all(&self.models_dir)?;
        if let Err(err) = fs::copy(&src, &temp_dest) {
            let _ = fs::remove_file(&temp_dest);
            return Err(err.into());
        }

        {
            let _guard = self
                .custom_lock
                .lock()
                .map_err(|_| AppError::Internal("custom model lock poisoned".to_string()))?;
            if let Err(err) = fs::rename(&temp_dest, &dest) {
                let _ = fs::remove_file(&temp_dest);
                return Err(err.into());
            }
            let manifest_res = (|| -> AppResult<()> {
                let mut records = self.read_custom_records()?;
                records.push(CustomModelRecord {
                    id: id.clone(),
                    name: display_name.clone(),
                    file_name: file_name.clone(),
                });
                self.write_custom_records(&records)
            })();
            if let Err(err) = manifest_res {
                let _ = fs::remove_file(&dest);
                return Err(err);
            }
        }

        let size = fs::metadata(&dest)?.len();
        info!(model_id = %id, dest = %dest.display(), size, "Imported local Whisper model");

        Ok(LocalModelInfo {
            id,
            name: display_name,
            file_name,
            description: "用户手动导入的本地 GGML 模型".to_string(),
            tier: "custom".to_string(),
            quantization: "custom".to_string(),
            expected_size_bytes: size,
            downloaded: true,
            size_bytes: Some(size),
            path: Some(dest.to_string_lossy().to_string()),
            download_url: None,
            mirror_url: None,
            is_custom: true,
        })
    }

    fn read_custom_records(&self) -> AppResult<Vec<CustomModelRecord>> {
        let manifest_path = self.models_dir.join(CUSTOM_MODELS_MANIFEST);
        if !manifest_path.is_file() {
            return Ok(Vec::new());
        }
        let content = fs::read_to_string(manifest_path)?;
        let records = serde_json::from_str::<Vec<CustomModelRecord>>(&content)?;
        let safe_records = records
            .into_iter()
            .filter(|rec| {
                let ok = is_safe_model_file_name(&rec.file_name);
                if !ok {
                    warn!(
                        model_id = %rec.id,
                        file_name = %rec.file_name,
                        "Ignoring custom model record with unsafe file_name"
                    );
                }
                ok
            })
            .collect();
        Ok(safe_records)
    }

    fn write_custom_records(&self, records: &[CustomModelRecord]) -> AppResult<()> {
        let manifest_path = self.models_dir.join(CUSTOM_MODELS_MANIFEST);
        let tmp_name = format!(
            "custom_models.{}.{}.tmp",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        );
        let tmp = self.models_dir.join(tmp_name);
        let bytes = serde_json::to_vec_pretty(records)?;
        let write_res = (|| -> std::io::Result<()> {
            let mut file = OpenOptions::new().write(true).create_new(true).open(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            Ok(())
        })();
        if let Err(err) = write_res {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        if let Err(err) = fs::rename(&tmp, &manifest_path) {
            let _ = fs::remove_file(&tmp);
            return Err(err.into());
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
struct DownloadTarget {
    url: String,
    source: Option<ModelMirrorMode>,
}

enum DownloadAttemptError {
    Cancelled,
    Failed(String),
}

pub fn rewrite_hf_url(official_url: &str, mirror_base: &str) -> AppResult<String> {
    let trimmed_base = mirror_base.trim();
    if trimmed_base.is_empty() {
        return Err(AppError::InvalidInput("自定义镜像地址不能为空".to_string()));
    }
    let mut parsed = url::Url::parse(trimmed_base)
        .map_err(|err| AppError::InvalidInput(format!("自定义镜像地址格式无效: {err}")))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(AppError::InvalidInput(
            "自定义镜像地址必须以 http:// 或 https:// 开头".to_string(),
        ));
    }
    if !parsed.has_host()
        || trimmed_base
            .split_once("://")
            .is_some_and(|(_, rest)| rest.starts_with('/'))
    {
        return Err(AppError::InvalidInput(
            "自定义镜像地址缺少有效主机名".to_string(),
        ));
    }
    if parsed.fragment().is_some() {
        return Err(AppError::InvalidInput(
            "自定义镜像地址不能包含 #fragment 片段".to_string(),
        ));
    }

    let suffix = official_url
        .strip_prefix(HF_OFFICIAL_ORIGIN)
        .or_else(|| official_url.strip_prefix(HF_MIRROR_ORIGIN))
        .unwrap_or(official_url);

    {
        let mut segments = parsed.path_segments_mut().map_err(|_| {
            AppError::InvalidInput("自定义镜像地址不支持路径拼接".to_string())
        })?;
        segments.pop_if_empty();
        segments.extend(
            suffix
                .trim_start_matches('/')
                .split('/')
                .filter(|seg| !seg.is_empty()),
        );
    }

    Ok(parsed.to_string())
}

#[derive(Deserialize)]
struct HostedModel {
    name: String,
    tag: String,
    sha256: String,
}

fn hosted_model(name: &str) -> AppResult<Option<HostedModel>> {
    let models: Vec<HostedModel> =
        serde_json::from_str(include_str!("../../../scripts/update-models.json"))?;
    Ok(models.into_iter().find(|model| model.name == name))
}

fn resolve_model_download_targets(
    spec: &PresetModelSpec,
    network: &ModelDownloadNetworkConfig,
) -> AppResult<Vec<DownloadTarget>> {
    let mut targets = match network.model_mirror {
        ModelMirrorMode::Official => vec![
            DownloadTarget {
                url: spec.download_url.to_string(),
                source: Some(ModelMirrorMode::Official),
            },
            DownloadTarget {
                url: spec.mirror_url.to_string(),
                source: Some(ModelMirrorMode::HfMirror),
            },
        ],
        ModelMirrorMode::HfMirror => vec![
            DownloadTarget {
                url: spec.mirror_url.to_string(),
                source: Some(ModelMirrorMode::HfMirror),
            },
            DownloadTarget {
                url: spec.download_url.to_string(),
                source: Some(ModelMirrorMode::Official),
            },
        ],
        ModelMirrorMode::Custom => {
            let custom_base = network.custom_mirror_url.as_deref().unwrap_or("").trim();
            let rewritten = rewrite_hf_url(spec.download_url, custom_base)?;
            vec![DownloadTarget {
                url: rewritten,
                source: Some(ModelMirrorMode::Custom),
            }]
        }
    };
    if network.model_mirror == ModelMirrorMode::Official {
        if let Some(model) = hosted_model(spec.file_name)? {
            targets.insert(
                0,
                DownloadTarget {
                    url: format!(
                        "{}/releases/download/{}/{}",
                        crate::releases::RESOURCES,
                        model.tag,
                        model.name
                    ),
                    source: None,
                },
            );
        }
    }
    Ok(targets)
}

pub fn resolve_model_download_urls(
    spec: &PresetModelSpec,
    network: &ModelDownloadNetworkConfig,
) -> AppResult<Vec<String>> {
    resolve_model_download_targets(spec, network)
        .map(|targets| targets.into_iter().map(|t| t.url).collect())
}

pub fn normalize_proxy_url(raw: &str) -> AppResult<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidInput("自定义代理地址不能为空".to_string()));
    }
    let candidate = if trimmed.contains("://") {
        trimmed.to_string()
    } else {
        format!("http://{trimmed}")
    };
    let parsed = url::Url::parse(&candidate)
        .map_err(|err| AppError::InvalidInput(format!("代理地址格式无效: {err}")))?;
    if !parsed.has_host() {
        return Err(AppError::InvalidInput(
            "代理地址缺少有效主机名".to_string(),
        ));
    }
    match parsed.scheme() {
        "http" | "https" | "socks5" | "socks5h" => Ok(candidate),
        scheme => Err(AppError::InvalidInput(format!(
            "不支持的代理协议 '{scheme}'，请使用 http://、https://、socks5:// 或 socks5h://"
        ))),
    }
}

pub fn build_download_client(network: &ModelDownloadNetworkConfig) -> AppResult<reqwest::Client> {
    let mut builder = reqwest::Client::builder()
        .connect_timeout(Duration::from_secs(15))
        .read_timeout(Duration::from_secs(30))
        .user_agent(format!("KotobaLive/{}", env!("CARGO_PKG_VERSION")));

    match network.proxy_mode {
        ProxyMode::System => {
            // reqwest's `system-proxy` feature automatically reads env vars & Windows WinINET proxy.
        }
        ProxyMode::None => {
            builder = builder.no_proxy();
        }
        ProxyMode::Custom => {
            let proxy_url = normalize_proxy_url(network.custom_proxy_url.as_deref().unwrap_or(""))?;
            let proxy = reqwest::Proxy::all(&proxy_url).map_err(|err| {
                AppError::InvalidInput(format!("无效代理配置: {}", format_reqwest_error(err)))
            })?;
            builder = builder.no_proxy().proxy(proxy);
        }
    }

    builder
        .build()
        .map_err(|err| AppError::Asr(format!("failed to create HTTP client: {err}")))
}

fn sanitize_slug(input: &str) -> String {
    let mut slug = String::new();
    let mut prev_dash = false;
    for ch in input.chars() {
        if ch.is_ascii_alphanumeric() {
            slug.push(ch.to_ascii_lowercase());
            prev_dash = false;
        } else if !prev_dash && !slug.is_empty() {
            slug.push('-');
            prev_dash = true;
        }
        if slug.len() >= 32 {
            break;
        }
    }
    let trimmed = slug.trim_matches('-');
    if trimmed.is_empty() {
        "model".to_string()
    } else {
        trimmed.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use tempfile::tempdir;

    #[test]
    fn lists_presets_imports_and_deletes_local_bin() {
        let dir = tempdir().expect("tempdir");
        let mgr = ModelManager::new(dir.path().join("models")).expect("init manager");

        let list = mgr.list_models().expect("list models");
        assert!(list.iter().any(|m| m.id == "kotoba-whisper-v2-q5_0"));
        assert!(list.iter().any(|m| m.id == "whisper-large-v3-turbo-q5_0"));
        assert!(list.iter().any(|m| m.id == "whisper-small-q5_1"));

        let src_bin = dir.path().join("my-custom.bin");
        fs::write(&src_bin, b"lmgg-sample-payload").expect("write mock bin");

        let imported = mgr
            .import_local_model(&src_bin.to_string_lossy(), "Idol Live Model")
            .expect("import model");
        assert!(imported.downloaded);
        assert!(imported.is_custom);
        assert_eq!(imported.size_bytes, Some(19));

        let resolved = mgr.resolve_model_path(&imported.id).expect("resolve path");
        assert!(resolved.is_file());

        mgr.delete_model(&imported.id).expect("delete imported");
        assert!(!resolved.exists());
    }

    #[test]
    fn streams_download_progress_and_supports_cancellation() {
        let dir = tempdir().expect("tempdir");
        let client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .expect("build direct localhost client");
        let mgr = ModelManager::with_client(dir.path().join("models"), client)
            .expect("init manager");

        let payload = vec![0x5Au8; 512 * 1024];
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind port");
        let addr = listener.local_addr().unwrap();
        let payload_clone = payload.clone();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let header = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload_clone.len()
                );
                let _ = stream.write_all(header.as_bytes());
                for chunk in payload_clone.chunks(32 * 1024) {
                    let _ = stream.write_all(chunk);
                }
            }
        });

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        let events = Arc::new(Mutex::new(Vec::new()));
        let events_cb = Arc::clone(&events);
        let url = format!("http://{addr}/test-model.bin");

        let path = rt
            .block_on(mgr.download_from_urls(
                "test-model",
                "test-model.bin",
                payload.len() as u64,
                &[url.as_str()],
                move |ev| {
                    events_cb.lock().unwrap().push(ev);
                },
            ))
            .expect("download completes");
        server.join().unwrap();

        assert_eq!(fs::metadata(&path).unwrap().len(), payload.len() as u64);
        let recorded = events.lock().unwrap();
        assert!(recorded
            .iter()
            .any(|e| e.status == ModelDownloadStatus::Downloading));
        assert_eq!(
            recorded.last().map(|e| e.status),
            Some(ModelDownloadStatus::Completed)
        );

        let slow_listener = TcpListener::bind("127.0.0.1:0").expect("bind slow port");
        let slow_addr = slow_listener.local_addr().unwrap();
        let slow_server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = slow_listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let header =
                    "HTTP/1.1 200 OK\r\nContent-Length: 4194304\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(header.as_bytes());
                let chunk = vec![0x11u8; 16 * 1024];
                for _ in 0..40 {
                    if stream.write_all(&chunk).is_err() {
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(50));
                }
            }
        });

        let cancel_events = Arc::new(Mutex::new(Vec::new()));
        let cancel_events_cb = Arc::clone(&cancel_events);
        let mgr_cancel = mgr.clone();
        let slow_url = format!("http://{slow_addr}/cancel-model.bin");

        let res = rt.block_on(async move {
            let dl_mgr = mgr_cancel.clone();
            let cancel_handle = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_millis(120)).await;
                mgr_cancel.cancel_download("cancel-model").unwrap()
            });
            let dl_res = dl_mgr
                .download_from_urls(
                    "cancel-model",
                    "cancel-model.bin",
                    4_194_304,
                    &[slow_url.as_str()],
                    move |ev| {
                        cancel_events_cb.lock().unwrap().push(ev);
                    },
                )
                .await;
            let cancelled = cancel_handle.await.unwrap();
            assert!(cancelled);
            dl_res
        });

        drop(rt);
        let _ = slow_server.join();
        assert!(res.is_err());
        assert!(!mgr.models_dir().join("cancel-model.bin.part").exists());
        assert_eq!(
            cancel_events.lock().unwrap().last().map(|e| e.status),
            Some(ModelDownloadStatus::Cancelled)
        );
    }

    #[test]
    fn range_resume_validates_content_range_and_recovers_from_416() {
        let dir = tempdir().expect("tempdir");
        let client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let mgr = ModelManager::with_client(dir.path().join("models"), client).unwrap();

        // 1. Truncated HTTP 206 segment (Content-Range declares 200 bytes 100..299, server closes after 150)
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("http://{addr}/trunc.bin");
        let part_path = mgr.models_dir().join("trunc.bin.part");
        fs::write(&part_path, vec![0xAAu8; 100]).unwrap();
        fs::write(
            part_meta_path(&part_path),
            serde_json::to_vec(&PartResumeMeta {
                url: canonical_source_key(&url),
                etag: Some("\"v1\"".to_string()),
                total_bytes: Some(1000),
            })
            .unwrap(),
        )
        .unwrap();

        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let header = "HTTP/1.1 206 Partial Content\r\nETag: \"v1\"\r\nContent-Range: bytes 100-299/1000\r\nContent-Length: 200\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&[0xBBu8; 150]);
            }
        });

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let trunc_res = rt.block_on(mgr.download_from_urls("trunc", "trunc.bin", 1000, &[&url], |_| {}));
        server.join().unwrap();
        assert!(
            trunc_res.is_err(),
            "truncated 206 response must not be committed as Completed"
        );
        assert!(!mgr.models_dir().join("trunc.bin").exists());

        // 2. HTTP 416 on stale `.part` with valid metadata automatically deletes `.part` and retries full GET
        let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr2 = listener2.local_addr().unwrap();
        let url2 = format!("http://{addr2}/recover.bin");
        let stale_part = mgr.models_dir().join("recover.bin.part");
        fs::write(&stale_part, vec![0xFFu8; 500]).unwrap();
        fs::write(
            part_meta_path(&stale_part),
            serde_json::to_vec(&PartResumeMeta {
                url: canonical_source_key(&url2),
                etag: Some("\"stale\"".to_string()),
                total_bytes: Some(1000),
            })
            .unwrap(),
        )
        .unwrap();

        let server2 = std::thread::spawn(move || {
            // Request 1: Range header -> 416
            if let Ok((mut s1, _)) = listener2.accept() {
                let mut buf = [0u8; 1024];
                let _ = s1.read(&mut buf);
                let _ = s1.write_all(
                    b"HTTP/1.1 416 Range Not Satisfiable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n",
                );
            }
            // Request 2: Full GET -> 200 OK with 256 bytes
            if let Ok((mut s2, _)) = listener2.accept() {
                let mut buf = [0u8; 1024];
                let _ = s2.read(&mut buf);
                let _ = s2.write_all(
                    b"HTTP/1.1 200 OK\r\nETag: \"fresh\"\r\nContent-Length: 256\r\nConnection: close\r\n\r\n",
                );
                let _ = s2.write_all(&[0x42u8; 256]);
            }
        });

        let ok_path = rt
            .block_on(mgr.download_from_urls("recover", "recover.bin", 1000, &[&url2], |_| {}))
            .expect("416 should reset .part and succeed");
        drop(rt);
        server2.join().unwrap();
        assert_eq!(fs::metadata(&ok_path).unwrap().len(), 256);
    }

    #[test]
    fn enforces_etag_validation_short_range_continuation_min_size_and_file_lock() {
        let dir = tempdir().expect("tempdir");
        let client = reqwest::Client::builder()
            .no_proxy()
            .connect_timeout(Duration::from_secs(5))
            .build()
            .unwrap();
        let mgr = ModelManager::with_client(dir.path().join("models"), client.clone()).unwrap();
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();

        // 1. Conflicting ETag on 206 immediately clears .part and restarts full 200 download,
        // and valid short 206 segments continue resuming until complete.
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let url = format!("http://{addr}/etag-check.bin");
        let part_path = mgr.models_dir().join("etag-check.bin.part");
        fs::write(&part_path, vec![0xAAu8; 100]).unwrap();
        fs::write(
            part_meta_path(&part_path),
            serde_json::to_vec(&PartResumeMeta {
                url: canonical_source_key(&url),
                etag: Some("\"old-etag\"".to_string()),
                total_bytes: Some(400),
            })
            .unwrap(),
        )
        .unwrap();

        let server = std::thread::spawn(move || {
            // Request 1: returns 206 with conflicting ETag -> client must reject & restart from 0
            if let Ok((mut s1, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let _ = s1.read(&mut buf);
                let _ = s1.write_all(
                    b"HTTP/1.1 206 Partial Content\r\nETag: \"new-etag\"\r\nContent-Range: bytes 100-399/400\r\nContent-Length: 300\r\nConnection: close\r\n\r\n",
                );
            }
            // Request 2: full GET without Range -> returns 200 OK with fresh bytes
            if let Ok((mut s2, _)) = listener.accept() {
                let mut buf = [0u8; 1024];
                let n = s2.read(&mut buf).unwrap_or(0);
                let req_text = String::from_utf8_lossy(&buf[..n]);
                assert!(
                    !req_text.to_ascii_lowercase().contains("range:"),
                    "restart after conflicting ETag must not send Range header"
                );
                let _ = s2.write_all(
                    b"HTTP/1.1 200 OK\r\nETag: \"new-etag\"\r\nContent-Length: 200\r\nConnection: close\r\n\r\n",
                );
                let _ = s2.write_all(&[0x55u8; 200]);
            }
        });

        let final_path = rt
            .block_on(mgr.download_from_urls("etag-check", "etag-check.bin", 400, &[&url], |_| {}))
            .expect("conflicting ETag must cleanly restart full download");
        server.join().unwrap();
        assert_eq!(fs::read(&final_path).unwrap(), vec![0x55u8; 200]);

        // 2. Valid short 206 range segments continue resuming until authoritative total.
        let listener_seg = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_seg = listener_seg.local_addr().unwrap();
        let url_seg = format!("http://{addr_seg}/segmented.bin");
        let seg_part = mgr.models_dir().join("segmented.bin.part");
        fs::write(&seg_part, vec![0x01u8; 100]).unwrap();
        fs::write(
            part_meta_path(&seg_part),
            serde_json::to_vec(&PartResumeMeta {
                url: canonical_source_key(&url_seg),
                etag: Some("\"seg-v1\"".to_string()),
                total_bytes: Some(300),
            })
            .unwrap(),
        )
        .unwrap();

        let server_seg = std::thread::spawn(move || {
            if let Ok((mut s1, _)) = listener_seg.accept() {
                let mut buf = [0u8; 1024];
                let _ = s1.read(&mut buf);
                let _ = s1.write_all(
                    b"HTTP/1.1 206 Partial Content\r\nETag: \"seg-v1\"\r\nContent-Range: bytes 100-199/300\r\nContent-Length: 100\r\nConnection: close\r\n\r\n",
                );
                let _ = s1.write_all(&[0x02u8; 100]);
            }
            if let Ok((mut s2, _)) = listener_seg.accept() {
                let mut buf = [0u8; 1024];
                let _ = s2.read(&mut buf);
                let _ = s2.write_all(
                    b"HTTP/1.1 206 Partial Content\r\nETag: \"seg-v1\"\r\nContent-Range: bytes 200-299/300\r\nContent-Length: 100\r\nConnection: close\r\n\r\n",
                );
                let _ = s2.write_all(&[0x03u8; 100]);
            }
        });

        let seg_path = rt
            .block_on(mgr.download_from_urls("segmented", "segmented.bin", 300, &[&url_seg], |_| {}))
            .expect("valid short 206 segments should resume cleanly");
        server_seg.join().unwrap();
        let seg_bytes = fs::read(&seg_path).unwrap();
        assert_eq!(seg_bytes.len(), 300);
        assert_eq!(&seg_bytes[..100], &[0x01u8; 100]);
        assert_eq!(&seg_bytes[100..200], &[0x02u8; 100]);
        assert_eq!(&seg_bytes[200..300], &[0x03u8; 100]);

        // 3. Preset minimum size floor rejects spoofed tiny 200 OK even with valid `lmgg` magic.
        let listener_min = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_min = listener_min.local_addr().unwrap();
        let url_min = format!("http://{addr_min}/tiny.bin");
        let server_min = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener_min.accept() {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let _ = s.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 16\r\nConnection: close\r\n\r\nlmgg0123456789ab",
                );
            }
        });
        let target = DownloadTarget {
            url: url_min,
            source: Some(ModelMirrorMode::Official),
        };
        let min_res = rt.block_on(mgr.download_from_targets_with_client(
            &client,
            "tiny-preset",
            "tiny.bin",
            10_000,
            8_000,
            &[target],
            true,
            |_| {},
        ));
        server_min.join().unwrap();
        assert!(min_res.is_err());
        assert!(!mgr.models_dir().join("tiny.bin").exists());

        // 4. Cross-instance exclusive file lock blocks second instance operating on same model.
        let _lock = ModelFileLock::try_acquire(mgr.models_dir(), "locked.bin", "locked")
            .expect("first lock acquires");
        let second = ModelFileLock::try_acquire(mgr.models_dir(), "locked.bin", "locked");
        assert!(second.is_err(), "second lock on same model file must fail");

        // 5. Cross-source 206 without matching ETag restarts cleanly from byte 0, and fallback
        // updates `active_source` in progress events.
        let listener_cross = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_cross = listener_cross.local_addr().unwrap();
        let url_cross = format!("http://{addr_cross}/cross.bin");
        let cross_part = mgr.models_dir().join("cross.bin.part");
        fs::write(&cross_part, vec![0xCCu8; 80]).unwrap();
        fs::write(
            part_meta_path(&cross_part),
            serde_json::to_vec(&PartResumeMeta {
                url: "https://old-source.example/cross.bin".to_string(),
                etag: Some("\"old-source-etag\"".to_string()),
                total_bytes: Some(200),
            })
            .unwrap(),
        )
        .unwrap();

        let server_cross = std::thread::spawn(move || {
            // Request 1: cross-source 206 omits ETag -> client cannot prove same entity, must restart from 0
            if let Ok((mut s1, _)) = listener_cross.accept() {
                let mut buf = [0u8; 1024];
                let _ = s1.read(&mut buf);
                let _ = s1.write_all(
                    b"HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 80-199/200\r\nContent-Length: 120\r\nConnection: close\r\n\r\n",
                );
            }
            // Request 2: full GET -> 200 OK without ETag; must not inherit old-source-etag
            if let Ok((mut s2, _)) = listener_cross.accept() {
                let mut buf = [0u8; 1024];
                let n = s2.read(&mut buf).unwrap_or(0);
                let req_text = String::from_utf8_lossy(&buf[..n]);
                assert!(
                    !req_text.to_ascii_lowercase().contains("range:"),
                    "cross-source unverified 206 must restart full GET without Range"
                );
                let _ = s2.write_all(
                    b"HTTP/1.1 200 OK\r\nContent-Length: 150\r\nConnection: close\r\n\r\n",
                );
                let _ = s2.write_all(&[0x77u8; 150]);
            }
        });

        let listener_fail = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr_fail = listener_fail.local_addr().unwrap();
        let url_fail = format!("http://{addr_fail}/cross.bin");
        let server_fail = std::thread::spawn(move || {
            if let Ok((mut s, _)) = listener_fail.accept() {
                let mut buf = [0u8; 1024];
                let _ = s.read(&mut buf);
                let _ = s.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
            }
        });

        let cross_events = Arc::new(Mutex::new(Vec::new()));
        let cross_events_cb = Arc::clone(&cross_events);
        let cross_targets = vec![
            DownloadTarget {
                url: url_fail,
                source: Some(ModelMirrorMode::Official),
            },
            DownloadTarget {
                url: url_cross,
                source: Some(ModelMirrorMode::HfMirror),
            },
        ];
        let cross_final = rt
            .block_on(mgr.download_from_targets_with_client(
                &client,
                "cross-model",
                "cross.bin",
                200,
                0,
                &cross_targets,
                false,
                move |ev| {
                    cross_events_cb.lock().unwrap().push(ev);
                },
            ))
            .expect("fallback source should succeed with full restart");
        server_fail.join().unwrap();
        server_cross.join().unwrap();
        assert_eq!(fs::read(&cross_final).unwrap(), vec![0x77u8; 150]);
        let evs = cross_events.lock().unwrap();
        assert!(evs
            .iter()
            .any(|e| e.active_source == Some(ModelMirrorMode::Official)));
        assert_eq!(
            evs.last().and_then(|e| e.active_source),
            Some(ModelMirrorMode::HfMirror)
        );

        // 6. Terminal state arbitration under `phase` mutex prevents cancel/fail & cancel/commit races.
        let sig_cancel_first = CancelSignal::new();
        assert!(sig_cancel_first.cancel(true));
        assert_eq!(
            sig_cancel_first.resolve_failure(),
            FailureResolution::Cancelled { remove_part: true }
        );

        let sig_fail_first = CancelSignal::new();
        assert_eq!(sig_fail_first.resolve_failure(), FailureResolution::Failed);
        assert!(!sig_fail_first.cancel(true));

        let sig_commit = CancelSignal::new();
        assert!(sig_commit.begin_commit().is_ok());
        assert!(!sig_commit.cancel(true));
        sig_commit.finish_commit();
        assert!(!sig_commit.cancel(true));
    }

    #[test]
    fn resolves_mirror_urls_and_validates_proxy_settings() {
        let spec = &preset_model_catalog()[0];

        let official_urls = resolve_model_download_urls(
            spec,
            &ModelDownloadNetworkConfig {
                model_mirror: ModelMirrorMode::Official,
                ..Default::default()
            },
        )
        .expect("official urls");
        assert!(official_urls.ends_with(&[spec.download_url.to_owned(), spec.mirror_url.to_owned()]));

        let mirror_urls = resolve_model_download_urls(
            spec,
            &ModelDownloadNetworkConfig {
                model_mirror: ModelMirrorMode::HfMirror,
                ..Default::default()
            },
        )
        .expect("hf_mirror urls");
        assert_eq!(mirror_urls, vec![spec.mirror_url, spec.download_url]);

        let custom_urls = resolve_model_download_urls(
            spec,
            &ModelDownloadNetworkConfig {
                model_mirror: ModelMirrorMode::Custom,
                custom_mirror_url: Some("https://mirror.example.org/hf/".to_string()),
                ..Default::default()
            },
        )
        .expect("custom urls");
        assert_eq!(
            custom_urls,
            vec![
                "https://mirror.example.org/hf/kotoba-tech/kotoba-whisper-v2.0-ggml/resolve/main/ggml-kotoba-whisper-v2.0-q5_0.bin"
            ]
        );

        let custom_query_urls = resolve_model_download_urls(
            spec,
            &ModelDownloadNetworkConfig {
                model_mirror: ModelMirrorMode::Custom,
                custom_mirror_url: Some("https://mirror.example.org/hf?token=abc".to_string()),
                ..Default::default()
            },
        )
        .expect("custom query urls");
        assert_eq!(
            custom_query_urls,
            vec![
                "https://mirror.example.org/hf/kotoba-tech/kotoba-whisper-v2.0-ggml/resolve/main/ggml-kotoba-whisper-v2.0-q5_0.bin?token=abc"
            ]
        );

        assert!(rewrite_hf_url(spec.download_url, "https://mirror.example.org/hf#frag").is_err());
        assert!(rewrite_hf_url(spec.download_url, "http:///missing-host").is_err());

        let bad_proxy_err = normalize_proxy_url("http://user:supersecret@:badport")
            .unwrap_err()
            .to_string();
        assert!(
            !bad_proxy_err.contains("supersecret"),
            "proxy error message must not echo raw credentials"
        );
        assert_eq!(
            sanitize_url_for_log("https://user:secret@mirror.example.org:8443/path?token=xyz"),
            "https://mirror.example.org:8443"
        );

        assert!(resolve_model_download_urls(
            spec,
            &ModelDownloadNetworkConfig {
                model_mirror: ModelMirrorMode::Custom,
                custom_mirror_url: Some("ftp://bad.example.com".to_string()),
                ..Default::default()
            }
        )
        .is_err());

        assert_eq!(
            normalize_proxy_url("127.0.0.1:7890").unwrap(),
            "http://127.0.0.1:7890"
        );
        assert_eq!(
            normalize_proxy_url("socks5://127.0.0.1:10808").unwrap(),
            "socks5://127.0.0.1:10808"
        );
        assert!(normalize_proxy_url("ftp://127.0.0.1:21").is_err());
        assert!(build_download_client(&ModelDownloadNetworkConfig {
            proxy_mode: ProxyMode::None,
            ..Default::default()
        })
        .is_ok());
        assert!(build_download_client(&ModelDownloadNetworkConfig {
            proxy_mode: ProxyMode::Custom,
            custom_proxy_url: Some("socks5h://127.0.0.1:10808".to_string()),
            ..Default::default()
        })
        .is_ok());
    }
}
