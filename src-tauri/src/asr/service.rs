use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::Duration;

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
const FORWARD_RUNNING: u8 = 0;
const FORWARD_DRAINING: u8 = 1;
const FORWARD_ABORT: u8 = 2;
const FORWARD_DRAIN_TIMEOUT: Duration = Duration::from_secs(2);

struct ActiveAsrSession {
    kind: AsrProviderKind,
    model_id_override: Option<String>,
    provider: Box<dyn AsrProvider>,
    downstream_tx: Option<mpsc::Sender<AsrOutput>>,
    forward_state_tx: watch::Sender<u8>,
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
    /// Serializes updates to `running_backend` and `backend_info` across `select_backend`,
    /// `start_locked`, and `stop_locked` so mid-load preference changes are never clobbered.
    backend_state_lock: Mutex<()>,
    /// Shared with active Local Whisper and OpenAI-Compatible providers so glossary edits
    /// take effect immediately on the next segment without restarting audio capture.
    latest_glossary_prompt: Arc<RwLock<String>>,
    /// Shared with active Deepgram provider for `keyterm` injection and mid-stream updates.
    latest_asr_keyterms: Arc<RwLock<Vec<String>>>,
    /// Monotonic version bumped whenever shared glossary snapshots update under `glossary_lock`.
    glossary_version: AtomicU64,
    /// Serializes glossary snapshot reads, shared state updates, and live provider pushes.
    glossary_lock: AsyncMutex<()>,
    /// Serializes `start` / `stop` / `switch_provider` transitions so concurrent IPC calls
    /// never race across async model loading/WebSocket handshakes or leak sessions.
    lifecycle_lock: AsyncMutex<()>,
    pub(crate) media_model: Arc<AsyncMutex<()>>,
    active_session: AsyncMutex<Option<ActiveAsrSession>>,
}

impl AsrManager {
    pub(crate) fn realtime_busy(&self) -> bool {
        self.lifecycle_lock.try_lock().is_err()
            || self.active_session.try_lock().map_or(true, |s| s.is_some())
    }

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
            backend_state_lock: Mutex::new(()),
            latest_glossary_prompt: Arc::new(RwLock::new(String::new())),
            latest_asr_keyterms: Arc::new(RwLock::new(Vec::new())),
            glossary_version: AtomicU64::new(0),
            glossary_lock: AsyncMutex::new(()),
            lifecycle_lock: AsyncMutex::new(()),
            media_model: Arc::new(AsyncMutex::new(())),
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

    /// Reuse the current audio source and output channel when changing engines mid-session.
    pub async fn apply_backend(
        self: &Arc<Self>,
        preference: String,
        audio: &dyn AudioCapture,
        glossary: &GlossaryStore,
    ) -> AppResult<ActiveBackendInfo> {
        let _lifecycle = self.lifecycle_lock.lock().await;
        let manager = self.clone();
        let (info, cfg) = tokio::task::spawn_blocking(move || manager.select_backend(&preference))
            .await
            .map_err(|err| AppError::Internal(err.to_string()))??;
        let current = self
            .active_session
            .lock()
            .await
            .as_ref()
            .filter(|s| s.kind == AsrProviderKind::LocalWhisper)
            .map(|s| (s.model_id_override.clone(), s.downstream_tx.clone()));
        if let Some((model, downstream)) = current {
            if info.requested != info.active {
                self.start_locked(
                    &cfg,
                    AsrProviderKind::LocalWhisper,
                    audio.subscribe_pcm(),
                    glossary,
                    model,
                    downstream,
                )
                .await?;
            }
        }
        Ok(self.get_backend_info())
    }

    pub fn select_backend(
        &self,
        preference_str: &str,
    ) -> AppResult<(ActiveBackendInfo, AppConfig)> {
        let preference = parse_backend_preference(preference_str)?;
        let updated_cfg = self.config.update_with(|cfg| {
            cfg.asr.local_backend = preference;
        })?;

        let _state_guard = self
            .backend_state_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let latest_pref = self
            .config
            .get()
            .map(|c| c.asr.local_backend)
            .unwrap_or(preference);
        let info = if let Some(live) = self.running_backend.read().ok().and_then(|g| g.clone()) {
            merge_running_backend_with_pref(&live, latest_pref)
        } else {
            let probe = BackendProbe::detect();
            resolve_backend(latest_pref, &probe).info
        };

        if let Ok(mut guard) = self.backend_info.write() {
            *guard = info.clone();
        }
        drop(_state_guard);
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

        let prev_cfg = self.config.get()?;
        let existing_state = {
            let session = self.active_session.lock().await;
            session
                .as_ref()
                .map(|s| (s.kind, s.model_id_override.clone(), s.downstream_tx.clone()))
        };

        if let Some((current_kind, prev_model_override, downstream_tx)) = existing_state {
            if current_kind != target {
                info!(
                    from = current_kind.as_provider_id(),
                    to = target.as_provider_id(),
                    "Hot-switching active ASR provider"
                );
                let mut candidate_cfg = prev_cfg.clone();
                candidate_cfg.asr.provider = target;

                self.stop_locked().await?;
                let fresh_pcm_rx = audio.subscribe_pcm();
                if let Err(err) = self
                    .start_locked(
                        &candidate_cfg,
                        target,
                        fresh_pcm_rx,
                        glossary,
                        None,
                        downstream_tx.clone(),
                    )
                    .await
                {
                    warn!(
                        from = current_kind.as_provider_id(),
                        to = target.as_provider_id(),
                        error = %err,
                        "Hot-switch failed; rolling back to previous ASR provider"
                    );
                    let rollback_pcm_rx = audio.subscribe_pcm();
                    if let Err(rollback_err) = self
                        .start_locked(
                            &prev_cfg,
                            current_kind,
                            rollback_pcm_rx,
                            glossary,
                            prev_model_override,
                            downstream_tx,
                        )
                        .await
                    {
                        warn!(
                            provider = current_kind.as_provider_id(),
                            error = %rollback_err,
                            "Rollback to previous ASR provider also failed"
                        );
                    }
                    return Err(err);
                }
            }
        } else {
            info!(
                provider = target.as_provider_id(),
                "Updated configured ASR provider (idle)"
            );
        }

        let config_store = self.config.clone();
        let updated_cfg = tokio::task::spawn_blocking(move || {
            config_store.update_with(|cfg| {
                cfg.asr.provider = target;
            })
        })
        .await
        .map_err(|err| AppError::Internal(err.to_string()))??;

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
        let _glossary_guard = self.glossary_lock.lock().await;
        let store = glossary.clone();
        let fetched = tokio::task::spawn_blocking(move || {
            let prompt = store.format_for_whisper_prompt(WHISPER_GLOSSARY_CHAR_BUDGET);
            let keyterms = store.extract_asr_keyterms(MAX_DEEPGRAM_KEYTERMS);
            (prompt, keyterms)
        })
        .await;

        let (prompt, keyterms) = match fetched {
            Ok((Ok(p), Ok(terms))) => (p, terms),
            Ok((Ok(p), Err(err))) => {
                warn!(error = %err, "Failed to extract active glossary keyterms for Deepgram");
                (p, Vec::new())
            }
            Ok((Err(err), _)) => {
                warn!(error = %err, "Failed to format active glossary for ASR prompt");
                return;
            }
            Err(err) => {
                warn!(error = %err, "Glossary refresh task panicked");
                return;
            }
        };

        if let Ok(mut guard) = self.latest_glossary_prompt.write() {
            *guard = prompt.clone();
        }
        if let Ok(mut guard) = self.latest_asr_keyterms.write() {
            *guard = keyterms.clone();
        }
        self.glossary_version.fetch_add(1, Ordering::AcqRel);

        // Notify an active provider (e.g. Deepgram Nova-3 live `Configure` frame) under the
        // same serialized glossary lock so older refreshes can never overwrite newer ones.
        let mut session = self.active_session.lock().await;
        if let Some(active) = session.as_mut() {
            let push_res = match active.kind {
                AsrProviderKind::Deepgram => {
                    active.provider.update_glossary_keyterms(keyterms).await
                }
                AsrProviderKind::LocalWhisper | AsrProviderKind::OpenaiCompat => {
                    active.provider.update_glossary_prompt(prompt).await
                }
            };
            if let Err(err) = push_res {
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
        // Holding lifecycle_lock signals the media scheduler to abort and unload.
        let _exclusive = self.media_model.lock().await;
        self.stop_locked().await?;

        let session_started_at_ms = crate::db::now_unix_ms();
        let language = resolve_effective_language(cfg);
        let (initial_glossary_prompt, initial_keyterms, snapshot_version) = {
            let _glossary_guard = self.glossary_lock.lock().await;
            let store = glossary.clone();
            let (prompt, keyterms) = tokio::task::spawn_blocking(move || {
                let prompt = store
                    .format_for_whisper_prompt(WHISPER_GLOSSARY_CHAR_BUDGET)
                    .unwrap_or_default();
                let keyterms = store
                    .extract_asr_keyterms(MAX_DEEPGRAM_KEYTERMS)
                    .unwrap_or_default();
                (prompt, keyterms)
            })
            .await
            .unwrap_or_default();

            if let Ok(mut guard) = self.latest_glossary_prompt.write() {
                *guard = prompt.clone();
            }
            if let Ok(mut guard) = self.latest_asr_keyterms.write() {
                *guard = keyterms.clone();
            }
            let ver = self.glossary_version.fetch_add(1, Ordering::AcqRel) + 1;
            (prompt, keyterms, ver)
        };

        let (out_tx, mut out_rx) = mpsc::channel::<AsrOutput>(ASR_OUTPUT_CHANNEL_CAP);

        let mut provider: Box<dyn AsrProvider> = match kind {
            AsrProviderKind::LocalWhisper => {
                let model_id = model_id_override
                    .as_ref()
                    .filter(|s| !s.trim().is_empty())
                    .cloned()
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
                let published_info = {
                    let _state_guard = self
                        .backend_state_lock
                        .lock()
                        .unwrap_or_else(|e| e.into_inner());
                    if let Ok(mut guard) = self.running_backend.write() {
                        *guard = Some(active_info.clone());
                    }
                    let latest_pref = self
                        .config
                        .get()
                        .map(|c| c.asr.local_backend)
                        .unwrap_or(cfg.asr.local_backend);
                    let merged = if backend_to_str(latest_pref) != active_info.requested {
                        merge_running_backend_with_pref(&active_info, latest_pref)
                    } else {
                        active_info
                    };
                    if let Ok(mut guard) = self.backend_info.write() {
                        *guard = merged.clone();
                    }
                    merged
                };
                self.event_sink.on_backend_status(published_info);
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

        // Bind the recording session before `forward_task` begins draining `out_rx` so
        // `started_at` reflects capture start time and every utterance maps to this session.
        let provider_id = kind.as_provider_id();
        self.event_sink
            .on_session_started(provider_id, session_started_at_ms);

        let (forward_state_tx, mut forward_state_rx) = watch::channel(FORWARD_RUNNING);
        let sink = Arc::clone(&self.event_sink);
        let mut forward_downstream = downstream_tx.clone();
        let forward_task = tokio::spawn(async move {
            loop {
                let output = tokio::select! {
                    biased;
                    _ = forward_state_rx.wait_for(|&state| state == FORWARD_ABORT) => break,
                    maybe_output = out_rx.recv() => match maybe_output {
                        Some(output) => output,
                        None => break,
                    },
                };

                let state = *forward_state_rx.borrow();
                if state == FORWARD_ABORT {
                    break;
                }

                let mut detach_downstream = false;
                let mut abort_loop = false;
                if let Some(tx) = forward_downstream.as_ref() {
                    let sink_clone = Arc::clone(&sink);
                    let sink_output = output.clone();
                    let _ = tokio::task::spawn_blocking(move || {
                        sink_clone.on_output_with_audio(sink_output);
                    })
                    .await;
                    if state == FORWARD_DRAINING {
                        match tx.try_send(output) {
                            Ok(()) => {}
                            Err(mpsc::error::TrySendError::Closed(_)) => {
                                detach_downstream = true;
                            }
                            Err(mpsc::error::TrySendError::Full(_)) => {
                                warn!("Optional ASR downstream full during shutdown drain; detaching downstream");
                                detach_downstream = true;
                            }
                        }
                    } else {
                        let reserve_outcome = tokio::select! {
                            biased;
                            _ = forward_state_rx.wait_for(|&s| s != FORWARD_RUNNING) => None,
                            res = tx.reserve() => Some(res),
                        };
                        match reserve_outcome {
                            Some(Ok(permit)) => {
                                permit.send(output);
                            }
                            Some(Err(_)) => {
                                warn!("Optional ASR downstream receiver closed; continuing event sink forwarding");
                                detach_downstream = true;
                            }
                            None => {
                                let new_state = *forward_state_rx.borrow();
                                if new_state == FORWARD_ABORT {
                                    abort_loop = true;
                                } else if let Err(err) = tx.try_send(output) {
                                    // Transitioned to FORWARD_DRAINING while waiting on downstream backpressure:
                                    // try non-blocking delivery once, then detach if still congested so shutdown never deadlocks.
                                    if matches!(err, mpsc::error::TrySendError::Full(_)) {
                                        warn!("Detaching stalled optional ASR downstream during shutdown");
                                    }
                                    detach_downstream = true;
                                }
                            }
                        }
                    }
                } else {
                    let sink_clone = Arc::clone(&sink);
                    let _ = tokio::task::spawn_blocking(move || {
                        sink_clone.on_output_with_audio(output);
                    })
                    .await;
                }
                if detach_downstream {
                    forward_downstream = None;
                }
                if abort_loop {
                    break;
                }
            }
            sink.on_session_drained(provider_id);
        });

        // Synchronize under `glossary_lock` -> `active_session` (matching `refresh_glossary_prompt`)
        // so any glossary refresh that landed while `provider.start()` was connecting is replayed.
        {
            let _glossary_guard = self.glossary_lock.lock().await;
            if self.glossary_version.load(Ordering::Acquire) != snapshot_version {
                let push_res = match kind {
                    AsrProviderKind::Deepgram => {
                        let latest_terms = self
                            .latest_asr_keyterms
                            .read()
                            .map(|g| g.clone())
                            .unwrap_or_default();
                        provider.update_glossary_keyterms(latest_terms).await
                    }
                    AsrProviderKind::LocalWhisper | AsrProviderKind::OpenaiCompat => {
                        let latest_prompt = self
                            .latest_glossary_prompt
                            .read()
                            .map(|g| g.clone())
                            .unwrap_or_default();
                        provider.update_glossary_prompt(latest_prompt).await
                    }
                };
                if let Err(err) = push_res {
                    warn!(
                        provider = kind.as_provider_id(),
                        error = %err,
                        "Failed to replay concurrent glossary update onto newly started ASR provider"
                    );
                }
            }

            let mut session = self.active_session.lock().await;
            *session = Some(ActiveAsrSession {
                kind,
                model_id_override,
                provider,
                downstream_tx,
                forward_state_tx,
                forward_task,
            });
        }

        Ok(())
    }

    async fn stop_locked(&self) -> AppResult<()> {
        let existing = {
            let mut session = self.active_session.lock().await;
            session.take()
        };

        if let Some(mut active) = existing {
            let kind = active.kind;
            // First switch the forwarder into non-blocking drain mode so a stalled optional
            // `downstream_tx` can never backpressure `out_tx` and deadlock `provider.stop()`,
            // while still draining every trailing `CloseStream` Final into `event_sink`.
            let _ = active.forward_state_tx.send(FORWARD_DRAINING);
            let stop_res = active.provider.stop().await;
            // Drop the provider so its `out_tx` closes and `forward_task` drains `out_rx` naturally.
            drop(active.provider);

            if tokio::time::timeout(FORWARD_DRAIN_TIMEOUT, &mut active.forward_task)
                .await
                .is_err()
            {
                warn!(
                    provider = kind.as_provider_id(),
                    "Timed out draining ASR forward_task during stop; forcing abort"
                );
                let _ = active.forward_state_tx.send(FORWARD_ABORT);
                active.forward_task.abort();
                let _ = active.forward_task.await;
            }

            // Idempotent fallback in case `forward_task` was aborted before running its drain hook.
            self.event_sink.on_session_drained(kind.as_provider_id());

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

        let probe = tokio::task::spawn_blocking(BackendProbe::detect).await.ok();
        let _state_guard = self
            .backend_state_lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        if let Ok(mut guard) = self.running_backend.write() {
            *guard = None;
        }
        if let (Ok(cfg), Some(probe)) = (self.config.get(), probe) {
            let resolved = resolve_backend(cfg.asr.local_backend, &probe).info;
            if let Ok(mut guard) = self.backend_info.write() {
                *guard = resolved;
            }
        }
        Ok(())
    }
}

fn merge_running_backend_with_pref(
    live: &ActiveBackendInfo,
    preference: LocalComputeBackend,
) -> ActiveBackendInfo {
    let requested = backend_to_str(preference).to_string();
    let fallback_reason = if requested == live.requested {
        live.fallback_reason.clone()
    } else if requested == live.active || requested == "auto" {
        None
    } else {
        Some(format!("正在切换至 {requested}，当前会话仍使用 {}", live.active))
    };
    ActiveBackendInfo {
        requested,
        active: live.active.clone(),
        device_name: live.device_name.clone(),
        fallback_reason,
    }
}

pub(crate) fn resolve_effective_language(cfg: &AppConfig) -> String {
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
                let _ = active.forward_state_tx.send(FORWARD_ABORT);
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
