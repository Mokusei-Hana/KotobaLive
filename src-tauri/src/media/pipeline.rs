use super::*;
use crate::asr::{
    backend::BackendProbe,
    local_whisper::{clamp_prompt_for_tokenize, optimal_whisper_threads, Engine},
    service::resolve_effective_language,
    VadRuntimeConfig, VadSegmentEvent, VadSegmenter,
};
use crate::config::{LocalComputeBackend, VadSettings};
use crate::translate::{
    service::{resolve_effective_realtime_config, EffectiveRealtimeConfig},
    ContextTurn, TranslationProvider, TranslationRequest,
};
use std::path::PathBuf;

pub(super) struct Plan {
    pub id: String,
    pub raw: String,
    pub model: PathBuf,
    pub language: String,
    pub backend: LocalComputeBackend,
    vad: VadSettings,
    prompt: String,
    translation: Option<(EffectiveRealtimeConfig, String)>,
}
impl Plan {
    pub fn new(s: &AppState, m: &Media, track: u32, translate: bool) -> AppResult<Self> {
        m.check(track)?;
        let cfg = s.config.get()?;
        let language = resolve_effective_language(&cfg);
        let model = s.asr.resolve_model_path(&cfg.asr.local_model)?;
        let prompt = s.glossary.format_for_whisper_prompt(160)?;
        let raw = source::key(&(
            "media-v1",
            &m.id,
            track,
            source::identity(&model)?,
            &language,
            &cfg.asr.vad,
            &prompt,
        ))?;
        let mut id = raw.clone();
        let translation = if translate {
            let effective = resolve_effective_realtime_config(&cfg);
            let glossary = match &effective.glossary_profile_id {
                Some(pid) => s.glossary.format_profile_for_translation_prompt(pid)?,
                None => None,
            }
            .map_or_else(|| s.glossary.format_for_translation_prompt(), Ok)?;
            let mut profile = effective.profile.clone();
            profile.api_key.clear();
            id = source::key(&(&raw, &effective.target_language, &profile, &glossary))?;
            Some((effective, glossary))
        } else {
            None
        };
        Ok(Self {
            id,
            raw,
            model,
            language,
            backend: cfg.asr.local_backend,
            vad: cfg.asr.vad,
            prompt,
            translation,
        })
    }

    pub async fn translate(
        &self,
        provider: &dyn TranslationProvider,
        lines: &mut [Cue],
        previous: &[Cue],
    ) -> AppResult<()> {
        let Some((cfg, glossary)) = &self.translation else {
            return Ok(());
        };
        let window = cfg
            .profile
            .context_window_sentences
            .min(crate::translate::service::MAX_CONTEXT_WINDOW);
        let mut context = previous.to_vec();
        for line in lines {
            let req = TranslationRequest {
                utterance_id: line.id.clone(),
                text_ja: line.text.clone(),
                target_language: cfg.target_language.clone(),
                context: context[context.len().saturating_sub(window)..]
                    .iter()
                    .map(|x| ContextTurn {
                        text_ja: x.text.clone(),
                        translation: x.translation.clone(),
                    })
                    .collect(),
                glossary_block: glossary.clone(),
            };
            line.translation = Some(
                provider
                    .translate_stream(req, &cfg.profile, Box::new(|_| {}))
                    .await?,
            );
            context.push(line.clone())
        }
        Ok(())
    }
}

// Neighboring blocks independently choose the same quiet 80 ms interval around the boundary.
fn boundary(pcm: &[f32], center: usize) -> usize {
    let from = center.saturating_sub(16000);
    let to = (center + 16000).min(pcm.len());
    if from >= to {
        return pcm.len();
    }
    pcm[from..to]
        .chunks_exact(1280)
        .enumerate()
        .map(|(i, chunk)| {
            let offset = from + i * 1280 + 640;
            let energy = chunk.iter().map(|s| s * s).sum::<f32>();
            (offset, energy, offset.abs_diff(center))
        })
        .min_by(|a, b| a.1.total_cmp(&b.1).then(a.2.cmp(&b.2)))
        .map_or(center.min(pcm.len()), |v| v.0)
}

pub(super) struct Model {
    raw: String,
    engine: Engine,
    threads: i32,
    _lease: tokio::sync::OwnedMutexGuard<()>,
}

pub(super) struct Work {
    pub plan: Plan,
    pub media: Media,
    pub track: u32,
    pub block: u64,
    pub previous: Vec<Cue>,
    pub stop: Arc<AtomicBool>,
}
impl Work {
    pub fn recognize(
        &self,
        asr: &crate::asr::AsrManager,
        model: &mut Option<Model>,
        mut preview: impl FnMut(&Cue),
    ) -> AppResult<Vec<Cue>> {
        let plan = &self.plan;
        let start = self.block * BLOCK;
        let end = (start + BLOCK).min(self.media.duration_ms);
        let base = start.saturating_sub(1000);
        let pcm = self.media.pcm(
            self.track,
            base,
            (end + 1000).min(self.media.duration_ms) - base,
            Some(&self.stop),
        )?;
        let left = if start == 0 { 0 } else { boundary(&pcm, 16000) };
        let right = if end == self.media.duration_ms {
            pcm.len()
        } else {
            boundary(&pcm, ((end - base) * 16) as usize)
        };
        if right <= left {
            return Ok(vec![]);
        }
        let mut vad = VadSegmenter::new(VadRuntimeConfig {
            settings: plan.vad.clone(),
            partial_interval_ms: u32::MAX,
        })?;
        let offset = base + left as u64 / 16;
        let segments = vad.push_samples(&pcm[left..right], offset as i64)?;
        let mut lines = vec![];
        let mut past = self
            .previous
            .last()
            .map(|x| x.text.clone())
            .unwrap_or_default();
        let mut last = offset;
        for seg in segments.into_iter().chain(vad.flush()) {
            let VadSegmentEvent::Final {
                timestamp_ms,
                duration_ms,
                samples,
                ..
            } = seg
            else {
                continue;
            };
            if self.stop.load(Ordering::Acquire) || asr.realtime_busy() {
                self.stop.store(true, Ordering::Release);
                break;
            }
            if model.as_ref().is_some_and(|m| m.raw != plan.raw) {
                *model = None
            }
            if model.is_none() {
                let lease = asr
                    .media_model
                    .clone()
                    .try_lock_owned()
                    .map_err(|_| AppError::Asr("Device busy".into()))?;
                if asr.realtime_busy() {
                    self.stop.store(true, Ordering::Release);
                    break;
                }
                let (engine, info) =
                    Engine::load(&plan.model, plan.backend, &BackendProbe::detect())?;
                *model = Some(Model {
                    raw: plan.raw.clone(),
                    engine,
                    threads: optimal_whisper_threads(info.active != "cpu").min(4),
                    _lease: lease,
                })
            }
            let decoder = model.as_mut().unwrap();
            let prompt =
                clamp_prompt_for_tokenize(&format!("{} {}", plan.prompt, past)).unwrap_or_default();
            let text = match &mut decoder.engine {
                Engine::Native(n) => n.decode(
                    &samples,
                    &plan.language,
                    decoder.threads,
                    prompt,
                    &self.stop,
                ),
                Engine::Cuda(w) => w.decode(&samples, &plan.language, &prompt, &self.stop),
            }?;
            if let Some(text) = text {
                let start_ms = last.max(timestamp_ms.max(0) as u64);
                let end_ms = (timestamp_ms + duration_ms as i64).max(0) as u64;
                let end_ms = end_ms
                    .min(base + right as u64 / 16)
                    .min(self.media.duration_ms);
                if end_ms <= start_ms {
                    continue;
                }
                past = text.clone();
                last = end_ms;
                let cue = Cue {
                    id: format!("{}-{}-{}", plan.raw, self.block, lines.len()),
                    start_ms,
                    end_ms,
                    text,
                    translation: None,
                };
                if !self.stop.load(Ordering::Acquire) {
                    preview(&cue)
                }
                lines.push(cue)
            }
        }
        Ok(lines)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn translation_keeps_media_context_separate() -> AppResult<()> {
        struct Provider;
        #[async_trait::async_trait]
        impl TranslationProvider for Provider {
            async fn translate_stream(
                &self,
                req: TranslationRequest,
                _: &crate::config::LlmProfileConfig,
                _: Box<dyn Fn(String) + Send + Sync>,
            ) -> AppResult<String> {
                assert_eq!(req.glossary_block, "用語");
                assert_eq!(req.context.len(), 1);
                assert_eq!(
                    req.context[0].text_ja,
                    if req.text_ja == "B" { "A" } else { "B" }
                );
                Ok(format!("translated {}", req.text_ja))
            }
        }
        let mut cfg = resolve_effective_realtime_config(&crate::config::AppConfig::default());
        cfg.profile.context_window_sentences = 1;
        let plan = Plan {
            id: "test".into(),
            raw: "raw".into(),
            model: PathBuf::new(),
            language: "ja".into(),
            backend: LocalComputeBackend::Cpu,
            vad: VadSettings::default(),
            prompt: String::new(),
            translation: Some((cfg, "用語".into())),
        };
        let cue = |text: &str| Cue {
            id: text.into(),
            start_ms: 0,
            end_ms: 1000,
            text: text.into(),
            translation: None,
        };
        let mut lines = [cue("B"), cue("C")];
        plan.translate(&Provider, &mut lines, &[cue("A")]).await?;
        assert_eq!(lines[1].translation.as_deref(), Some("translated C"));
        Ok(())
    }
    #[test]
    fn adjacent_windows_share_quiet_boundary() {
        let mut pcm = vec![0.8; 48000];
        pcm[16000 + 2560..16000 + 3840].fill(0.);
        assert_eq!(boundary(&pcm, 32000), 19200);
        assert_eq!(boundary(&pcm[16000..], 16000) + 16000, 19200);
    }
    #[test]
    #[ignore = "requires KOTOBA_TEST_MODEL and KOTOBA_TEST_SPEECH with local speech"]
    fn local_speech() -> AppResult<()> {
        let tmp = tempfile::tempdir()?;
        let cfg = crate::config::ConfigStore::load_or_init(tmp.path().join("cfg.json"))?;
        let asr = crate::asr::AsrManager::new(
            tmp.path().join("models"),
            Arc::new(cfg),
            Arc::new(crate::asr::NoopAsrEventSink),
        )?;
        let media = Media::probe(std::env::var("KOTOBA_TEST_SPEECH").unwrap())?;
        let plan = Plan {
            id: "test".into(),
            raw: "raw".into(),
            model: std::env::var("KOTOBA_TEST_MODEL").unwrap().into(),
            language: "ja".into(),
            backend: LocalComputeBackend::Cpu,
            vad: VadSettings::default(),
            prompt: String::new(),
            translation: None,
        };
        let work = Work {
            plan,
            media,
            track: 0,
            block: 0,
            previous: vec![],
            stop: Arc::new(AtomicBool::new(false)),
        };
        let mut model = None;
        let lines = work.recognize(&asr, &mut model, |_| {})?;
        assert!(!lines.is_empty());
        assert!(lines.windows(2).all(|w| w[0].end_ms <= w[1].start_ms));
        assert!(asr.media_model.try_lock().is_err());
        drop(model);
        assert!(asr.media_model.try_lock().is_ok());
        eprintln!("Whisper produced {} cues", lines.len());
        Ok(())
    }
}
