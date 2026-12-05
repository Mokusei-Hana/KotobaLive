use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use tokio::sync::{mpsc, watch, Mutex as AsyncMutex};
use tracing::{info, warn};

use crate::asr::backend::{
    backend_to_str, parse_backend_preference, resolve_backend, ActiveBackendInfo, BackendProbe,
};
use crate::asr::local_whisper::{LocalWhisperConfig, LocalWhisperProvider};
use crate::asr::models::{LocalModelInfo, ModelManager};
use crate::asr::{AsrEventSink, AsrOutput, AsrOutputEvent, AsrProvider};
use crate::audio::PcmSubscription;
use crate::config::{ConfigStore, LocalComputeBackend};
use crate::error::{AppError, AppResult};
use crate::glossary::GlossaryStore;

const WHISPER_GLOSSARY_CHAR_BUDGET: usize = 180;
const ASR_OUTPUT_CHANNEL_CAP: usize = 64;

struct ActiveAsrSession {
    provider: LocalWhisperProvider,
    forward_stop_tx: watch::Sender<bool>,
    forward_task: tokio::task::JoinHandle<()>,
}

/// Coordinates local Whisper model management, backend preference/probing,
/// live ASR pipeline lifecycle, and hot glossary prompt updates.
pub struct AsrService {
    models: ModelManager,
    config: Arc<ConfigStore>,
    event_sink: Arc<dyn AsrEventSink>,
    backend_info: RwLock<ActiveBackendInfo>,
    /// Tracks the actual backend of a currently running Whisper session so `select_backend`
    /// never overwrites `active`/`device_name` with an unapplied preference mid-session.
    running_backend: RwLock<Option<ActiveBackendInfo>>,
    /// Shared with the active `LocalWhisperProvider` so glossary edits during model load or
    /// mid-session take effect immediately without losing updates.
    latest_glossary_prompt: Arc<RwLock<String>>,
    /// Serializes `start_local` / `stop_local` transitions so concurrent IPC calls cannot
    /// race across async model loading or orphan a provider session.
    lifecycle_lock: AsyncMutex<()>,
    active_session: AsyncMutex<Option<ActiveAsrSession>>,
}

impl AsrService {
    pub fn new(
        models_dir: PathBuf,
        config: Arc<ConfigStore>,
        event_sink: Arc<dyn AsrEventSink>,
    ) -> AppResult<Self> {
        let models = ModelManager::new(models_dir)?;
        let preference = config
            .get()
            .map(|c| c.asr.local_backend)
            .unwrap_or(LocalComputeBackend::Auto);
        let probe = BackendProbe::detect();
        let initial_backend = resolve_backend(preference, &probe).info;

        Ok(Self {
            models,
            config,
            event_sink,
            backend_info: RwLock::new(initial_backend),
            running_backend: RwLock::new(None),
            latest_glossary_prompt: Arc::new(RwLock::new(String::new())),
            lifecycle_lock: AsyncMutex::new(()),
            active_session: AsyncMutex::new(None),
        })
    }

    pub fn list_local_models(&self) -> AppResult<Vec<LocalModelInfo>> {
        self.models.list_models()
    }

    pub async fn download_model(&self, model_id: &str) -> AppResult<LocalModelInfo> {
        let sink = Arc::clone(&self.event_sink);
        self.models
            .download_model(model_id, move |ev| {
                sink.on_model_download_progress(ev);
            })
            .await
    }

    pub fn cancel_download(&self, model_id: &str) -> AppResult<bool> {
        self.models.cancel_download(model_id)
    }

    pub fn delete_model(&self, model_id: &str) -> AppResult<()> {
        self.models.delete_model(model_id)
    }

    pub fn import_local_model(&self, path: &str, name: &str) -> AppResult<LocalModelInfo> {
        self.models.import_local_model(path, name)
    }

    pub fn get_backend_info(&self) -> ActiveBackendInfo {
        self.backend_info
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| ActiveBackendInfo {
                requested: "auto".to_string(),
                active: "cpu".to_string(),
                device_name: "CPU".to_string(),
                fallback_reason: None,
            })
    }

    pub fn select_backend(
        &self,
        preference_str: &str,
    ) -> AppResult<(ActiveBackendInfo, crate::config::AppConfig)> {
        let preference = parse_backend_preference(preference_str)?;
        let mut cfg = self.config.get()?;
        cfg.asr.local_backend = preference;
        let updated_cfg = self.config.update(cfg)?;

        let info = if let Some(live) = self
            .running_backend
            .read()
            .ok()
            .and_then(|g| g.clone())
        {
            // Keep `active` and `device_name` truthful to the running Whisper context until restart.
            let requested = backend_to_str(preference).to_string();
            let fallback_reason = if requested != live.active {
                Some(format!(
                    "已保存后端偏好（{requested}），当前运行会话仍使用 {}，重启本地识别后生效",
                    live.active
                ))
            } else {
                live.fallback_reason.clone()
            };
            ActiveBackendInfo {
                requested,
                active: live.active,
                device_name: live.device_name,
                fallback_reason,
            }
        } else {
            let probe = BackendProbe::detect();
            resolve_backend(preference, &probe).info
        };

        if let Ok(mut guard) = self.backend_info.write() {
            *guard = info.clone();
        }
        self.event_sink.on_backend_status(info.clone());

        info!(
            requested = %info.requested,
            active = %info.active,
            device = %info.device_name,
            fallback = ?info.fallback_reason,
            "Updated local ASR backend preference"
        );

        Ok((info, updated_cfg))
    }

    /// Starts the local Whisper pipeline consuming `pcm_rx` and forwarding outputs to
    /// `AsrEventSink` (and optional Rust-side consumer channel for downstream `T06`/`T11`).
    pub async fn start_local(
        &self,
        pcm_rx: PcmSubscription,
        glossary: &GlossaryStore,
        model_id_override: Option<String>,
        downstream_tx: Option<mpsc::Sender<AsrOutput>>,
    ) -> AppResult<ActiveBackendInfo> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        self.stop_local_locked().await?;

        let cfg = self.config.get()?;
        let model_id = model_id_override
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| cfg.asr.local_model.clone());
        let model_path = self.models.resolve_model_path(&model_id)?;

        let active_preset = cfg
            .scene_presets
            .iter()
            .find(|p| p.id == cfg.active_scene_preset_id);
        let language = active_preset
            .and_then(|p| p.source_language_override.clone())
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| cfg.asr.language.clone());

        let initial_glossary_prompt = glossary
            .format_for_whisper_prompt(WHISPER_GLOSSARY_CHAR_BUDGET)
            .unwrap_or_default();
        if let Ok(mut guard) = self.latest_glossary_prompt.write() {
            *guard = initial_glossary_prompt.clone();
        }

        let provider_cfg = LocalWhisperConfig {
            model_path,
            language,
            backend_preference: cfg.asr.local_backend,
            vad: cfg.asr.vad.clone(),
            partial_interval_ms: 750,
            initial_glossary_prompt,
            shared_glossary_prompt: Some(Arc::clone(&self.latest_glossary_prompt)),
            probe_override: None,
        };

        let mut provider = LocalWhisperProvider::new(provider_cfg, Arc::clone(&self.event_sink));
        let (out_tx, mut out_rx) = mpsc::channel::<AsrOutput>(ASR_OUTPUT_CHANNEL_CAP);
        provider.start(pcm_rx, out_tx).await?;

        let active_info = provider.active_backend_info();
        if let Ok(mut guard) = self.running_backend.write() {
            *guard = Some(active_info.clone());
        }
        if let Ok(mut guard) = self.backend_info.write() {
            *guard = active_info.clone();
        }

        let (forward_stop_tx, mut forward_stop_rx) = watch::channel(false);
        let sink = Arc::clone(&self.event_sink);
        let forward_task = tokio::spawn(async move {
            loop {
                let output = tokio::select! {
                    biased;
                    _ = forward_stop_rx.wait_for(|&stopped| stopped) => break,
                    maybe_output = out_rx.recv() => match maybe_output {
                        Some(output) => output,
                        None => break,
                    },
                };
                sink.on_output(AsrOutputEvent::from(&output));
                if let Some(tx) = downstream_tx.as_ref() {
                    let send_ok = tokio::select! {
                        biased;
                        _ = forward_stop_rx.wait_for(|&stopped| stopped) => false,
                        res = tx.send(output) => res.is_ok(),
                    };
                    if !send_ok {
                        break;
                    }
                }
            }
        });

        let mut session = self.active_session.lock().await;
        *session = Some(ActiveAsrSession {
            provider,
            forward_stop_tx,
            forward_task,
        });

        Ok(active_info)
    }

    pub async fn stop_local(&self) -> AppResult<()> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        self.stop_local_locked().await
    }

    async fn stop_local_locked(&self) -> AppResult<()> {
        let existing = {
            let mut session = self.active_session.lock().await;
            session.take()
        };
        if let Some(mut active) = existing {
            let _ = active.forward_stop_tx.send(true);
            active.provider.stop().await?;
            let _ = active.forward_task.await;
        }
        if let Ok(mut guard) = self.running_backend.write() {
            *guard = None;
        }
        if let Ok(cfg) = self.config.get() {
            let probe = BackendProbe::detect();
            let resolved = resolve_backend(cfg.asr.local_backend, &probe).info;
            if let Ok(mut guard) = self.backend_info.write() {
                *guard = resolved;
            }
        }
        Ok(())
    }

    /// Hot-reloads the active glossary entries into the shared prompt slot so the
    /// next VAD segment immediately receives the updated `initial_prompt` without
    /// restarting audio capture—even if called while a model is still loading.
    pub async fn refresh_glossary_prompt(&self, glossary: &GlossaryStore) {
        let prompt = match glossary.format_for_whisper_prompt(WHISPER_GLOSSARY_CHAR_BUDGET) {
            Ok(p) => p,
            Err(err) => {
                warn!(error = %err, "Failed to format active glossary for Whisper prompt");
                return;
            }
        };

        if let Ok(mut guard) = self.latest_glossary_prompt.write() {
            *guard = prompt;
        }
    }

    pub fn resolve_model_path(&self, model_id: &str) -> AppResult<PathBuf> {
        self.models.resolve_model_path(model_id)
    }

    pub fn models(&self) -> &ModelManager {
        &self.models
    }
}

impl Drop for AsrService {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.active_session.try_lock() {
            if let Some(active) = guard.take() {
                let _ = active.forward_stop_tx.send(true);
                active.forward_task.abort();
                drop(active.provider);
            }
        }
    }
}

#[allow(dead_code)]
fn _assert_service_send_sync() {
    fn assert_impl<T: Send + Sync>() {}
    assert_impl::<AsrService>();
    let _ = AppError::Asr(String::new());
}
