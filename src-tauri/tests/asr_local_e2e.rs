//! Real-world end-to-end verification suite for T04 (Silero VAD V5 + Local Whisper + Model Manager).
//!
//! Marked `#[ignore]` so regular `cargo test` stays fast and offline.
//! Run with:
//! `cargo test --release --manifest-path src-tauri/Cargo.toml --test asr_local_e2e -- --ignored --nocapture --test-threads=1`

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hound::WavReader;
use tokio::sync::{broadcast, mpsc};

use kotobalive_lib::asr::{
    ActiveBackendInfo, AsrEventSink, AsrOutput, AsrOutputEvent, AsrProvider, AsrStage,
    BackendProbe, LocalWhisperConfig, LocalWhisperProvider, ModelDownloadProgressEvent,
    ModelDownloadStatus, ModelManager,
};
use kotobalive_lib::audio::{
    create_audio_capture, AudioChunk, AudioSourceMode, NoopEventSink, PcmSubscription,
    OUTPUT_CHUNK_SAMPLES, PCM_CHANNEL_CAPACITY,
};
use kotobalive_lib::config::{LocalComputeBackend, VadSettings};
use kotobalive_lib::db::Database;
use kotobalive_lib::glossary::{GlossaryStore, UpsertGlossaryEntryInput};

struct RecordingAsrSink {
    backend_events: Mutex<Vec<ActiveBackendInfo>>,
    download_events: Mutex<Vec<ModelDownloadProgressEvent>>,
}

impl RecordingAsrSink {
    fn new() -> Self {
        Self {
            backend_events: Mutex::new(Vec::new()),
            download_events: Mutex::new(Vec::new()),
        }
    }
}

impl AsrEventSink for RecordingAsrSink {
    fn on_backend_status(&self, info: ActiveBackendInfo) {
        self.backend_events.lock().unwrap().push(info);
    }

    fn on_model_download_progress(&self, progress: ModelDownloadProgressEvent) {
        self.download_events.lock().unwrap().push(progress);
    }

    fn on_output(&self, _output: AsrOutputEvent) {}
}

fn verify_root_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("KOTOBALIVE_T04_VERIFY_DIR") {
        return PathBuf::from(dir);
    }
    std::env::temp_dir().join("kotobalive_t04_verify")
}

fn read_wav_16k_mono(path: &Path) -> Vec<f32> {
    let mut reader = WavReader::open(path).unwrap_or_else(|e| {
        panic!("failed to open WAV fixture {}: {e}", path.display());
    });
    let spec = reader.spec();
    assert_eq!(spec.sample_rate, 16_000, "fixture must be 16kHz");
    assert_eq!(spec.channels, 1, "fixture must be mono");

    match spec.sample_format {
        hound::SampleFormat::Int => reader
            .samples::<i16>()
            .map(|s| s.unwrap() as f32 / 32768.0)
            .collect(),
        hound::SampleFormat::Float => reader.samples::<f32>().map(|s| s.unwrap()).collect(),
    }
}

/// Feeds 16kHz mono audio in true 32ms real-time pacing (`512` samples per tick) while
/// concurrently collecting `AsrOutput` items with exact wall-clock receive timestamps so
/// per-utterance end-of-utterance latency (`recv_ms - (utterance_start_ms + duration_ms)`)
/// reflects genuine real-time responsiveness (VAD silence gate + Whisper decode).
async fn stream_clip_realtime(
    pcm_tx: &broadcast::Sender<Arc<AudioChunk>>,
    out_rx: &mut mpsc::Receiver<AsrOutput>,
    samples: &[f32],
    expected_finals: usize,
    tail_timeout: Duration,
) -> Vec<(AsrOutput, u128)> {
    let stream_t0 = Instant::now();
    let tx_clone = pcm_tx.clone();
    let audio = samples.to_vec();

    let feeder = tokio::spawn(async move {
        let mut ticker = tokio::time::interval(Duration::from_millis(32));
        ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Burst);
        let mut ts_ms = 0_i64;

        for frame in audio.chunks(OUTPUT_CHUNK_SAMPLES) {
            ticker.tick().await;
            let mut padded = frame.to_vec();
            if padded.len() < OUTPUT_CHUNK_SAMPLES {
                padded.resize(OUTPUT_CHUNK_SAMPLES, 0.0);
            }
            let _ = tx_clone.send(Arc::new(AudioChunk {
                samples: padded,
                timestamp_ms: ts_ms,
            }));
            ts_ms += 32;
        }
        // 800ms trailing silence in real time so Silero VAD finalizes cleanly.
        for _ in 0..25 {
            ticker.tick().await;
            let _ = tx_clone.send(Arc::new(AudioChunk {
                samples: vec![0.0_f32; OUTPUT_CHUNK_SAMPLES],
                timestamp_ms: ts_ms,
            }));
            ts_ms += 32;
        }
    });

    let mut results: Vec<(AsrOutput, u128)> = Vec::new();
    let mut final_count = 0usize;
    let total_audio_ms = ((samples.len() as u64 * 1000) / 16_000) + 800;
    let hard_deadline =
        tokio::time::Instant::now() + Duration::from_millis(total_audio_ms) + tail_timeout;

    loop {
        let remaining = hard_deadline.saturating_duration_since(tokio::time::Instant::now());
        if remaining.is_zero() {
            break;
        }
        let wait = if expected_finals == 0 {
            if feeder.is_finished() {
                remaining.min(Duration::from_millis(900))
            } else {
                remaining.min(Duration::from_millis(100))
            }
        } else if feeder.is_finished() && final_count >= expected_finals {
            remaining.min(Duration::from_millis(500))
        } else {
            remaining
        };

        match tokio::time::timeout(wait, out_rx.recv()).await {
            Ok(Some(item)) => {
                let recv_elapsed_ms = stream_t0.elapsed().as_millis();
                if item.stage == AsrStage::Final {
                    final_count += 1;
                }
                results.push((item, recv_elapsed_ms));
            }
            Ok(None) => break,
            Err(_) => {
                if feeder.is_finished()
                    && (expected_finals == 0 || final_count >= expected_finals)
                {
                    break;
                }
            }
        }
    }

    let _ = feeder.await;
    results
}

fn percentile_ms(sorted_ms: &[u128], pct: f64) -> u128 {
    if sorted_ms.is_empty() {
        return 0;
    }
    let idx = ((sorted_ms.len() as f64 - 1.0) * pct).round() as usize;
    sorted_ms[idx.min(sorted_ms.len() - 1)]
}

#[test]
#[ignore]
fn e2e_model_download_cancel_import_delete() {
    let root = verify_root_dir();
    let models_dir = root.join("models");
    let mgr = ModelManager::new(models_dir.clone()).expect("init ModelManager");

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();

    let target_model = std::env::var("KOTOBALIVE_DOWNLOAD_TEST_MODEL")
        .unwrap_or_else(|_| "whisper-base-q5_1".to_string());
    let progress_events = Arc::new(Mutex::new(Vec::new()));
    let existing = mgr
        .list_models()
        .unwrap()
        .into_iter()
        .find(|m| m.id == target_model)
        .expect("preset model exists");

    let downloaded_path = if existing.downloaded {
        println!(
            "[T04 E2E] Model {target_model} already present at {}",
            existing.path.as_deref().unwrap_or("")
        );
        PathBuf::from(existing.path.unwrap())
    } else {
        let cb_events = Arc::clone(&progress_events);
        let t0 = Instant::now();
        let info = rt
            .block_on(mgr.download_model(&target_model, move |ev| {
                cb_events.lock().unwrap().push(ev);
            }))
            .expect("real HF model download should succeed");
        let events = progress_events.lock().unwrap();
        println!(
            "[T04 E2E] Downloaded {target_model} ({} bytes) in {:.2}s with {} progress events",
            info.size_bytes.unwrap_or(0),
            t0.elapsed().as_secs_f64(),
            events.len()
        );
        assert!(info.downloaded);
        assert!(events
            .iter()
            .any(|e| e.status == ModelDownloadStatus::Downloading));
        assert_eq!(
            events.last().map(|e| e.status),
            Some(ModelDownloadStatus::Completed)
        );
        PathBuf::from(info.path.unwrap())
    };

    let imported = mgr
        .import_local_model(&downloaded_path.to_string_lossy(), "Imported Verify Model")
        .expect("import real ggml bin");
    assert!(imported.downloaded);
    assert!(imported.is_custom);
    assert_eq!(
        imported.size_bytes,
        Some(std::fs::metadata(&downloaded_path).unwrap().len())
    );
    mgr.delete_model(&imported.id)
        .expect("delete imported copy");
    assert!(!PathBuf::from(imported.path.unwrap()).exists());

    let cancel_target = "whisper-medium-q5_0";
    let cancel_events = Arc::new(Mutex::new(Vec::new()));
    let cancel_events_cb = Arc::clone(&cancel_events);
    let mgr_cancel = mgr.clone();

    let cancel_res = rt.block_on(async move {
        let dl_mgr = mgr_cancel.clone();
        let canceller = tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(700)).await;
            mgr_cancel.cancel_download(cancel_target).unwrap()
        });
        let dl = dl_mgr
            .download_model(cancel_target, move |ev| {
                cancel_events_cb.lock().unwrap().push(ev);
            })
            .await;
        let did_cancel = canceller.await.unwrap();
        (did_cancel, dl)
    });

    println!(
        "[T04 E2E] Cancel result: signalled={}, last_status={:?}",
        cancel_res.0,
        cancel_events.lock().unwrap().last().map(|e| e.status)
    );
    assert!(cancel_res.0, "cancel_download should find active download");
    assert!(cancel_res.1.is_err());
    assert_eq!(
        cancel_events.lock().unwrap().last().map(|e| e.status),
        Some(ModelDownloadStatus::Cancelled)
    );
    assert!(!models_dir.join("ggml-medium-q5_0.bin.part").exists());
}

#[test]
#[ignore]
fn e2e_japanese_streaming_vad_whisper_glossary_and_hallucination() {
    let root = verify_root_dir();
    let models_dir = root.join("models");
    let mgr = ModelManager::new(models_dir).expect("init ModelManager");

    let model_id = std::env::var("KOTOBALIVE_BENCH_MODEL")
        .unwrap_or_else(|_| "whisper-base-q5_1".to_string());

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();

    let model_path = match mgr.resolve_model_path(&model_id) {
        Ok(p) => p,
        Err(_) => {
            println!("[T04 Bench] Downloading {model_id} via ModelManager...");
            let t0 = Instant::now();
            let info = rt
                .block_on(mgr.download_model(&model_id, |ev| {
                    if matches!(
                        ev.status,
                        ModelDownloadStatus::Starting
                            | ModelDownloadStatus::Completed
                            | ModelDownloadStatus::Failed
                    ) {
                        println!(
                            "[T04 Bench] download {}: {:?} ({}/{})",
                            ev.model_id, ev.status, ev.downloaded_bytes, ev.total_bytes
                        );
                    }
                }))
                .expect("download benchmark model");
            println!(
                "[T04 Bench] Downloaded {model_id} in {:.2}s",
                t0.elapsed().as_secs_f64()
            );
            PathBuf::from(info.path.unwrap())
        }
    };

    let normal_wavs = [
        root.join("ja_normal_1.wav"),
        root.join("ja_normal_2.wav"),
        root.join("ja_normal_3.wav"),
    ];
    let silence_bgm_wav = root.join("silence_and_bgm.wav");
    let glossary_wav = root.join("ja_glossary.wav");

    for p in normal_wavs
        .iter()
        .chain([&silence_bgm_wav, &glossary_wav])
    {
        assert!(
            p.is_file(),
            "missing test WAV fixture: {} (set KOTOBALIVE_T04_VERIFY_DIR)",
            p.display()
        );
    }

    // Verify dropping an active LocalWhisperProvider on a single-threaded Tokio runtime does not deadlock.
    {
        let single_rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let drop_t0 = Instant::now();
        single_rt.block_on(async {
            let mut p = LocalWhisperProvider::with_noop_sink(LocalWhisperConfig::new(
                model_path.clone(),
            ));
            let (_tx, rx) = broadcast::channel::<Arc<AudioChunk>>(PCM_CHANNEL_CAPACITY);
            let (out_tx, _out_rx) = mpsc::channel::<AsrOutput>(4);
            p.start(PcmSubscription::new(rx), out_tx).await.unwrap();
            drop(p);
        });
        assert!(
            drop_t0.elapsed() < Duration::from_secs(5),
            "single-thread Tokio Drop must complete promptly without deadlock"
        );
    }

    let simulated_no_gpu_probe = BackendProbe {
        cpu_name: BackendProbe::detect().cpu_name,
        compiled_cuda: true,
        compiled_vulkan: true,
        cuda_runtime_available: false,
        cuda_device_name: None,
        cuda_unavailable_reason: None,
        vulkan_runtime_available: false,
        vulkan_device_index: None,
        vulkan_device_name: None,
    };
    let sim_decision =
        kotobalive_lib::asr::resolve_backend(LocalComputeBackend::Auto, &simulated_no_gpu_probe);
    assert_eq!(sim_decision.info.active, "cpu");
    assert!(sim_decision.info.fallback_reason.is_some());
    println!(
        "[T04 Bench] Simulated GPU-unavailable fallback: active={}, device={}, reason={:?}",
        sim_decision.info.active, sim_decision.info.device_name, sim_decision.info.fallback_reason
    );

    let sink = Arc::new(RecordingAsrSink::new());
    let mut provider = LocalWhisperProvider::new(
        LocalWhisperConfig {
            model_path,
            language: "ja".to_string(),
            backend_preference: LocalComputeBackend::Auto,
            vad: VadSettings::default(),
            partial_interval_ms: 750,
            initial_glossary_prompt: String::new(),
            shared_glossary_prompt: None,
            probe_override: None,
        },
        sink.clone(),
    );

    let (pcm_tx, pcm_rx) = broadcast::channel::<Arc<AudioChunk>>(PCM_CHANNEL_CAPACITY);
    let (out_tx, mut out_rx) = mpsc::channel::<AsrOutput>(64);

    rt.block_on(async {
        provider
            .start(PcmSubscription::new(pcm_rx), out_tx)
            .await
            .expect("start LocalWhisperProvider");

        let backend_info = provider.active_backend_info();
        println!(
            "[T04 Bench] Active backend: requested={}, active={}, device={}, fallback={:?}",
            backend_info.requested,
            backend_info.active,
            backend_info.device_name,
            backend_info.fallback_reason
        );
        assert!(!sink.backend_events.lock().unwrap().is_empty());

        let mut per_utterance_eou_ms = Vec::new();
        let mut total_partials = 0usize;
        let mut total_finals = 0usize;

        // 1. True 32ms real-time Japanese speech streaming -> exact per-utterance EOU latency.
        for wav_path in &normal_wavs {
            let samples = read_wav_16k_mono(wav_path);
            let outputs =
                stream_clip_realtime(&pcm_tx, &mut out_rx, &samples, 2, Duration::from_secs(30))
                    .await;

            let mut clip_finals = 0usize;
            for (item, recv_elapsed_ms) in &outputs {
                match item.stage {
                    AsrStage::Partial => {
                        total_partials += 1;
                        assert!(
                            item.audio_pcm_16k.is_none(),
                            "Partial must not carry raw PCM slice"
                        );
                        println!(
                            "[T04 Bench] {:?} [Partial] id={} dur={}ms text={}",
                            wav_path.file_name().unwrap(),
                            &item.utterance_id[..8],
                            item.duration_ms,
                            item.text_ja
                        );
                    }
                    AsrStage::Final => {
                        total_finals += 1;
                        clip_finals += 1;
                        let pcm = item
                            .audio_pcm_16k
                            .as_ref()
                            .expect("Final must include 16kHz PCM slice for T11");
                        assert!(!pcm.is_empty());
                        let speech_end_ms =
                            (item.timestamp_ms.max(0) as u128) + (item.duration_ms as u128);
                        let eou_ms = recv_elapsed_ms.saturating_sub(speech_end_ms);
                        per_utterance_eou_ms.push(eou_ms);
                        println!(
                            "[T04 Bench] {:?} [Final] id={} dur={}ms pcm={} eou={}ms text={}",
                            wav_path.file_name().unwrap(),
                            &item.utterance_id[..8],
                            item.duration_ms,
                            pcm.len(),
                            eou_ms,
                            item.text_ja
                        );
                    }
                }
            }
            assert!(
                clip_finals > 0,
                "expected at least one Final output for {}",
                wav_path.display()
            );
        }

        assert!(
            total_partials > 0,
            "expected sliding-window Partial outputs during long Japanese utterances"
        );
        assert!(total_finals >= normal_wavs.len());

        // 2. Pure silence + melodic BGM -> verify hallucination suppression.
        let bgm_samples = read_wav_16k_mono(&silence_bgm_wav);
        let bgm_outputs =
            stream_clip_realtime(&pcm_tx, &mut out_rx, &bgm_samples, 0, Duration::from_secs(2))
                .await;
        println!(
            "[T04 Bench] Silence+BGM emitted {} outputs: {:?}",
            bgm_outputs.len(),
            bgm_outputs
                .iter()
                .map(|(o, _)| &o.text_ja)
                .collect::<Vec<_>>()
        );
        assert!(
            bgm_outputs.is_empty(),
            "silence + pure BGM should not emit hallucinated subtitles"
        );

        // 3. Glossary hot-update comparison: before vs after activating idol glossary profile.
        let glossary_samples = read_wav_16k_mono(&glossary_wav);
        let before_outputs = stream_clip_realtime(
            &pcm_tx,
            &mut out_rx,
            &glossary_samples,
            2,
            Duration::from_secs(30),
        )
        .await;
        let before_text: String = before_outputs
            .iter()
            .filter(|(o, _)| o.stage == AsrStage::Final)
            .map(|(o, _)| o.text_ja.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        println!("[T04 Bench] Glossary BEFORE prompt: {before_text}");

        let db_dir = tempfile::tempdir().expect("temp db dir");
        let db = Database::open(&db_dir.path().join("glossary.db")).expect("open test db");
        let glossary = GlossaryStore::new(db);
        let profile = glossary
            .create_profile("偶像测试团".to_string(), "T04 专有名词测试".to_string())
            .unwrap();
        for (term, reading, trans) in [
            ("星街すいせい", "ほしまちすいせい", "星街彗星"),
            ("白雪みぞれ", "しらゆきみぞれ", "白雪霙"),
            ("星屑パレット", "ほしくずぱれっと", "星屑调色盘"),
        ] {
            glossary
                .upsert_entry(UpsertGlossaryEntryInput {
                    id: None,
                    profile_id: profile.id.clone(),
                    term: term.to_string(),
                    reading: Some(reading.to_string()),
                    translation: trans.to_string(),
                    category: Some("member".to_string()),
                    note: None,
                    enabled: true,
                })
                .unwrap();
        }
        glossary.set_active_profile(Some(profile.id)).unwrap();
        let prompt = glossary.format_for_whisper_prompt(180).unwrap();
        println!("[T04 Bench] Hot-injecting glossary initial_prompt: {prompt}");
        provider
            .update_glossary_prompt(prompt)
            .await
            .expect("hot update glossary prompt");

        let after_outputs = stream_clip_realtime(
            &pcm_tx,
            &mut out_rx,
            &glossary_samples,
            2,
            Duration::from_secs(30),
        )
        .await;
        let after_text: String = after_outputs
            .iter()
            .filter(|(o, _)| o.stage == AsrStage::Final)
            .map(|(o, _)| o.text_ja.as_str())
            .collect::<Vec<_>>()
            .join(" ");
        println!("[T04 Bench] Glossary AFTER prompt:  {after_text}");
        assert!(!after_text.is_empty());

        per_utterance_eou_ms.sort_unstable();
        println!(
            "[T04 Bench Summary] model={model_id} backend={} device=\"{}\" partials={} finals={} realtime_EOU_P50={}ms realtime_EOU_P95={}ms (samples={:?})",
            backend_info.active,
            backend_info.device_name,
            total_partials,
            total_finals,
            percentile_ms(&per_utterance_eou_ms, 0.50),
            percentile_ms(&per_utterance_eou_ms, 0.95),
            per_utterance_eou_ms,
        );

        provider.stop().await.expect("stop LocalWhisperProvider");
    });
}

#[test]
#[ignore]
fn e2e_wasapi_loopback_to_local_whisper() {
    let root = verify_root_dir();
    let models_dir = root.join("models");
    let mgr = ModelManager::new(models_dir).expect("init ModelManager");
    let model_id = std::env::var("KOTOBALIVE_BENCH_MODEL")
        .unwrap_or_else(|_| "whisper-base-q5_1".to_string());
    let model_path = mgr
        .resolve_model_path(&model_id)
        .expect("run e2e_japanese_streaming_vad_whisper_glossary_and_hallucination first to download model");

    let wav_path = root.join("ja_normal_3.wav");
    assert!(wav_path.is_file(), "missing {}", wav_path.display());

    let audio = create_audio_capture(Arc::new(NoopEventSink));
    let sub = audio.subscribe_pcm();
    audio
        .start_capture(AudioSourceMode::SystemDevice { device_id: None }, false)
        .expect("start WASAPI system loopback");

    let mut provider = LocalWhisperProvider::with_noop_sink(LocalWhisperConfig {
        model_path,
        language: "ja".to_string(),
        backend_preference: LocalComputeBackend::Auto,
        vad: VadSettings::default(),
        partial_interval_ms: 750,
        initial_glossary_prompt: String::new(),
        shared_glossary_prompt: None,
        probe_override: None,
    });

    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();

    let (out_tx, mut out_rx) = mpsc::channel::<AsrOutput>(32);

    rt.block_on(async {
        provider
            .start(sub, out_tx)
            .await
            .expect("start LocalWhisperProvider with WASAPI loopback");

        let wav_str = wav_path.to_string_lossy().to_string();
        let play_handle = tokio::task::spawn_blocking(move || {
            let script = format!(
                "$p = New-Object System.Media.SoundPlayer '{}'; $p.PlaySync();",
                wav_str.replace('\'', "''")
            );
            std::process::Command::new("powershell")
                .args(["-NoProfile", "-Command", &script])
                .status()
        });

        let play_status = play_handle.await.unwrap().expect("launch playback");
        assert!(play_status.success(), "WAV playback failed");

        let mut outputs = Vec::new();
        let deadline = tokio::time::Instant::now() + Duration::from_secs(12);
        while tokio::time::Instant::now() < deadline {
            let wait = if outputs.iter().filter(|o: &&AsrOutput| o.stage == AsrStage::Final).count() >= 2 {
                Duration::from_millis(500)
            } else {
                Duration::from_secs(3)
            };
            match tokio::time::timeout(wait, out_rx.recv()).await {
                Ok(Some(item)) => outputs.push(item),
                _ => break,
            }
        }

        println!(
            "[T04 WASAPI+Whisper Live] Captured {} outputs:",
            outputs.len()
        );
        for o in &outputs {
            println!(
                "  [{:?}] dur={}ms pcm={:?} text={}",
                o.stage,
                o.duration_ms,
                o.audio_pcm_16k.as_ref().map(|v| v.len()),
                o.text_ja
            );
        }

        provider.stop().await.expect("stop provider");
        let _ = audio.stop_capture();

        assert!(
            outputs
                .iter()
                .any(|o| o.stage == AsrStage::Final && !o.text_ja.is_empty()),
            "expected live WASAPI loopback + Silero VAD + Whisper to recognize played Japanese speech"
        );
    });
}
