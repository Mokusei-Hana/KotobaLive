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
}

const GGML_MAGIC: [u8; 4] = *b"lmgg";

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

fn read_part_meta(part_path: &Path) -> Option<PartResumeMeta> {
    let content = fs::read_to_string(part_meta_path(part_path)).ok()?;
    serde_json::from_str(&content).ok()
}

fn write_part_meta(part_path: &Path, meta: &PartResumeMeta) {
    if let Ok(bytes) = serde_json::to_vec(meta) {
        let _ = fs::write(part_meta_path(part_path), bytes);
    }
}

fn remove_part_meta(part_path: &Path) {
    let _ = fs::remove_file(part_meta_path(part_path));
}

fn extract_strong_etag(headers: &reqwest::header::HeaderMap) -> Option<String> {
    let raw = headers.get(ETAG)?.to_str().ok()?.trim();
    if raw.is_empty() || raw.starts_with("W/") || raw.starts_with("w/") {
        return None;
    }
    Some(raw.to_string())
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
    Finalized,
    Deleting,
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

    /// Transitions `Running -> Cancelled` atomically. Returns `false` if already finalized
    /// or already cancelled so `cancel_download` can never return `true` for a completed file.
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

    /// Atomically checks cancellation and publishes `part_path -> final_path` under the
    /// same lock used by `cancel()`, eliminating cancel-vs-rename races during `Verifying`.
    /// Uses direct same-volume rename (no pre-delete) so an existing working model is preserved
    /// if the rename fails or the process terminates mid-operation.
    fn commit_file(&self, part_path: &Path, final_path: &Path) -> Result<(), DownloadAttemptError> {
        let mut guard = self
            .phase
            .lock()
            .map_err(|_| DownloadAttemptError::Failed("download state lock poisoned".to_string()))?;
        if matches!(*guard, DownloadPhase::Cancelled { .. }) {
            return Err(DownloadAttemptError::Cancelled);
        }
        fs::rename(part_path, final_path)
            .map_err(|e| DownloadAttemptError::Failed(e.to_string()))?;
        remove_part_meta(part_path);
        *guard = DownloadPhase::Finalized;
        Ok(())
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

        let resolved_urls = resolve_model_download_urls(spec, network)?;
        let url_refs: Vec<&str> = resolved_urls.iter().map(String::as_str).collect();
        let client = build_download_client(network)?;

        self.download_from_urls_with_client(
            &client,
            spec.id,
            spec.file_name,
            spec.expected_size_bytes,
            &url_refs,
            true,
            on_progress,
        )
        .await?;

        self.list_models()?
            .into_iter()
            .find(|m| m.id == spec.id)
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
        self.download_from_urls_with_client(
            &self.client,
            model_id,
            file_name,
            expected_size_bytes,
            urls,
            false,
            on_progress,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn download_from_urls_with_client<F>(
        &self,
        client: &reqwest::Client,
        model_id: &str,
        file_name: &str,
        expected_size_bytes: u64,
        urls: &[&str],
        verify_ggml_magic: bool,
        on_progress: F,
    ) -> AppResult<PathBuf>
    where
        F: Fn(ModelDownloadProgressEvent) + Send + Sync + 'static,
    {
        if urls.is_empty() {
            return Err(AppError::InvalidInput("no download URL provided".to_string()));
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

        fs::create_dir_all(&self.models_dir)?;
        let final_path = self.models_dir.join(file_name);
        let part_path = self.models_dir.join(format!("{file_name}.part"));

        let existing_part = fs::metadata(&part_path)
            .ok()
            .filter(|m| m.is_file())
            .map(|m| m.len())
            .unwrap_or(0);

        on_progress(ModelDownloadProgressEvent {
            model_id: model_id.to_string(),
            downloaded_bytes: existing_part,
            total_bytes: expected_size_bytes,
            status: ModelDownloadStatus::Starting,
            error: None,
        });

        let mut last_error: Option<String> = None;

        for (idx, &url) in urls.iter().enumerate() {
            if cancel_signal.is_cancelled() {
                if cancel_signal.should_remove_part_on_cancel() {
                    let _ = fs::remove_file(&part_path);
                    remove_part_meta(&part_path);
                }
                let remaining_bytes = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
                on_progress(ModelDownloadProgressEvent {
                    model_id: model_id.to_string(),
                    downloaded_bytes: remaining_bytes,
                    total_bytes: expected_size_bytes,
                    status: ModelDownloadStatus::Cancelled,
                    error: None,
                });
                return Err(AppError::Asr(format!("模型 '{model_id}' 下载已取消")));
            }

            let attempt = self
                .stream_single_url(
                    client,
                    model_id,
                    url,
                    &part_path,
                    &final_path,
                    expected_size_bytes,
                    verify_ggml_magic,
                    &cancel_signal,
                    &on_progress,
                )
                .await;

            match attempt {
                Ok(path) => {
                    info!(model_id, url, path = %path.display(), "Model download completed");
                    return Ok(path);
                }
                Err(DownloadAttemptError::Cancelled) => {
                    if cancel_signal.should_remove_part_on_cancel() {
                        let _ = fs::remove_file(&part_path);
                        remove_part_meta(&part_path);
                    }
                    let remaining_bytes = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
                    on_progress(ModelDownloadProgressEvent {
                        model_id: model_id.to_string(),
                        downloaded_bytes: remaining_bytes,
                        total_bytes: expected_size_bytes,
                        status: ModelDownloadStatus::Cancelled,
                        error: None,
                    });
                    return Err(AppError::Asr(format!("模型 '{model_id}' 下载已取消")));
                }
                Err(DownloadAttemptError::Failed(msg)) => {
                    warn!(
                        model_id,
                        url,
                        attempt = idx + 1,
                        total_urls = urls.len(),
                        error = %msg,
                        "Model download attempt failed"
                    );
                    last_error = Some(msg);
                }
            }
        }

        let err_msg = last_error.unwrap_or_else(|| "unknown download error".to_string());
        let downloaded_now = fs::metadata(&part_path).map(|m| m.len()).unwrap_or(0);
        on_progress(ModelDownloadProgressEvent {
            model_id: model_id.to_string(),
            downloaded_bytes: downloaded_now,
            total_bytes: expected_size_bytes,
            status: ModelDownloadStatus::Failed,
            error: Some(err_msg.clone()),
        });
        Err(AppError::Asr(format!(
            "下载模型 '{model_id}' 失败: {err_msg}"
        )))
    }

    #[allow(clippy::too_many_arguments)]
    async fn stream_single_url<F>(
        &self,
        client: &reqwest::Client,
        model_id: &str,
        url: &str,
        part_path: &Path,
        final_path: &Path,
        expected_size_bytes: u64,
        verify_ggml_magic: bool,
        cancel_signal: &CancelSignal,
        on_progress: &F,
    ) -> Result<PathBuf, DownloadAttemptError>
    where
        F: Fn(ModelDownloadProgressEvent) + Send + Sync,
    {
        // Allow one automatic reset-and-retry if a stale `.part` triggers HTTP 416 or bad Content-Range.
        let mut allow_range = true;

        loop {
            let mut cancel_rx = cancel_signal.subscribe();
            if cancel_signal.is_cancelled() {
                return Err(DownloadAttemptError::Cancelled);
            }

            let part_meta = read_part_meta(part_path);
            let mut existing_bytes = if allow_range {
                fs::metadata(part_path)
                    .ok()
                    .filter(|m| m.is_file())
                    .map(|m| m.len())
                    .unwrap_or(0)
            } else {
                0
            };

            // When switching mirror/URL without a strong ETag validator, reset `.part` so
            // incompatible byte streams across floating `/resolve/main/` mirrors are never stitched.
            let mut resume_etag: Option<String> = None;
            if existing_bytes > 0 {
                if let Some(ref meta) = part_meta {
                    if meta.url != url && meta.etag.is_none() {
                        warn!(
                            model_id,
                            prev_url = %meta.url,
                            next_url = url,
                            "Download URL switched without strong ETag; restarting from byte 0"
                        );
                        let _ = fs::remove_file(part_path);
                        remove_part_meta(part_path);
                        existing_bytes = 0;
                    } else {
                        resume_etag = meta.etag.clone();
                    }
                }
            }

            let resume_offset = if expected_size_bytes > 0 && existing_bytes >= expected_size_bytes
            {
                0
            } else {
                existing_bytes
            };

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
                res = req.send() => res.map_err(|e| DownloadAttemptError::Failed(e.to_string()))?,
            };

            let status = response.status();
            if status == reqwest::StatusCode::RANGE_NOT_SATISFIABLE && resume_offset > 0 {
                warn!(
                    model_id,
                    resume_offset,
                    "Server returned 416 Range Not Satisfiable; clearing stale .part and restarting full download"
                );
                let _ = fs::remove_file(part_path);
                remove_part_meta(part_path);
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
            let (is_partial, mut downloaded, total_bytes) =
                if status == reqwest::StatusCode::PARTIAL_CONTENT {
                    let parsed_range = response
                        .headers()
                        .get(CONTENT_RANGE)
                        .and_then(|v| v.to_str().ok())
                        .and_then(parse_content_range);
                    match parsed_range {
                        Some((start, _end, authoritative_total)) if start == resume_offset => {
                            (resume_offset > 0, resume_offset, authoritative_total)
                        }
                        _ if allow_range && resume_offset > 0 => {
                            warn!(
                                model_id,
                                resume_offset,
                                "HTTP 206 missing or mismatched Content-Range; restarting full download"
                            );
                            let _ = fs::remove_file(part_path);
                            remove_part_meta(part_path);
                            allow_range = false;
                            continue;
                        }
                        _ => {
                            return Err(DownloadAttemptError::Failed(
                                "HTTP 206 响应缺少合法 Content-Range 或起始偏移不匹配".to_string(),
                            ));
                        }
                    }
                } else {
                    let total = response.content_length().unwrap_or(expected_size_bytes);
                    (false, 0, total)
                };

            write_part_meta(
                part_path,
                &PartResumeMeta {
                    url: url.to_string(),
                    etag: response_etag.or(resume_etag),
                },
            );

            let mut file = if is_partial {
                tokio::fs::OpenOptions::new()
                    .create(true)
                    .append(true)
                    .open(part_path)
                    .await
                    .map_err(|e| DownloadAttemptError::Failed(e.to_string()))?
            } else {
                tokio::fs::File::create(part_path)
                    .await
                    .map_err(|e| DownloadAttemptError::Failed(e.to_string()))?
            };

            let mut response = response;
            let mut last_emit = Instant::now();
            let mut last_emit_bytes = downloaded;

            on_progress(ModelDownloadProgressEvent {
                model_id: model_id.to_string(),
                downloaded_bytes: downloaded,
                total_bytes,
                status: ModelDownloadStatus::Downloading,
                error: None,
            });

            loop {
                if cancel_signal.is_cancelled() {
                    drop(file);
                    return Err(DownloadAttemptError::Cancelled);
                }

                let next_chunk = tokio::select! {
                    biased;
                    _ = wait_cancelled(&mut cancel_rx) => {
                        drop(file);
                        return Err(DownloadAttemptError::Cancelled);
                    }
                    chunk = response.chunk() => chunk.map_err(|e| DownloadAttemptError::Failed(e.to_string()))?,
                };

                let Some(bytes) = next_chunk else {
                    break;
                };

                file.write_all(&bytes)
                    .await
                    .map_err(|e| DownloadAttemptError::Failed(e.to_string()))?;
                downloaded += bytes.len() as u64;

                if last_emit.elapsed() >= Duration::from_millis(PROGRESS_THROTTLE_MS)
                    || downloaded.saturating_sub(last_emit_bytes) >= PROGRESS_THROTTLE_BYTES
                {
                    last_emit = Instant::now();
                    last_emit_bytes = downloaded;
                    on_progress(ModelDownloadProgressEvent {
                        model_id: model_id.to_string(),
                        downloaded_bytes: downloaded,
                        total_bytes,
                        status: ModelDownloadStatus::Downloading,
                        error: None,
                    });
                }
            }

            if cancel_signal.is_cancelled() {
                drop(file);
                return Err(DownloadAttemptError::Cancelled);
            }

            on_progress(ModelDownloadProgressEvent {
                model_id: model_id.to_string(),
                downloaded_bytes: downloaded,
                total_bytes,
                status: ModelDownloadStatus::Verifying,
                error: None,
            });

            file.flush()
                .await
                .map_err(|e| DownloadAttemptError::Failed(e.to_string()))?;
            file.sync_all()
                .await
                .map_err(|e| DownloadAttemptError::Failed(e.to_string()))?;
            drop(file);

            if downloaded == 0 || (total_bytes > 0 && downloaded != total_bytes) {
                return Err(DownloadAttemptError::Failed(format!(
                    "下载文件不完整（已写入 {downloaded} / 预期 {total_bytes} 字节）"
                )));
            }

            if verify_ggml_magic {
                let valid = has_valid_ggml_magic(part_path)
                    .map_err(|e| DownloadAttemptError::Failed(e.to_string()))?;
                if !valid {
                    let _ = fs::remove_file(part_path);
                    remove_part_meta(part_path);
                    return Err(DownloadAttemptError::Failed(
                        "下载内容不是有效的 Whisper GGML 模型文件（文件头校验失败），已清理临时文件"
                            .to_string(),
                    ));
                }
            }

            // Atomically check cancellation and rename `.part -> .bin`.
            cancel_signal.commit_file(part_path, final_path)?;

            on_progress(ModelDownloadProgressEvent {
                model_id: model_id.to_string(),
                downloaded_bytes: downloaded,
                total_bytes: total_bytes.max(downloaded),
                status: ModelDownloadStatus::Completed,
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

enum DownloadAttemptError {
    Cancelled,
    Failed(String),
}

pub fn rewrite_hf_url(official_url: &str, mirror_base: &str) -> AppResult<String> {
    let trimmed_base = mirror_base.trim().trim_end_matches('/');
    if trimmed_base.is_empty() {
        return Err(AppError::InvalidInput("自定义镜像地址不能为空".to_string()));
    }
    let parsed = url::Url::parse(trimmed_base).map_err(|err| {
        AppError::InvalidInput(format!("自定义镜像地址无效（{trimmed_base}）: {err}"))
    })?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(AppError::InvalidInput(
            "自定义镜像地址必须以 http:// 或 https:// 开头".to_string(),
        ));
    }

    let suffix = official_url
        .strip_prefix(HF_OFFICIAL_ORIGIN)
        .or_else(|| official_url.strip_prefix(HF_MIRROR_ORIGIN))
        .unwrap_or(official_url);
    if suffix.starts_with('/') {
        Ok(format!("{trimmed_base}{suffix}"))
    } else {
        Ok(format!("{trimmed_base}/{suffix}"))
    }
}

pub fn resolve_model_download_urls(
    spec: &PresetModelSpec,
    network: &ModelDownloadNetworkConfig,
) -> AppResult<Vec<String>> {
    match network.model_mirror {
        ModelMirrorMode::Official => Ok(vec![
            spec.download_url.to_string(),
            spec.mirror_url.to_string(),
        ]),
        ModelMirrorMode::HfMirror => Ok(vec![
            spec.mirror_url.to_string(),
            spec.download_url.to_string(),
        ]),
        ModelMirrorMode::Custom => {
            let custom_base = network
                .custom_mirror_url
                .as_deref()
                .unwrap_or("")
                .trim();
            let rewritten = rewrite_hf_url(spec.download_url, custom_base)?;
            Ok(vec![rewritten])
        }
    }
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
        .map_err(|err| AppError::InvalidInput(format!("代理地址格式无效（{trimmed}）: {err}")))?;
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
            let proxy = reqwest::Proxy::all(&proxy_url)
                .map_err(|err| AppError::InvalidInput(format!("无效代理配置: {err}")))?;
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

        // 1. Truncated HTTP 206 (Content-Range declares 1000 total, server only sends 100..299)
        let part_path = mgr.models_dir().join("trunc.bin.part");
        fs::write(&part_path, vec![0xAAu8; 100]).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let header = "HTTP/1.1 206 Partial Content\r\nContent-Range: bytes 100-299/1000\r\nContent-Length: 200\r\nConnection: close\r\n\r\n";
                let _ = stream.write_all(header.as_bytes());
                let _ = stream.write_all(&[0xBBu8; 200]);
            }
        });

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let url = format!("http://{addr}/trunc.bin");
        let trunc_res = rt.block_on(mgr.download_from_urls("trunc", "trunc.bin", 1000, &[&url], |_| {}));
        server.join().unwrap();
        assert!(
            trunc_res.is_err(),
            "truncated 206 response must not be committed as Completed"
        );
        assert!(!mgr.models_dir().join("trunc.bin").exists());

        // 2. HTTP 416 on stale `.part` automatically deletes `.part` and retries full GET
        let stale_part = mgr.models_dir().join("recover.bin.part");
        fs::write(&stale_part, vec![0xFFu8; 500]).unwrap();

        let listener2 = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr2 = listener2.local_addr().unwrap();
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
                    b"HTTP/1.1 200 OK\r\nContent-Length: 256\r\nConnection: close\r\n\r\n",
                );
                let _ = s2.write_all(&[0x42u8; 256]);
            }
        });

        let url2 = format!("http://{addr2}/recover.bin");
        let ok_path = rt
            .block_on(mgr.download_from_urls("recover", "recover.bin", 1000, &[&url2], |_| {}))
            .expect("416 should reset .part and succeed");
        drop(rt);
        server2.join().unwrap();
        assert_eq!(fs::metadata(&ok_path).unwrap().len(), 256);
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
        assert_eq!(official_urls, vec![spec.download_url, spec.mirror_url]);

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
