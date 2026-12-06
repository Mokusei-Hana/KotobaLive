use std::path::PathBuf;
use std::sync::{Arc, RwLock};

use tokio::sync::{mpsc, watch, Mutex as AsyncMutex};
use tracing::{info, warn};

use crate::asr::backend::{
    backend_to_str, parse_backend_preference, resolve_backend, ActiveBackendInfo, BackendProbe,
};
use crate::asr::cloud_common::{
    parse_asr_provider_kind, AsrConnectionState, AsrConnectionStatusEvent, ConnectionTestResult,
};
use crate::asr::deepgram::{
    test_deepgram_connection, DeepgramConfig, DeepgramProvider, MAX_DEEPGRAM_KEYTERMS,
};
use crate::asr::local_whisper::{LocalWhisperConfig, LocalWhisperProvider};
use crate::asr::models::{LocalModelInfo, ModelManager};
use crate::asr::openai_compat::{
    test_openai_compat_connection, OpenAiCompatConfig, OpenAiCompatProvider,
};
use crate::asr::{AsrEventSink, AsrOutput, AsrProvider};
use crate::audio::{AudioCapture, PcmSubscription};
use crate::config::{AppConfig, AsrProviderKind, ConfigStore, LocalComputeBackend};
use crate::error::{AppError, AppResult};
use crate::glossary::GlossaryStore;

const WHISPER_GLOSSARY_CHAR_BUDGET: usize = 180;
const ASR_OUTPUT_CHANNEL_CAP: usize = 64;

struct ActiveAsrSession {
    kind: AsrProviderKind,
    provider: Box<dyn AsrProvider>,
    downstream_tx: Option<mpsc::Sender<AsrOutput>>,
    forward_stop_tx: watch::Sender<bool>,
    forward_task: tokio::task::JoinHandle<()>,
}

/// Backward-compatible alias for `T04` callers importing `AsrService`.
pub type AsrService = AsrManager;

/// Unified ASR engine manager coordinating local Whisper (`T04`) and cloud providers
/// (Deepgram Nova-3 / OpenAI-Compatible `T05`), hot provider switching, glossary updates,
/// and cloud connectivity tests.
pub struct AsrManager {
    models: ModelManager,
    config: Arc<ConfigStore>,
    event_sink: Arc<dyn AsrEventSink>,
    backend_info: RwLock<ActiveBackendInfo>,
    /// Tracks the actual backend of a currently running Whisper session so `select_backend`
    /// never overwrites `active`/`device_name` with an unapplied preference mid-session.
    running_backend: RwLock<Option<ActiveBackendInfo>>,
    /// Shared with active Local Whisper and OpenAI-Compatible providers so glossary edits
    /// take effect immediately on the next segment without restarting audio capture.
    latest_glossary_prompt: Arc<RwLock<String>>,
    /// Shared with active Deepgram provider for `keyterm` injection and mid-stream updates.
    latest_asr_keyterms: Arc<RwLock<Vec<String>>>,
    /// Serializes `start` / `stop` / `switch_provider` transitions so concurrent IPC calls
    /// never race across async model loading/WebSocket handshakes or leak sessions.
    lifecycle_lock: AsyncMutex<()>,
    active_session: AsyncMutex<Option<ActiveAsrSession>>,
}

impl AsrManager {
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
            latest_asr_keyterms: Arc::new(RwLock::new(Vec::new())),
            lifecycle_lock: AsyncMutex::new(()),
            active_session: AsyncMutex::new(None),
        })
    }

    pub fn list_local_models(&self) -> AppResult<Vec<LocalModelInfo>> {
        self.models.list_models()
    }

    pub async fn download_model(&self, model_id: &str) -> AppResult<LocalModelInfo> {
        let network = self
            .config
            .get()
            .map(|c| c.download_network_config())
            .unwrap_or_default();
        let sink = Arc::clone(&self.event_sink);
        self.models
            .download_model_with_network(model_id, &network, move |ev| {
                sink.on_model_download_progress(ev);
            })
            .await
    }

    pub fn cancel_download(&self, model_id: &str) -> AppResult<bool> {
        self.models.cancel_download(model_id)
    }

    pub fn cancel_download_with_options(
        &self,
        model_id: &str,
        keep_partial: bool,
    ) -> AppResult<bool> {
        self.models
            .cancel_download_with_options(model_id, keep_partial)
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

    pub async fn active_provider(&self) -> Option<AsrProviderKind> {
        self.active_session.lock().await.as_ref().map(|s| s.kind)
    }

    pub fn select_backend(&self, preference_str: &str) -> AppResult<(ActiveBackendInfo, AppConfig)> {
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

    /// Starts ASR using the explicitly overridden provider, or falls back to the active
    /// `ScenePreset.asr_provider_override`, or finally global `AppConfig.asr.provider`.
    pub async fn start(
        &self,
        pcm_rx: PcmSubscription,
        glossary: &GlossaryStore,
        provider_override: Option<AsrProviderKind>,
        model_id_override: Option<String>,
        downstream_tx: Option<mpsc::Sender<AsrOutput>>,
    ) -> AppResult<AsrProviderKind> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        let cfg = self.config.get()?;
        let effective_provider = provider_override
            .or_else(|| {
                cfg.scene_presets
                    .iter()
                    .find(|p| p.id == cfg.active_scene_preset_id)
                    .and_then(|p| p.asr_provider_override)
            })
            .unwrap_or(cfg.asr.provider);

        self.start_locked(
            &cfg,
            effective_provider,
            pcm_rx,
            glossary,
            model_id_override,
            downstream_tx,
        )
        .await?;
        Ok(effective_provider)
    }

    /// Backward-compatible T04 helper explicitly starting the local Whisper pipeline.
    pub async fn start_local(
        &self,
        pcm_rx: PcmSubscription,
        glossary: &GlossaryStore,
        model_id_override: Option<String>,
        downstream_tx: Option<mpsc::Sender<AsrOutput>>,
    ) -> AppResult<ActiveBackendInfo> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        let cfg = self.config.get()?;
        self.start_locked(
            &cfg,
            AsrProviderKind::LocalWhisper,
            pcm_rx,
            glossary,
            model_id_override,
            downstream_tx,
        )
        .await?;
        Ok(self.get_backend_info())
    }

    /// Cleanly stops any currently running ASR provider (local Whisper, Deepgram, or OpenAI-Compat).
    pub async fn stop(&self) -> AppResult<()> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        self.stop_locked().await
    }

    /// Backward-compatible alias for `stop()`.
    pub async fn stop_local(&self) -> AppResult<()> {
        self.stop().await
    }

    /// Persists the selected ASR provider in `AppConfig` and, if an ASR session is currently
    /// running, hot-switches to the new provider while cleanly tearing down the previous
    /// WebSocket / worker threads and audio subscription.
    pub async fn switch_provider(
        &self,
        provider_str: &str,
        audio: &dyn AudioCapture,
        glossary: &GlossaryStore,
    ) -> AppResult<(AsrProviderKind, AppConfig)> {
        let target = parse_asr_provider_kind(provider_str)?;
        let _lifecycle = self.lifecycle_lock.lock().await;

        let mut cfg = self.config.get()?;
        cfg.asr.provider = target;
        let updated_cfg = self.config.update(cfg)?;

        let existing_state = {
            let session = self.active_session.lock().await;
            session.as_ref().map(|s| (s.kind, s.downstream_tx.clone()))
        };

        if let Some((current_kind, downstream_tx)) = existing_state {
            if current_kind != target {
                info!(
                    from = current_kind.as_provider_id(),
                    to = target.as_provider_id(),
                    "Hot-switching active ASR provider"
                );
                self.stop_locked().await?;
                let fresh_pcm_rx = audio.subscribe_pcm();
                self.start_locked(
                    &updated_cfg,
                    target,
                    fresh_pcm_rx,
                    glossary,
                    None,
                    downstream_tx,
                )
                .await?;
            }
        } else {
            info!(
                provider = target.as_provider_id(),
                "Updated configured ASR provider (idle)"
            );
        }

        Ok((target, updated_cfg))
    }

    /// Tests connectivity and credentials for a configured cloud ASR provider
    /// (`"deepgram"` or `"openai_compatible"` / `"openai_compat"`).
    pub async fn test_cloud_connection(
        &self,
        provider_str: &str,
        glossary: &GlossaryStore,
    ) -> AppResult<ConnectionTestResult> {
        let target = parse_asr_provider_kind(provider_str)?;
        let cfg = self.config.get()?;
        let language = resolve_effective_language(&cfg);

        match target {
            AsrProviderKind::Deepgram => {
                let sample_keyterms = if cfg.asr.deepgram.enable_keyterms {
                    glossary
                        .extract_asr_keyterms(MAX_DEEPGRAM_KEYTERMS)
                        .unwrap_or_default()
                } else {
                    Vec::new()
                };
                Ok(test_deepgram_connection(&cfg.asr.deepgram, &language, &sample_keyterms).await)
            }
            AsrProviderKind::OpenaiCompat => {
                Ok(test_openai_compat_connection(&cfg.asr.openai_compat, &language).await)
            }
            AsrProviderKind::LocalWhisper => Err(AppError::InvalidInput(
                "asr_test_cloud_connection only supports cloud providers (deepgram, openai_compatible)"
                    .to_string(),
            )),
        }
    }

    /// Hot-reloads the active glossary entries for both local Whisper / OpenAI-Compatible
    /// prompt consumers and live Deepgram `keyterm` consumers.
    pub async fn refresh_glossary_prompt(&self, glossary: &GlossaryStore) {
        let prompt = match glossary.format_for_whisper_prompt(WHISPER_GLOSSARY_CHAR_BUDGET) {
            Ok(p) => p,
            Err(err) => {
                warn!(error = %err, "Failed to format active glossary for ASR prompt");
                return;
            }
        };

        let keyterms = match glossary.extract_asr_keyterms(MAX_DEEPGRAM_KEYTERMS) {
            Ok(terms) => terms,
            Err(err) => {
                warn!(error = %err, "Failed to extract active glossary keyterms for Deepgram");
                Vec::new()
            }
        };

        if let Ok(mut guard) = self.latest_glossary_prompt.write() {
            *guard = prompt.clone();
        }
        if let Ok(mut guard) = self.latest_asr_keyterms.write() {
            *guard = keyterms;
        }

        // Notify an active provider (e.g. Deepgram Nova-3 live `Configure` frame).
        // Pass full extracted keyterms for Deepgram so it is not truncated by Whisper's 180-char budget.
        let mut session = self.active_session.lock().await;
        if let Some(active) = session.as_mut() {
            let payload = match active.kind {
                AsrProviderKind::Deepgram => self
                    .latest_asr_keyterms
                    .read()
                    .map(|terms| terms.join("\n"))
                    .unwrap_or_default(),
                AsrProviderKind::LocalWhisper | AsrProviderKind::OpenaiCompat => prompt,
            };
            if let Err(err) = active.provider.update_glossary_prompt(payload).await {
                warn!(
                    provider = active.kind.as_provider_id(),
                    error = %err,
                    "Failed to push hot glossary update to active ASR provider"
                );
            }
        }
    }

    pub fn resolve_model_path(&self, model_id: &str) -> AppResult<PathBuf> {
        self.models.resolve_model_path(model_id)
    }

    pub fn models(&self) -> &ModelManager {
        &self.models
    }

    async fn start_locked(
        &self,
        cfg: &AppConfig,
        kind: AsrProviderKind,
        pcm_rx: PcmSubscription,
        glossary: &GlossaryStore,
        model_id_override: Option<String>,
        downstream_tx: Option<mpsc::Sender<AsrOutput>>,
    ) -> AppResult<()> {
        self.stop_locked().await?;

        let language = resolve_effective_language(cfg);
        let initial_glossary_prompt = glossary
            .format_for_whisper_prompt(WHISPER_GLOSSARY_CHAR_BUDGET)
            .unwrap_or_default();
        let initial_keyterms = glossary
            .extract_asr_keyterms(MAX_DEEPGRAM_KEYTERMS)
            .unwrap_or_default();

        if let Ok(mut guard) = self.latest_glossary_prompt.write() {
            *guard = initial_glossary_prompt.clone();
        }
        if let Ok(mut guard) = self.latest_asr_keyterms.write() {
            *guard = initial_keyterms.clone();
        }

        let (out_tx, mut out_rx) = mpsc::channel::<AsrOutput>(ASR_OUTPUT_CHANNEL_CAP);

        let provider: Box<dyn AsrProvider> = match kind {
            AsrProviderKind::LocalWhisper => {
                let model_id = model_id_override
                    .filter(|s| !s.trim().is_empty())
                    .unwrap_or_else(|| cfg.asr.local_model.clone());
                let model_path = match self.models.resolve_model_path(&model_id) {
                    Ok(path) => path,
                    Err(err) => {
                        self.event_sink
                            .on_connection_status(AsrConnectionStatusEvent::new(
                                "local_whisper",
                                AsrConnectionState::Error,
                                Some(err.to_string()),
                            ));
                        return Err(err);
                    }
                };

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

                let mut local =
                    LocalWhisperProvider::new(provider_cfg, Arc::clone(&self.event_sink));
                if let Err(err) = local.start(pcm_rx, out_tx).await {
                    self.event_sink
                        .on_connection_status(AsrConnectionStatusEvent::new(
                            "local_whisper",
                            AsrConnectionState::Error,
                            Some(err.to_string()),
                        ));
                    return Err(err);
                }

                let active_info = local.active_backend_info();
                if let Ok(mut guard) = self.running_backend.write() {
                    *guard = Some(active_info.clone());
                }
                if let Ok(mut guard) = self.backend_info.write() {
                    *guard = active_info;
                }
                self.event_sink
                    .on_connection_status(AsrConnectionStatusEvent::new(
                        "local_whisper",
                        AsrConnectionState::Connected,
                        None,
                    ));

                Box::new(local)
            }
            AsrProviderKind::Deepgram => {
                let mut dg_cfg = DeepgramConfig::from_endpoint(cfg.asr.deepgram.clone(), language);
                dg_cfg.initial_keyterms = initial_keyterms;
                dg_cfg.shared_keyterms = Some(Arc::clone(&self.latest_asr_keyterms));

                let mut deepgram = DeepgramProvider::new(dg_cfg, Arc::clone(&self.event_sink));
                deepgram.start(pcm_rx, out_tx).await?;
                Box::new(deepgram)
            }
            AsrProviderKind::OpenaiCompat => {
                let mut oa_cfg = OpenAiCompatConfig::from_endpoint(
                    cfg.asr.openai_compat.clone(),
                    language,
                    cfg.asr.vad.clone(),
                );
                oa_cfg.initial_glossary_prompt = initial_glossary_prompt;
                oa_cfg.shared_glossary_prompt = Some(Arc::clone(&self.latest_glossary_prompt));

                let mut openai = OpenAiCompatProvider::new(oa_cfg, Arc::clone(&self.event_sink));
                openai.start(pcm_rx, out_tx).await?;
                Box::new(openai)
            }
        };

        let (forward_stop_tx, mut forward_stop_rx) = watch::channel(false);
        let sink = Arc::clone(&self.event_sink);
        let forward_downstream = downstream_tx.clone();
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
                if let Some(tx) = forward_downstream.as_ref() {
                    sink.on_output_with_audio(output.clone());
                    let send_ok = tokio::select! {
                        biased;
                        _ = forward_stop_rx.wait_for(|&stopped| stopped) => false,
                        res = tx.send(output) => res.is_ok(),
                    };
                    if !send_ok {
                        break;
                    }
                } else {
                    sink.on_output_with_audio(output);
                }
            }
        });

        let mut session = self.active_session.lock().await;
        *session = Some(ActiveAsrSession {
            kind,
            provider,
            downstream_tx,
            forward_stop_tx,
            forward_task,
        });

        Ok(())
    }

    async fn stop_locked(&self) -> AppResult<()> {
        let existing = {
            let mut session = self.active_session.lock().await;
            session.take()
        };

        if let Some(mut active) = existing {
            let kind = active.kind;
            // Stop the provider first so any final CloseStream flush can still travel cleanly
            // before we tear down the forwarding loop.
            let stop_res = active.provider.stop().await;
            let _ = active.forward_stop_tx.send(true);
            let _ = active.forward_task.await;

            if kind == AsrProviderKind::LocalWhisper {
                self.event_sink
                    .on_connection_status(AsrConnectionStatusEvent::new(
                        "local_whisper",
                        AsrConnectionState::Stopped,
                        None,
                    ));
            }
            stop_res?;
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
}

fn resolve_effective_language(cfg: &AppConfig) -> String {
    let active_preset = cfg
        .scene_presets
        .iter()
        .find(|p| p.id == cfg.active_scene_preset_id);
    active_preset
        .and_then(|p| p.source_language_override.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| cfg.asr.language.clone())
}

impl Drop for AsrManager {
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
fn _assert_manager_send_sync() {
    fn assert_impl<T: Send + Sync>() {}
    assert_impl::<AsrManager>();
    let _ = AppError::Asr(String::new());
}
