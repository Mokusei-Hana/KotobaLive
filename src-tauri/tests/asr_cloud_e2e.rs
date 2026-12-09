//! Integration and end-to-end verification suite for T05 (Cloud ASR: Deepgram Nova-3 & OpenAI-Compatible).

use std::collections::HashMap;
use std::io::Cursor;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use futures_util::{SinkExt, StreamExt};
use hound::WavReader;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::{broadcast, mpsc};
use tokio_tungstenite::accept_hdr_async;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::http::StatusCode;
use tokio_tungstenite::tungstenite::Message;
use url::Url;

use kotobalive_lib::asr::{
    redact_secret_text, sanitize_url_for_log, test_deepgram_connection,
    test_openai_compat_connection, ActiveBackendInfo, AsrConnectionState,
    AsrConnectionStatusEvent, AsrEventSink, AsrManager, AsrOutput, AsrOutputEvent, AsrProvider,
    AsrStage, DeepgramConfig, DeepgramProvider, ModelDownloadProgressEvent, OpenAiCompatConfig,
    OpenAiCompatProvider,
};
use kotobalive_lib::audio::{
    AudioCapture, AudioCaptureCapabilities, AudioChunk, AudioInputDevice, AudioOutputDevice,
    AudioProcessSession, AudioRuntimeStatus, AudioSourceMode, PcmSubscription,
    OUTPUT_CHUNK_SAMPLES, PCM_CHANNEL_CAPACITY, TARGET_SAMPLE_RATE,
};
use kotobalive_lib::config::{
    AsrProviderKind, ConfigStore, DeepgramAsrConfig, OpenAiAsrConfig, VadSettings,
};
use kotobalive_lib::db::Database;
use kotobalive_lib::error::AppResult;
use kotobalive_lib::glossary::{GlossaryStore, UpsertGlossaryEntryInput};

struct RecordingSink {
    statuses: Mutex<Vec<AsrConnectionStatusEvent>>,
    outputs: Mutex<Vec<AsrOutputEvent>>,
}

impl RecordingSink {
    fn new() -> Self {
        Self {
            statuses: Mutex::new(Vec::new()),
            outputs: Mutex::new(Vec::new()),
        }
    }

    fn statuses(&self) -> Vec<AsrConnectionStatusEvent> {
        self.statuses.lock().unwrap().clone()
    }
}

impl AsrEventSink for RecordingSink {
    fn on_backend_status(&self, _info: ActiveBackendInfo) {}
    fn on_model_download_progress(&self, _progress: ModelDownloadProgressEvent) {}
    fn on_output(&self, output: AsrOutputEvent) {
        self.outputs.lock().unwrap().push(output);
    }
    fn on_connection_status(&self, status: AsrConnectionStatusEvent) {
        self.statuses.lock().unwrap().push(status);
    }
}

struct MockAudioCapture {
    pcm_tx: broadcast::Sender<Arc<AudioChunk>>,
}

impl MockAudioCapture {
    fn new() -> Self {
        let (pcm_tx, _) = broadcast::channel(PCM_CHANNEL_CAPACITY);
        Self { pcm_tx }
    }

    fn receiver_count(&self) -> usize {
        self.pcm_tx.receiver_count()
    }
}

impl AudioCapture for MockAudioCapture {
    fn capabilities(&self) -> AudioCaptureCapabilities {
        AudioCaptureCapabilities {
            os_build: 22631,
            supports_process_loopback: true,
            fallback_notice: None,
        }
    }

    fn list_output_devices(&self) -> AppResult<Vec<AudioOutputDevice>> {
        Ok(Vec::new())
    }

    fn list_input_devices(&self) -> AppResult<Vec<AudioInputDevice>> {
        Ok(Vec::new())
    }

    fn list_processes(&self) -> AppResult<Vec<AudioProcessSession>> {
        Ok(Vec::new())
    }

    fn start_capture(
        &self,
        _source: AudioSourceMode,
        _degraded_from_process: bool,
    ) -> AppResult<AudioRuntimeStatus> {
        Ok(AudioRuntimeStatus::default())
    }

    fn stop_capture(&self) -> AppResult<AudioRuntimeStatus> {
        Ok(AudioRuntimeStatus::default())
    }

    fn status(&self) -> AudioRuntimeStatus {
        AudioRuntimeStatus::default()
    }

    fn subscribe_pcm(&self) -> PcmSubscription {
        PcmSubscription::new(self.pcm_tx.subscribe())
    }
}

fn generate_tone_samples(freq_hz: f32, duration_ms: u32, amplitude: f32) -> Vec<f32> {
    let count = (TARGET_SAMPLE_RATE as u64 * duration_ms as u64 / 1000) as usize;
    (0..count)
        .map(|i| {
            let t = i as f32 / TARGET_SAMPLE_RATE as f32;
            (t * freq_hz * std::f32::consts::TAU).sin() * amplitude
        })
        .collect()
}

/// Generates real spoken 16kHz mono speech via Windows System.Speech TTS
/// so `OpenAiCompatProvider` runs through real Silero VAD V5 human-speech detection.
/// Falls back to an English phrase when the host (e.g. English Windows CI runner)
/// does not have a `ja-JP` SAPI voice installed, because English SAPI voices
/// silently skip non-Latin Japanese text.
fn synthesize_japanese_speech_16k(text: &str) -> Vec<f32> {
    let dir = tempdir().expect("create temp wav dir");
    let wav_path = dir.path().join("speech.wav");
    let wav_str = wav_path.to_string_lossy().replace('\'', "''");
    let safe_ja = text.replace('\'', "''");
    let fallback_en =
        "Hello everyone, welcome to the live stage tonight. Thank you so much for coming.";
    let script = format!(
        concat!(
            "Add-Type -AssemblyName System.Speech; ",
            "$s = New-Object System.Speech.Synthesis.SpeechSynthesizer; ",
            "$ja = $s.GetInstalledVoices() | Where-Object {{ $_.Enabled -and $_.VoiceInfo.Culture.Name -eq 'ja-JP' }} | Select-Object -First 1; ",
            "$spoken = '{fallback_en}'; ",
            "if ($ja) {{ $s.SelectVoice($ja.VoiceInfo.Name); $spoken = '{safe_ja}'; }} ",
            "else {{ $en = $s.GetInstalledVoices() | Where-Object {{ $_.Enabled -and $_.VoiceInfo.Culture.Name -like 'en-*' }} | Select-Object -First 1; if ($en) {{ $s.SelectVoice($en.VoiceInfo.Name) }} }}; ",
            "$fmt = New-Object System.Speech.AudioFormat.SpeechAudioFormatInfo(16000, [System.Speech.AudioFormat.AudioBitsPerSample]::Sixteen, [System.Speech.AudioFormat.AudioChannel]::Mono); ",
            "$s.SetOutputToWaveFile('{wav_str}', $fmt); ",
            "$s.Speak($spoken); ",
            "$s.Dispose();"
        ),
        wav_str = wav_str,
        safe_ja = safe_ja,
        fallback_en = fallback_en
    );
    let status = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", &script])
        .status()
        .expect("run Windows SAPI TTS");
    assert!(status.success(), "Windows SAPI TTS failed to synthesize WAV");

    let mut reader = WavReader::open(&wav_path).expect("open synthesized WAV");
    let spec = reader.spec();
    assert_eq!(spec.sample_rate, 16_000);
    assert_eq!(spec.channels, 1);
    let samples: Vec<f32> = reader
        .samples::<i16>()
        .map(|s| s.unwrap() as f32 / 32768.0)
        .collect();
    assert!(
        samples.len() >= 16_000,
        "synthesized speech WAV too short: {} samples",
        samples.len()
    );
    samples
}

#[derive(Debug, Clone)]
struct RecordedWsHandshake {
    uri: String,
    auth_header: Option<String>,
    keyterms: Vec<String>,
}

fn parse_query_keyterms(uri: &str) -> Vec<String> {
    let full = format!("ws://localhost{uri}");
    let Ok(url) = Url::parse(&full) else {
        return Vec::new();
    };
    url.query_pairs()
        .filter(|(k, _)| k == "keyterm")
        .map(|(_, v)| v.into_owned())
        .collect()
}

#[tokio::test]
async fn e2e_deepgram_streaming_pcm_slice_keepalive_and_close_stream() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let handshakes = Arc::new(Mutex::new(Vec::<RecordedWsHandshake>::new()));
    let keepalive_count = Arc::new(AtomicUsize::new(0));
    let close_stream_count = Arc::new(AtomicUsize::new(0));
    let active_ws = Arc::new(AtomicUsize::new(0));

    let hs_srv = Arc::clone(&handshakes);
    let ka_srv = Arc::clone(&keepalive_count);
    let cs_srv = Arc::clone(&close_stream_count);
    let act_srv = Arc::clone(&active_ws);

    let expected_key = "dg_mock_secret_stream_12345";

    let server_task = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let ws = accept_hdr_async(stream, |req: &Request, resp: Response| {
            let auth = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .map(|s| s.to_string());
            let uri = req.uri().to_string();
            hs_srv.lock().unwrap().push(RecordedWsHandshake {
                keyterms: parse_query_keyterms(&uri),
                uri,
                auth_header: auth.clone(),
            });
            if auth.as_deref() != Some(&format!("Token {expected_key}")) {
                let mut err = ErrorResponse::new(Some("Unauthorized".to_string()));
                *err.status_mut() = StatusCode::UNAUTHORIZED;
                return Err(err);
            }
            Ok(resp)
        })
        .await
        .unwrap();

        act_srv.fetch_add(1, Ordering::SeqCst);
        let (mut sink, mut reader) = ws.split();
        let mut received_samples: usize = 0;
        let mut sent_p1 = false;
        let mut sent_p2 = false;
        let mut sent_final = false;

        while let Some(Ok(msg)) = reader.next().await {
            match msg {
                Message::Binary(bin) => {
                    received_samples += bin.len() / 2;
                    if !sent_p1 && received_samples >= 4_096 {
                        sent_p1 = true;
                        let frame = serde_json::json!({
                            "type": "Results",
                            "start": 0.0,
                            "duration": 0.25,
                            "is_final": false,
                            "speech_final": false,
                            "channel": { "alternatives": [{ "transcript": "こんにちは" }] }
                        });
                        let _ = sink.send(Message::Text(frame.to_string().into())).await;
                    }
                    if !sent_p2 && received_samples >= 12_800 {
                        sent_p2 = true;
                        let frame = serde_json::json!({
                            "type": "Results",
                            "start": 0.0,
                            "duration": 0.80,
                            "is_final": false,
                            "speech_final": false,
                            "channel": { "alternatives": [{ "transcript": "こんにちは、星街" }] }
                        });
                        let _ = sink.send(Message::Text(frame.to_string().into())).await;
                    }
                    if !sent_final && received_samples >= 24_000 {
                        sent_final = true;
                        let frame = serde_json::json!({
                            "type": "Results",
                            "start": 0.20,
                            "duration": 1.00,
                            "is_final": true,
                            "speech_final": true,
                            "channel": { "alternatives": [{ "transcript": "こんにちは、星街すいせいです！" }] }
                        });
                        let _ = sink.send(Message::Text(frame.to_string().into())).await;
                    }
                }
                Message::Text(txt) => {
                    if let Ok(val) = serde_json::from_str::<serde_json::Value>(txt.as_str()) {
                        match val.get("type").and_then(|v| v.as_str()) {
                            Some("KeepAlive") => {
                                ka_srv.fetch_add(1, Ordering::SeqCst);
                            }
                            Some("CloseStream") => {
                                cs_srv.fetch_add(1, Ordering::SeqCst);
                                let _ = sink.send(Message::Close(None)).await;
                                break;
                            }
                            _ => {}
                        }
                    }
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
        act_srv.fetch_sub(1, Ordering::SeqCst);
    });

    let sink = Arc::new(RecordingSink::new());
    let mut cfg = DeepgramConfig::from_endpoint(
        DeepgramAsrConfig {
            base_url: format!("ws://{addr}/v1/listen"),
            api_key: expected_key.to_string(),
            model: "nova-3".to_string(),
            endpointing_ms: 300,
            enable_keyterms: true,
        },
        "ja".to_string(),
    );
    cfg.initial_keyterms = vec!["星街すいせい".to_string(), "白雪みぞれ".to_string()];
    cfg.keepalive_interval = Duration::from_millis(120);

    let mut provider = DeepgramProvider::new(cfg, sink.clone());
    let (pcm_tx, pcm_rx) = broadcast::channel::<Arc<AudioChunk>>(PCM_CHANNEL_CAPACITY);
    let (out_tx, mut out_rx) = mpsc::channel::<AsrOutput>(32);

    provider
        .start(PcmSubscription::new(pcm_rx), out_tx)
        .await
        .expect("start DeepgramProvider");

    // Push 1.6s of distinctive 440Hz tone (25,600 samples = 50 chunks of 512 samples).
    let full_audio = generate_tone_samples(440.0, 1_600, 0.45);
    let t_start = Instant::now();
    let base_ts = 1_700_000_000_000_i64;
    for (idx, frame) in full_audio.chunks(OUTPUT_CHUNK_SAMPLES).enumerate() {
        let _ = pcm_tx.send(Arc::new(AudioChunk {
            samples: frame.to_vec(),
            timestamp_ms: base_ts + (idx as i64) * 32,
        }));
    }

    let mut outputs = Vec::new();
    let mut first_partial_ms = None;
    let mut final_ms = None;
    while outputs.len() < 3 {
        let item = tokio::time::timeout(Duration::from_secs(3), out_rx.recv())
            .await
            .expect("receive Deepgram output in time")
            .expect("channel open");
        if item.stage == AsrStage::Partial && first_partial_ms.is_none() {
            first_partial_ms = Some(t_start.elapsed().as_millis());
        }
        if item.stage == AsrStage::Final {
            final_ms = Some(t_start.elapsed().as_millis());
        }
        outputs.push(item);
    }

    // Verify Partial -> Final sequence shares stable utterance_id.
    assert_eq!(outputs[0].stage, AsrStage::Partial);
    assert_eq!(outputs[0].text_ja, "こんにちは");
    assert!(outputs[0].audio_pcm_16k.is_none());

    assert_eq!(outputs[1].stage, AsrStage::Partial);
    assert_eq!(outputs[1].text_ja, "こんにちは、星街");
    assert_eq!(outputs[1].utterance_id, outputs[0].utterance_id);

    assert_eq!(outputs[2].stage, AsrStage::Final);
    assert_eq!(outputs[2].text_ja, "こんにちは、星街すいせいです！");
    assert_eq!(outputs[2].utterance_id, outputs[0].utterance_id);
    assert_eq!(outputs[2].timestamp_ms, base_ts + 200);
    assert_eq!(outputs[2].duration_ms, 1_000);

    // Verify exact 16kHz PCM ring-buffer slice matches [0.20s, 1.20s) of input signal.
    let final_pcm = outputs[2]
        .audio_pcm_16k
        .as_ref()
        .expect("Final must include aligned 16kHz PCM slice");
    assert_eq!(final_pcm.len(), 16_000);
    let expected_slice = &full_audio[3_200..19_200];
    let max_diff = final_pcm
        .iter()
        .zip(expected_slice.iter())
        .fold(0.0_f32, |acc, (&a, &b)| acc.max((a - b).abs()));
    assert!(
        max_diff < 1e-5,
        "ring-buffer PCM slice diverged from input audio: max_diff={max_diff}"
    );

    // Wait during silence so KeepAlive frames are transmitted and connection stays alive.
    tokio::time::sleep(Duration::from_millis(380)).await;
    assert!(
        keepalive_count.load(Ordering::SeqCst) >= 2,
        "expected >=2 KeepAlive frames during silence, got {}",
        keepalive_count.load(Ordering::SeqCst)
    );
    assert_eq!(active_ws.load(Ordering::SeqCst), 1);

    // Graceful teardown sends CloseStream and closes cleanly.
    provider.stop().await.expect("stop DeepgramProvider");
    server_task.await.expect("server exited cleanly");

    assert_eq!(close_stream_count.load(Ordering::SeqCst), 1);
    assert_eq!(active_ws.load(Ordering::SeqCst), 0);

    // Verify handshake query parameters, auth header & keyterms.
    let recorded = handshakes.lock().unwrap();
    assert_eq!(recorded.len(), 1);
    assert_eq!(
        recorded[0].auth_header.as_deref(),
        Some("Token dg_mock_secret_stream_12345")
    );
    assert!(recorded[0].uri.contains("model=nova-3"));
    assert!(recorded[0].uri.contains("language=ja"));
    assert!(recorded[0].uri.contains("encoding=linear16"));
    assert!(recorded[0].uri.contains("sample_rate=16000"));
    assert!(recorded[0].uri.contains("interim_results=true"));
    assert!(recorded[0].uri.contains("punctuate=true"));
    assert!(recorded[0].uri.contains("smart_format=true"));
    assert!(recorded[0].uri.contains("endpointing=300"));
    assert_eq!(
        recorded[0].keyterms,
        vec!["星街すいせい".to_string(), "白雪みぞれ".to_string()]
    );

    let statuses: Vec<AsrConnectionState> = sink.statuses().into_iter().map(|s| s.state).collect();
    assert!(statuses.contains(&AsrConnectionState::Connecting));
    assert!(statuses.contains(&AsrConnectionState::Connected));
    assert_eq!(statuses.last(), Some(&AsrConnectionState::Stopped));

    println!(
        "[T05 Mock Deepgram] first_partial={}ms final={}ms keepalives={} pcm_len={}",
        first_partial_ms.unwrap_or(0),
        final_ms.unwrap_or(0),
        keepalive_count.load(Ordering::SeqCst),
        final_pcm.len()
    );
}

#[tokio::test]
async fn e2e_deepgram_keyterm_rejection_fallback_and_non_nova3_skip() {
    // Subcase A: Server rejects handshake containing `keyterm` with HTTP 400 -> automatic fallback.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen_keyterms = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let seen_srv = Arc::clone(&seen_keyterms);

    let server_task = tokio::spawn(async move {
        for _attempt in 0..2 {
            let (stream, _) = listener.accept().await.unwrap();
            let seen_inner = Arc::clone(&seen_srv);
            let res = accept_hdr_async(stream, |req: &Request, resp: Response| {
                let kts = parse_query_keyterms(&req.uri().to_string());
                let reject = !kts.is_empty();
                seen_inner.lock().unwrap().push(kts);
                if reject {
                    let mut err = ErrorResponse::new(Some(
                        r#"{"err_msg":"keyterm parameter not supported for this model"}"#.to_string(),
                    ));
                    *err.status_mut() = StatusCode::BAD_REQUEST;
                    return Err(err);
                }
                Ok(resp)
            })
            .await;

            if let Ok(ws) = res {
                let (mut sink, mut reader) = ws.split();
                let mut replied = false;
                while let Some(Ok(msg)) = reader.next().await {
                    match msg {
                        Message::Binary(_) if !replied => {
                            replied = true;
                            let frame = serde_json::json!({
                                "type": "Results",
                                "start": 0.0,
                                "duration": 0.32,
                                "is_final": true,
                                "speech_final": true,
                                "channel": { "alternatives": [{ "transcript": "降级重连正常出字" }] }
                            });
                            let _ = sink.send(Message::Text(frame.to_string().into())).await;
                        }
                        Message::Text(t) if t.contains("CloseStream") => {
                            let _ = sink.send(Message::Close(None)).await;
                            break;
                        }
                        Message::Close(_) => break,
                        _ => {}
                    }
                }
                break;
            }
        }
    });

    let mut cfg = DeepgramConfig::from_endpoint(
        DeepgramAsrConfig {
            base_url: format!("ws://{addr}/v1/listen"),
            api_key: "dg_keyterm_fallback_key".to_string(),
            model: "nova-3".to_string(),
            endpointing_ms: 300,
            enable_keyterms: true,
        },
        "ja".to_string(),
    );
    cfg.initial_keyterms = vec!["星街すいせい".to_string()];

    let mut provider = DeepgramProvider::with_noop_sink(cfg);
    let (pcm_tx, pcm_rx) = broadcast::channel::<Arc<AudioChunk>>(PCM_CHANNEL_CAPACITY);
    let (out_tx, mut out_rx) = mpsc::channel::<AsrOutput>(16);

    provider
        .start(PcmSubscription::new(pcm_rx), out_tx)
        .await
        .expect("DeepgramProvider should transparently fall back when keyterm is rejected");

    let tone = generate_tone_samples(330.0, 320, 0.4);
    for frame in tone.chunks(OUTPUT_CHUNK_SAMPLES) {
        let _ = pcm_tx.send(Arc::new(AudioChunk {
            samples: frame.to_vec(),
            timestamp_ms: 1000,
        }));
    }

    let out = tokio::time::timeout(Duration::from_secs(3), out_rx.recv())
        .await
        .expect("receive fallback transcript")
        .expect("channel open");
    assert_eq!(out.stage, AsrStage::Final);
    assert_eq!(out.text_ja, "降级重连正常出字");

    provider.stop().await.unwrap();
    server_task.await.unwrap();

    {
        let attempts = seen_keyterms.lock().unwrap();
        assert_eq!(attempts.len(), 2);
        assert_eq!(attempts[0], vec!["星街すいせい".to_string()]);
        assert!(attempts[1].is_empty(), "fallback retry must omit keyterm");
    }

    // Subcase B: Mid-stream Error frame rejecting keyterm -> auto reconnect without keyterm.
    let listener2 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr2 = listener2.local_addr().unwrap();
    let seen2 = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let seen2_srv = Arc::clone(&seen2);

    let server2 = tokio::spawn(async move {
        for conn_idx in 0..2 {
            let (stream, _) = listener2.accept().await.unwrap();
            let seen_inner = Arc::clone(&seen2_srv);
            let ws = accept_hdr_async(stream, |req: &Request, resp: Response| {
                seen_inner
                    .lock()
                    .unwrap()
                    .push(parse_query_keyterms(&req.uri().to_string()));
                Ok(resp)
            })
            .await
            .unwrap();

            let (mut sink, mut reader) = ws.split();
            if conn_idx == 0 {
                let err_frame = serde_json::json!({
                    "type": "Error",
                    "err_msg": "keyterm parameter unsupported in live stream"
                });
                let _ = sink.send(Message::Text(err_frame.to_string().into())).await;
                let _ = reader.next().await;
            } else {
                let mut sent = false;
                while let Some(Ok(msg)) = reader.next().await {
                    match msg {
                        Message::Binary(_) if !sent => {
                            sent = true;
                            let frame = serde_json::json!({
                                "type": "Results",
                                "start": 0.0,
                                "duration": 0.16,
                                "is_final": true,
                                "speech_final": true,
                                "channel": { "alternatives": [{ "transcript": "运行时降级成功" }] }
                            });
                            let _ = sink.send(Message::Text(frame.to_string().into())).await;
                        }
                        Message::Text(t) if t.contains("CloseStream") => {
                            let _ = sink.send(Message::Close(None)).await;
                            break;
                        }
                        Message::Close(_) => break,
                        _ => {}
                    }
                }
            }
        }
    });

    let mut cfg2 = DeepgramConfig::from_endpoint(
        DeepgramAsrConfig {
            base_url: format!("ws://{addr2}/v1/listen"),
            api_key: "dg_midstream_fallback".to_string(),
            model: "nova-3".to_string(),
            endpointing_ms: 300,
            enable_keyterms: true,
        },
        "ja".to_string(),
    );
    cfg2.initial_keyterms = vec!["白雪みぞれ".to_string()];

    let mut provider2 = DeepgramProvider::with_noop_sink(cfg2);
    let (pcm_tx2, pcm_rx2) = broadcast::channel::<Arc<AudioChunk>>(PCM_CHANNEL_CAPACITY);
    let (out_tx2, mut out_rx2) = mpsc::channel::<AsrOutput>(16);

    provider2
        .start(PcmSubscription::new(pcm_rx2), out_tx2)
        .await
        .unwrap();

    // Give mid-stream Error frame a moment to trigger reconnect, then push audio.
    tokio::time::sleep(Duration::from_millis(120)).await;
    let tone2 = generate_tone_samples(520.0, 256, 0.4);
    for frame in tone2.chunks(OUTPUT_CHUNK_SAMPLES) {
        let _ = pcm_tx2.send(Arc::new(AudioChunk {
            samples: frame.to_vec(),
            timestamp_ms: 2000,
        }));
    }

    let out2 = tokio::time::timeout(Duration::from_secs(3), out_rx2.recv())
        .await
        .expect("receive output after mid-stream degrade")
        .expect("channel open");
    assert_eq!(out2.text_ja, "运行时降级成功");

    provider2.stop().await.unwrap();
    server2.await.unwrap();

    {
        let attempts2 = seen2.lock().unwrap();
        assert_eq!(attempts2.len(), 2);
        assert_eq!(attempts2[0], vec!["白雪みぞれ".to_string()]);
        assert!(attempts2[1].is_empty());
    }

    // Subcase C: Legacy model (`nova-2`) skips keyterms proactively.
    let listener3 = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr3 = listener3.local_addr().unwrap();
    let seen3 = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let seen3_srv = Arc::clone(&seen3);

    let server3 = tokio::spawn(async move {
        let (stream, _) = listener3.accept().await.unwrap();
        let ws = accept_hdr_async(stream, |req: &Request, resp: Response| {
            seen3_srv
                .lock()
                .unwrap()
                .push(parse_query_keyterms(&req.uri().to_string()));
            Ok(resp)
        })
        .await
        .unwrap();
        let (mut sink, mut reader) = ws.split();
        while let Some(Ok(msg)) = reader.next().await {
            if let Message::Text(t) = msg {
                if t.contains("CloseStream") {
                    let _ = sink.send(Message::Close(None)).await;
                    break;
                }
            }
        }
    });

    let mut cfg3 = DeepgramConfig::from_endpoint(
        DeepgramAsrConfig {
            base_url: format!("ws://{addr3}/v1/listen"),
            api_key: "dg_nova2_key".to_string(),
            model: "nova-2".to_string(),
            endpointing_ms: 300,
            enable_keyterms: true,
        },
        "ja".to_string(),
    );
    cfg3.initial_keyterms = vec!["星屑パレット".to_string()];

    let mut provider3 = DeepgramProvider::with_noop_sink(cfg3);
    let (_tx3, rx3) = broadcast::channel::<Arc<AudioChunk>>(PCM_CHANNEL_CAPACITY);
    let (out_tx3, _out_rx3) = mpsc::channel::<AsrOutput>(4);
    provider3
        .start(PcmSubscription::new(rx3), out_tx3)
        .await
        .unwrap();
    provider3.stop().await.unwrap();
    server3.await.unwrap();

    assert_eq!(seen3.lock().unwrap().as_slice(), &[Vec::<String>::new()]);
}

#[tokio::test]
async fn e2e_deepgram_disconnect_backoff_reconnect_and_ring_reset() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let conn_count = Arc::new(AtomicUsize::new(0));
    let conn_srv = Arc::clone(&conn_count);

    let server_task = tokio::spawn(async move {
        for idx in 0..2 {
            let (stream, _) = listener.accept().await.unwrap();
            conn_srv.fetch_add(1, Ordering::SeqCst);
            let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
            let (mut sink, mut reader) = ws.split();

            let mut samples = 0usize;
            while let Some(Ok(msg)) = reader.next().await {
                match msg {
                    Message::Binary(bin) => {
                        samples += bin.len() / 2;
                        if samples >= 8_192 {
                            let label = if idx == 0 {
                                "一回目接続"
                            } else {
                                "再接続後認識"
                            };
                            let frame = serde_json::json!({
                                "type": "Results",
                                "start": 0.0,
                                "duration": 0.50,
                                "is_final": true,
                                "speech_final": true,
                                "channel": { "alternatives": [{ "transcript": label }] }
                            });
                            let _ = sink.send(Message::Text(frame.to_string().into())).await;
                            if idx == 0 {
                                // Abruptly drop first socket to simulate network drop.
                                break;
                            }
                        }
                    }
                    Message::Text(t) if t.contains("CloseStream") => {
                        let _ = sink.send(Message::Close(None)).await;
                        break;
                    }
                    Message::Close(_) => break,
                    _ => {}
                }
            }
        }
    });

    let sink = Arc::new(RecordingSink::new());
    let mut cfg = DeepgramConfig::from_endpoint(
        DeepgramAsrConfig {
            base_url: format!("ws://{addr}/v1/listen"),
            api_key: "dg_reconnect_test".to_string(),
            model: "nova-3".to_string(),
            endpointing_ms: 300,
            enable_keyterms: false,
        },
        "ja".to_string(),
    );
    cfg.reconnect_base_delay = Duration::from_millis(80);
    cfg.reconnect_max_delay = Duration::from_millis(300);

    let mut provider = DeepgramProvider::new(cfg, sink.clone());
    let (pcm_tx, pcm_rx) = broadcast::channel::<Arc<AudioChunk>>(PCM_CHANNEL_CAPACITY);
    let (out_tx, mut out_rx) = mpsc::channel::<AsrOutput>(16);

    provider
        .start(PcmSubscription::new(pcm_rx), out_tx)
        .await
        .unwrap();

    // First utterance (440Hz).
    let audio1 = generate_tone_samples(440.0, 640, 0.4);
    for (i, frame) in audio1.chunks(OUTPUT_CHUNK_SAMPLES).enumerate() {
        let _ = pcm_tx.send(Arc::new(AudioChunk {
            samples: frame.to_vec(),
            timestamp_ms: 10_000 + (i as i64) * 32,
        }));
    }

    let first = tokio::time::timeout(Duration::from_secs(3), out_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.text_ja, "一回目接続");

    // Wait for reconnect to complete.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while conn_count.load(Ordering::SeqCst) < 2 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(30)).await;
    }
    assert_eq!(conn_count.load(Ordering::SeqCst), 2);
    // Give supervisor a brief tick to enter connected read loop.
    tokio::time::sleep(Duration::from_millis(40)).await;

    // Second utterance (880Hz) after reconnect -> ring buffer must reset cleanly.
    let audio2 = generate_tone_samples(880.0, 640, 0.4);
    for (i, frame) in audio2.chunks(OUTPUT_CHUNK_SAMPLES).enumerate() {
        let _ = pcm_tx.send(Arc::new(AudioChunk {
            samples: frame.to_vec(),
            timestamp_ms: 20_000 + (i as i64) * 32,
        }));
    }

    let second = tokio::time::timeout(Duration::from_secs(3), out_rx.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(second.text_ja, "再接続後認識");
    assert_eq!(second.timestamp_ms, 20_000);
    let pcm2 = second.audio_pcm_16k.as_ref().expect("second Final PCM");
    assert_eq!(pcm2.len(), 8_000);
    let max_diff = pcm2
        .iter()
        .zip(audio2[..8_000].iter())
        .fold(0.0_f32, |acc, (&a, &b)| acc.max((a - b).abs()));
    assert!(max_diff < 1e-5, "reconnected ring buffer misaligned: {max_diff}");

    provider.stop().await.unwrap();
    server_task.await.unwrap();

    let states: Vec<AsrConnectionState> = sink.statuses().into_iter().map(|s| s.state).collect();
    assert!(states.contains(&AsrConnectionState::Reconnecting));
    assert!(
        states
            .iter()
            .filter(|&&s| s == AsrConnectionState::Connected)
            .count()
            >= 2
    );
}

#[derive(Debug, Clone)]
struct RecordedMultipartRequest {
    path: String,
    auth: Option<String>,
    fields: HashMap<String, String>,
    wav_sample_rate: u32,
    wav_channels: u16,
    wav_samples: usize,
}

async fn read_http_request(
    socket: &mut tokio::net::TcpStream,
) -> (String, HashMap<String, String>, Vec<u8>) {
    let mut buf = Vec::with_capacity(65_536);
    let mut tmp = [0_u8; 4096];
    let header_end;
    loop {
        let n = socket.read(&mut tmp).await.unwrap();
        assert!(n > 0, "unexpected EOF before HTTP headers");
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = find_subslice(&buf, b"\r\n\r\n") {
            header_end = pos + 4;
            break;
        }
    }

    let header_str = String::from_utf8_lossy(&buf[..header_end - 4]);
    let mut lines = header_str.lines();
    let request_line = lines.next().unwrap_or("");
    let path = request_line
        .split_whitespace()
        .nth(1)
        .unwrap_or("")
        .to_string();

    let mut headers = HashMap::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.insert(k.trim().to_ascii_lowercase(), v.trim().to_string());
        }
    }

    let content_len: usize = headers
        .get("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    while buf.len() - header_end < content_len {
        let n = socket.read(&mut tmp).await.unwrap();
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
    }

    let body = buf[header_end..header_end + content_len.min(buf.len() - header_end)].to_vec();
    (path, headers, body)
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn parse_multipart(
    content_type: &str,
    body: &[u8],
) -> (HashMap<String, String>, Option<Vec<u8>>) {
    let boundary = content_type
        .split(';')
        .find_map(|p| p.trim().strip_prefix("boundary="))
        .expect("multipart boundary header")
        .trim_matches('"');
    let delimiter = format!("--{boundary}").into_bytes();

    let mut fields = HashMap::new();
    let mut file_bytes = None;

    let mut pos = 0;
    while let Some(rel) = find_subslice(&body[pos..], &delimiter) {
        let part_start = pos + rel + delimiter.len();
        if body[part_start..].starts_with(b"--") {
            break;
        }
        let part_start = if body[part_start..].starts_with(b"\r\n") {
            part_start + 2
        } else {
            part_start
        };
        let next_rel = find_subslice(&body[part_start..], &delimiter).unwrap_or(body.len() - part_start);
        let mut part = &body[part_start..part_start + next_rel];
        if part.ends_with(b"\r\n") {
            part = &part[..part.len() - 2];
        }

        if let Some(hdr_sep) = find_subslice(part, b"\r\n\r\n") {
            let hdr_text = String::from_utf8_lossy(&part[..hdr_sep]);
            let data = &part[hdr_sep + 4..];
            if let Some(name) = extract_disposition_name(&hdr_text) {
                if name == "file" {
                    file_bytes = Some(data.to_vec());
                } else {
                    fields.insert(name, String::from_utf8_lossy(data).into_owned());
                }
            }
        }
        pos = part_start + next_rel;
    }

    (fields, file_bytes)
}

fn extract_disposition_name(headers: &str) -> Option<String> {
    for line in headers.lines() {
        if line.to_ascii_lowercase().starts_with("content-disposition:") {
            if let Some(idx) = line.find("name=\"") {
                let rest = &line[idx + 6..];
                if let Some(end) = rest.find('"') {
                    return Some(rest[..end].to_string());
                }
            }
        }
    }
    None
}

async fn write_http_json_response(
    socket: &mut tokio::net::TcpStream,
    status: u16,
    reason: &str,
    json_body: &str,
) {
    let resp = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        json_body.len(),
        json_body
    );
    let _ = socket.write_all(resp.as_bytes()).await;
    let _ = socket.shutdown().await;
}

#[tokio::test]
async fn e2e_openai_compat_vad_wav_upload_and_glossary_prompt() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let recorded = Arc::new(Mutex::new(Vec::<RecordedMultipartRequest>::new()));
    let rec_srv = Arc::clone(&recorded);

    let server_task = tokio::spawn(async move {
        for idx in 0..2 {
            let (mut socket, _) = listener.accept().await.unwrap();
            let (path, headers, body) = read_http_request(&mut socket).await;
            let content_type = headers.get("content-type").cloned().unwrap_or_default();
            let (fields, file_bytes) = parse_multipart(&content_type, &body);
            let wav = file_bytes.expect("multipart must contain WAV file");
            let reader = WavReader::new(Cursor::new(wav)).expect("valid 16kHz WAV payload");
            let spec = reader.spec();
            let wav_samples = reader.len() as usize;

            rec_srv.lock().unwrap().push(RecordedMultipartRequest {
                path,
                auth: headers.get("authorization").cloned(),
                fields,
                wav_sample_rate: spec.sample_rate,
                wav_channels: spec.channels,
                wav_samples,
            });

            let text = if idx == 0 {
                "星街すいせいのライブ最高だった！"
            } else {
                "星屑パレットの新曲も楽しみ！"
            };
            let body_json = serde_json::json!({ "text": text }).to_string();
            write_http_json_response(&mut socket, 200, "OK", &body_json).await;
        }
    });

    // Real Japanese human speech synthesized via Windows SAPI -> drives real Silero VAD V5.
    let speech1 = synthesize_japanese_speech_16k("こんにちは、星街すいせいのライブ最高だったよ。");
    let speech2 = synthesize_japanese_speech_16k("星屑パレットの新曲もとても楽しみですね。");

    let db_dir = tempdir().unwrap();
    let db = Database::open(&db_dir.path().join("glossary.db")).unwrap();
    let glossary = GlossaryStore::new(db);
    let profile = glossary
        .create_profile("偶像测试".to_string(), "T05 OpenAI prompt".to_string())
        .unwrap();
    glossary
        .upsert_entry(UpsertGlossaryEntryInput {
            id: None,
            profile_id: profile.id.clone(),
            term: "星街すいせい".to_string(),
            reading: Some("ほしまちすいせい".to_string()),
            translation: "星街彗星".to_string(),
            category: Some("member".to_string()),
            note: None,
            enabled: true,
        })
        .unwrap();
    glossary.set_active_profile(Some(profile.id)).unwrap();
    let initial_prompt = glossary.format_for_whisper_prompt(180).unwrap();

    let mut cfg = OpenAiCompatConfig::from_endpoint(
        OpenAiAsrConfig {
            base_url: format!("http://{addr}/v1"),
            api_key: "sk_mock_openai_secret_777".to_string(),
            model: "whisper-large-v3-turbo".to_string(),
            timeout_ms: 10_000,
        },
        "ja".to_string(),
        VadSettings::default(),
    );
    cfg.initial_glossary_prompt = initial_prompt;

    let mut provider = OpenAiCompatProvider::with_noop_sink(cfg);
    let (pcm_tx, pcm_rx) = broadcast::channel::<Arc<AudioChunk>>(PCM_CHANNEL_CAPACITY);
    let (out_tx, mut out_rx) = mpsc::channel::<AsrOutput>(16);

    provider
        .start(PcmSubscription::new(pcm_rx), out_tx)
        .await
        .expect("start OpenAiCompatProvider");

    // Push utterance 1 + 900ms silence so Silero VAD finalizes cleanly.
    let mut ts_ms = 50_000_i64;
    for frame in speech1.chunks(OUTPUT_CHUNK_SAMPLES) {
        let mut padded = frame.to_vec();
        padded.resize(OUTPUT_CHUNK_SAMPLES, 0.0);
        let _ = pcm_tx.send(Arc::new(AudioChunk {
            samples: padded,
            timestamp_ms: ts_ms,
        }));
        ts_ms += 32;
    }
    for _ in 0..30 {
        let _ = pcm_tx.send(Arc::new(AudioChunk {
            samples: vec![0.0; OUTPUT_CHUNK_SAMPLES],
            timestamp_ms: ts_ms,
        }));
        ts_ms += 32;
    }

    let out1 = tokio::time::timeout(Duration::from_secs(10), out_rx.recv())
        .await
        .expect("receive OpenAI Final 1")
        .expect("channel open");
    assert_eq!(out1.stage, AsrStage::Final);
    assert_eq!(out1.text_ja, "星街すいせいのライブ最高だった！");
    assert!(out1.audio_pcm_16k.as_ref().is_some_and(|v| !v.is_empty()));

    // Hot-update glossary prompt before utterance 2.
    provider
        .update_glossary_prompt("星屑パレット（ほしくずぱれっと）".to_string())
        .await
        .unwrap();

    for frame in speech2.chunks(OUTPUT_CHUNK_SAMPLES) {
        let mut padded = frame.to_vec();
        padded.resize(OUTPUT_CHUNK_SAMPLES, 0.0);
        let _ = pcm_tx.send(Arc::new(AudioChunk {
            samples: padded,
            timestamp_ms: ts_ms,
        }));
        ts_ms += 32;
    }
    for _ in 0..30 {
        let _ = pcm_tx.send(Arc::new(AudioChunk {
            samples: vec![0.0; OUTPUT_CHUNK_SAMPLES],
            timestamp_ms: ts_ms,
        }));
        ts_ms += 32;
    }

    let out2 = tokio::time::timeout(Duration::from_secs(10), out_rx.recv())
        .await
        .expect("receive OpenAI Final 2")
        .expect("channel open");
    assert_eq!(out2.stage, AsrStage::Final);
    assert_eq!(out2.text_ja, "星屑パレットの新曲も楽しみ！");
    assert!(out2.audio_pcm_16k.as_ref().is_some_and(|v| !v.is_empty()));

    provider.stop().await.expect("stop OpenAiCompatProvider");
    server_task.await.unwrap();

    let reqs = recorded.lock().unwrap();
    assert_eq!(reqs.len(), 2);

    assert_eq!(reqs[0].path, "/v1/audio/transcriptions");
    assert_eq!(
        reqs[0].auth.as_deref(),
        Some("Bearer sk_mock_openai_secret_777")
    );
    assert_eq!(
        reqs[0].fields.get("model").map(String::as_str),
        Some("whisper-large-v3-turbo")
    );
    assert_eq!(reqs[0].fields.get("language").map(String::as_str), Some("ja"));
    assert_eq!(
        reqs[0].fields.get("prompt").map(String::as_str),
        Some("星街すいせい（ほしまちすいせい）")
    );
    assert_eq!(reqs[0].wav_sample_rate, 16_000);
    assert_eq!(reqs[0].wav_channels, 1);
    assert!(reqs[0].wav_samples >= 4_000);

    assert_eq!(
        reqs[1].fields.get("prompt").map(String::as_str),
        Some("星屑パレット（ほしくずぱれっと）")
    );
}

#[tokio::test]
async fn e2e_connection_tests_manager_hot_switch_no_leak_and_redaction() {
    // 1. Mock Deepgram WS server supporting both valid key and 401 rejection, tracking live sockets.
    let dg_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dg_addr = dg_listener.local_addr().unwrap();
    let dg_active_ws = Arc::new(AtomicUsize::new(0));
    let dg_close_streams = Arc::new(AtomicUsize::new(0));

    let valid_dg_key = "dg_secret_never_leak_8848";
    let bad_dg_key = "dg_wrong_secret_never_leak_4010";

    let dg_active_srv = Arc::clone(&dg_active_ws);
    let dg_close_srv = Arc::clone(&dg_close_streams);
    let dg_server = tokio::spawn(async move {
        while let Ok((stream, _)) = dg_listener.accept().await {
            let active = Arc::clone(&dg_active_srv);
            let closes = Arc::clone(&dg_close_srv);
            tokio::spawn(async move {
                let res = accept_hdr_async(stream, |req: &Request, resp: Response| {
                    let auth = req
                        .headers()
                        .get("authorization")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("");
                    if auth != format!("Token {valid_dg_key}") {
                        let mut err = ErrorResponse::new(Some(format!(
                            "Invalid credentials for header Authorization: {auth}"
                        )));
                        *err.status_mut() = StatusCode::UNAUTHORIZED;
                        return Err(err);
                    }
                    Ok(resp)
                })
                .await;

                if let Ok(ws) = res {
                    active.fetch_add(1, Ordering::SeqCst);
                    let (mut sink, mut reader) = ws.split();
                    while let Some(Ok(msg)) = reader.next().await {
                        match msg {
                            Message::Text(t) if t.contains("CloseStream") => {
                                closes.fetch_add(1, Ordering::SeqCst);
                                let _ = sink.send(Message::Close(None)).await;
                                break;
                            }
                            Message::Close(_) => break,
                            _ => {}
                        }
                    }
                    active.fetch_sub(1, Ordering::SeqCst);
                }
            });
        }
    });

    // 2. Mock OpenAI HTTP server verifying 401, 404, and 200 responses.
    let oa_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let oa_addr = oa_listener.local_addr().unwrap();
    let valid_oa_key = "sk_secret_never_leak_9921";
    let bad_oa_key = "sk_bad_secret_never_leak_4019";

    let oa_server = tokio::spawn(async move {
        while let Ok((mut socket, _)) = oa_listener.accept().await {
            tokio::spawn(async move {
                let (_path, headers, body) = read_http_request(&mut socket).await;
                let auth = headers.get("authorization").cloned().unwrap_or_default();
                if auth != format!("Bearer {valid_oa_key}") {
                    let msg = serde_json::json!({
                        "error": { "message": format!("Incorrect API key provided: {bad_oa_key}") }
                    })
                    .to_string();
                    write_http_json_response(&mut socket, 401, "Unauthorized", &msg).await;
                    return;
                }
                let ct = headers.get("content-type").cloned().unwrap_or_default();
                let (fields, _) = parse_multipart(&ct, &body);
                if fields.get("model").map(String::as_str) == Some("non-existent-model") {
                    let msg = r#"{"error":{"message":"The model `non-existent-model` does not exist"}}"#;
                    write_http_json_response(&mut socket, 404, "Not Found", msg).await;
                    return;
                }
                write_http_json_response(&mut socket, 200, "OK", r#"{"text":""}"#).await;
            });
        }
    });

    // 3. Test cloud connectivity diagnostics and secret redaction.
    let bad_dg_res = test_deepgram_connection(
        &DeepgramAsrConfig {
            base_url: format!("ws://{dg_addr}/v1/listen"),
            api_key: bad_dg_key.to_string(),
            model: "nova-3".to_string(),
            endpointing_ms: 300,
            enable_keyterms: false,
        },
        "ja",
        &[],
    )
    .await;
    assert!(!bad_dg_res.ok);
    assert_eq!(bad_dg_res.status_code, Some(401));
    assert!(bad_dg_res.message.contains("鉴权失败"));
    assert!(
        !bad_dg_res.message.contains(bad_dg_key),
        "error message leaked Deepgram API key: {}",
        bad_dg_res.message
    );

    let ok_dg_res = test_deepgram_connection(
        &DeepgramAsrConfig {
            base_url: format!("ws://{dg_addr}/v1/listen"),
            api_key: valid_dg_key.to_string(),
            model: "nova-3".to_string(),
            endpointing_ms: 300,
            enable_keyterms: true,
        },
        "ja",
        &["星街すいせい".to_string()],
    )
    .await;
    assert!(ok_dg_res.ok, "Deepgram valid probe failed: {:?}", ok_dg_res);
    assert_eq!(ok_dg_res.status_code, Some(101));

    let bad_oa_res = test_openai_compat_connection(
        &OpenAiAsrConfig {
            base_url: format!("http://{oa_addr}/v1"),
            api_key: bad_oa_key.to_string(),
            model: "whisper-1".to_string(),
            timeout_ms: 5_000,
        },
        "ja",
    )
    .await;
    assert!(!bad_oa_res.ok);
    assert_eq!(bad_oa_res.status_code, Some(401));
    assert!(bad_oa_res.message.contains("鉴权失败"));
    assert!(
        !bad_oa_res.message.contains(bad_oa_key),
        "error message leaked OpenAI API key: {}",
        bad_oa_res.message
    );

    let missing_model_res = test_openai_compat_connection(
        &OpenAiAsrConfig {
            base_url: format!("http://{oa_addr}/v1"),
            api_key: valid_oa_key.to_string(),
            model: "non-existent-model".to_string(),
            timeout_ms: 5_000,
        },
        "ja",
    )
    .await;
    assert!(!missing_model_res.ok);
    assert_eq!(missing_model_res.status_code, Some(404));

    let ok_oa_res = test_openai_compat_connection(
        &OpenAiAsrConfig {
            base_url: format!("http://{oa_addr}/v1"),
            api_key: valid_oa_key.to_string(),
            model: "whisper-1".to_string(),
            timeout_ms: 5_000,
        },
        "ja",
    )
    .await;
    assert!(ok_oa_res.ok, "OpenAI valid probe failed: {:?}", ok_oa_res);
    assert_eq!(ok_oa_res.status_code, Some(200));

    // Verify URL & text redaction directly on secrets.
    let redacted_url = sanitize_url_for_log(&format!(
        "wss://api.deepgram.com/v1/listen?token={valid_dg_key}&model=nova-3"
    ));
    assert!(!redacted_url.contains(valid_dg_key));
    let redacted_hdr = redact_secret_text(
        &format!("Authorization: Token {valid_dg_key} / Bearer {valid_oa_key}"),
        &[valid_dg_key, valid_oa_key],
    );
    assert!(!redacted_hdr.contains(valid_dg_key));
    assert!(!redacted_hdr.contains(valid_oa_key));

    // 4. Test AsrManager repeated hot-switching between Deepgram <-> OpenAI-Compatible with zero leaks.
    let tmp = tempdir().unwrap();
    let cfg_store = Arc::new(ConfigStore::load_or_init(tmp.path().join("config.json")).unwrap());
    let mut cfg = cfg_store.get().unwrap();
    cfg.asr.provider = AsrProviderKind::Deepgram;
    cfg.asr.deepgram.base_url = format!("ws://{dg_addr}/v1/listen");
    cfg.asr.deepgram.api_key = valid_dg_key.to_string();
    cfg.asr.deepgram.model = "nova-3".to_string();
    cfg.asr.openai_compat.base_url = format!("http://{oa_addr}/v1");
    cfg.asr.openai_compat.api_key = valid_oa_key.to_string();
    cfg.asr.openai_compat.model = "whisper-1".to_string();
    cfg_store.update(cfg).unwrap();

    let db = Database::open(&tmp.path().join("app.db")).unwrap();
    let glossary = GlossaryStore::new(db);
    let sink = Arc::new(RecordingSink::new());
    let manager = AsrManager::new(tmp.path().join("models"), cfg_store.clone(), sink.clone()).unwrap();
    let audio = MockAudioCapture::new();

    // Also test manager's own test_cloud_connection entry point.
    let mgr_dg_test = manager
        .test_cloud_connection("deepgram", &glossary)
        .await
        .unwrap();
    assert!(mgr_dg_test.ok);
    let mgr_oa_test = manager
        .test_cloud_connection("openai_compatible", &glossary)
        .await
        .unwrap();
    assert!(mgr_oa_test.ok);
    assert!(manager
        .test_cloud_connection("local_whisper", &glossary)
        .await
        .is_err());

    // Start Deepgram through manager.
    let started = manager
        .start(audio.subscribe_pcm(), &glossary, None, None, None)
        .await
        .unwrap();
    assert_eq!(started, AsrProviderKind::Deepgram);
    assert_eq!(audio.receiver_count(), 1);
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(dg_active_ws.load(Ordering::SeqCst), 1);

    let closes_before = dg_close_streams.load(Ordering::SeqCst);

    // Repeatedly hot-switch: Deepgram -> OpenAI -> Deepgram -> OpenAI -> Deepgram.
    for round in 0..2 {
        let (k1, persisted1) = manager
            .switch_provider("openai_compatible", &audio, &glossary)
            .await
            .expect("hot-switch to openai_compatible");
        assert_eq!(k1, AsrProviderKind::OpenaiCompat);
        assert_eq!(persisted1.asr.provider, AsrProviderKind::OpenaiCompat);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(
            dg_active_ws.load(Ordering::SeqCst),
            0,
            "round {round}: Deepgram WebSocket leaked after switch to OpenAI"
        );
        assert_eq!(
            audio.receiver_count(),
            1,
            "round {round}: audio PCM subscriber count leaked"
        );

        let (k2, persisted2) = manager
            .switch_provider("deepgram", &audio, &glossary)
            .await
            .expect("hot-switch back to deepgram");
        assert_eq!(k2, AsrProviderKind::Deepgram);
        assert_eq!(persisted2.asr.provider, AsrProviderKind::Deepgram);
        tokio::time::sleep(Duration::from_millis(50)).await;
        assert_eq!(dg_active_ws.load(Ordering::SeqCst), 1);
        assert_eq!(audio.receiver_count(), 1);
    }

    // Switching to an unconfigured local_whisper while Deepgram is running must cleanly close
    // the previous WebSocket, roll back to Deepgram without corrupting persisted config, and
    // leave zero leaked subscribers/connections after rollback and subsequent stop.
    let failed_local = manager
        .switch_provider("local_whisper", &audio, &glossary)
        .await;
    assert!(
        failed_local.is_err(),
        "switching to missing local model should report an actionable error"
    );
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(
        cfg_store.get().unwrap().asr.provider,
        AsrProviderKind::Deepgram,
        "persisted ASR provider must not be overwritten when switch fails"
    );
    assert_eq!(
        manager.active_provider().await,
        Some(AsrProviderKind::Deepgram),
        "active ASR session should roll back to previous provider on failed switch"
    );
    assert_eq!(
        audio.receiver_count(),
        1,
        "exactly one PCM subscription should remain after rollback"
    );
    assert_eq!(
        dg_active_ws.load(Ordering::SeqCst),
        1,
        "exactly one Deepgram WebSocket should remain after rollback"
    );
    assert!(
        dg_close_streams.load(Ordering::SeqCst) >= closes_before + 3,
        "expected CloseStream on every Deepgram teardown"
    );

    manager.stop().await.unwrap();
    tokio::time::sleep(Duration::from_millis(50)).await;
    assert_eq!(audio.receiver_count(), 0);
    assert_eq!(dg_active_ws.load(Ordering::SeqCst), 0);

    dg_server.abort();
    oa_server.abort();
}

#[tokio::test(flavor = "current_thread")]
async fn e2e_tracing_logs_redact_secrets_and_single_thread_drop_is_deadlock_free() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let secret_dg_key = "dg_trace_secret_987654321";

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let ws = accept_hdr_async(stream, |_req: &Request, resp: Response| Ok(resp))
            .await
            .unwrap();
        let (mut sink, mut reader) = ws.split();
        while let Some(Ok(msg)) = reader.next().await {
            if let Message::Text(t) = msg {
                if t.contains("CloseStream") {
                    let _ = sink.send(Message::Close(None)).await;
                    break;
                }
            }
        }
    });

    #[derive(Clone)]
    struct SharedBufWriter(Arc<Mutex<Vec<u8>>>);
    impl std::io::Write for SharedBufWriter {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            self.0.lock().unwrap().extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }

    static GLOBAL_LOG_BUF: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    let log_buf = GLOBAL_LOG_BUF
        .get_or_init(|| {
            let buf = Arc::new(Mutex::new(Vec::<u8>::new()));
            let writer = SharedBufWriter(Arc::clone(&buf));
            let subscriber = tracing_subscriber::fmt()
                .with_max_level(tracing::Level::DEBUG)
                .with_ansi(false)
                .with_writer(move || writer.clone())
                .finish();
            let _ = tracing::subscriber::set_global_default(subscriber);
            buf
        })
        .clone();
    let start_offset = log_buf.lock().unwrap().len();

    let cfg = DeepgramConfig::from_endpoint(
        DeepgramAsrConfig {
            base_url: format!("ws://{addr}/v1/listen?token={secret_dg_key}"),
            api_key: secret_dg_key.to_string(),
            model: "nova-3".to_string(),
            endpointing_ms: 300,
            enable_keyterms: false,
        },
        "ja".to_string(),
    );
    let mut dg = DeepgramProvider::with_noop_sink(cfg);
    let (_tx, rx) = broadcast::channel::<Arc<AudioChunk>>(PCM_CHANNEL_CAPACITY);
    let (out_tx, _out_rx) = mpsc::channel::<AsrOutput>(4);
    dg.start(PcmSubscription::new(rx), out_tx).await.unwrap();
    dg.stop().await.unwrap();
    server.await.unwrap();

    // Also verify dropping an active OpenAiCompatProvider on a single-threaded Tokio runtime
    // completes immediately without deadlock.
    let drop_t0 = Instant::now();
    {
        let oa_cfg = OpenAiCompatConfig::from_endpoint(
            OpenAiAsrConfig {
                base_url: "http://127.0.0.1:1/v1".to_string(),
                api_key: "sk_drop_secret_55555".to_string(),
                model: "whisper-1".to_string(),
                timeout_ms: 5_000,
            },
            "ja".to_string(),
            VadSettings::default(),
        );
        let mut oa = OpenAiCompatProvider::with_noop_sink(oa_cfg);
        let (_tx2, rx2) = broadcast::channel::<Arc<AudioChunk>>(PCM_CHANNEL_CAPACITY);
        let (out_tx2, _out_rx2) = mpsc::channel::<AsrOutput>(4);
        oa.start(PcmSubscription::new(rx2), out_tx2).await.unwrap();
        drop(oa);
    }
    assert!(
        drop_t0.elapsed() < Duration::from_secs(3),
        "single-thread Tokio drop of OpenAiCompatProvider took too long"
    );

    let logs = {
        let guard = log_buf.lock().unwrap();
        String::from_utf8_lossy(&guard[start_offset..]).into_owned()
    };
    assert!(!logs.is_empty(), "expected tracing logs to be captured");
    assert!(
        !logs.contains(secret_dg_key),
        "Deepgram API key leaked into tracing logs:\n{logs}"
    );
    assert!(
        !logs.contains("sk_drop_secret_55555"),
        "OpenAI API key leaked into tracing logs:\n{logs}"
    );
    assert!(
        logs.contains("REDACTED"),
        "expected sanitized token marker in captured URL log:\n{logs}"
    );
}

/// Real public-internet TLS & cloud endpoint verification test.
/// Runs with `cargo test --manifest-path src-tauri/Cargo.toml --test asr_cloud_e2e e2e_live_public_cloud_tls_probe -- --ignored --nocapture`.
#[tokio::test]
#[ignore]
async fn e2e_live_public_cloud_tls_probe() {
    let dg_key = std::env::var("DEEPGRAM_API_KEY").unwrap_or_default();
    let oa_key = std::env::var("OPENAI_API_KEY").unwrap_or_default();

    let dg_probe_key = if dg_key.is_empty() {
        "dg_invalid_probe_key_t05_tls_check".to_string()
    } else {
        dg_key.clone()
    };

    let dg_res = test_deepgram_connection(
        &DeepgramAsrConfig {
            base_url: "wss://api.deepgram.com/v1/listen".to_string(),
            api_key: dg_probe_key.clone(),
            model: "nova-3".to_string(),
            endpointing_ms: 300,
            enable_keyterms: true,
        },
        "ja",
        &["星街すいせい".to_string()],
    )
    .await;
    println!("[T05 Live TLS] Deepgram probe result: {dg_res:?}");
    assert!(!dg_res.message.contains(&dg_probe_key));
    if dg_key.is_empty() {
        assert!(!dg_res.ok);
        assert_eq!(
            dg_res.status_code,
            Some(401),
            "expected live Deepgram WSS TLS handshake + HTTP 401 rejection, got: {dg_res:?}"
        );
    } else {
        assert!(dg_res.ok, "valid DEEPGRAM_API_KEY failed: {dg_res:?}");
    }

    let oa_probe_key = if oa_key.is_empty() {
        "sk-invalid-probe-key-t05-tls-check".to_string()
    } else {
        oa_key.clone()
    };
    let oa_res = test_openai_compat_connection(
        &OpenAiAsrConfig {
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: oa_probe_key.clone(),
            model: "whisper-1".to_string(),
            timeout_ms: 15_000,
        },
        "ja",
    )
    .await;
    println!("[T05 Live TLS] OpenAI probe result: {oa_res:?}");
    assert!(!oa_res.message.contains(&oa_probe_key));
    if oa_key.is_empty() {
        assert!(!oa_res.ok);
        assert_eq!(
            oa_res.status_code,
            Some(401),
            "expected live OpenAI HTTPS TLS handshake + HTTP 401 rejection, got: {oa_res:?}"
        );
    } else {
        assert!(oa_res.ok, "valid OPENAI_API_KEY failed: {oa_res:?}");
    }
}

/// Real Windows WASAPI system-audio loopback playback -> Cloud ASR (Deepgram WS + OpenAI-Compat
/// HTTP with real Silero VAD V5) verification.
#[tokio::test]
#[ignore]
async fn e2e_wasapi_loopback_to_cloud_asr_pipeline() {
    use kotobalive_lib::audio::{create_audio_capture, NoopEventSink};

    // Synthesize a spoken Japanese WAV file to play through Windows default speaker.
    let wav_dir = tempdir().unwrap();
    let wav_path = wav_dir.path().join("ja_live_probe.wav");
    let wav_str = wav_path.to_string_lossy().replace('\'', "''");
    let synth_script = format!(
        concat!(
            "Add-Type -AssemblyName System.Speech; ",
            "$s = New-Object System.Speech.Synthesis.SpeechSynthesizer; ",
            "$ja = $s.GetInstalledVoices() | Where-Object {{ $_.VoiceInfo.Culture.Name -eq 'ja-JP' }} | Select-Object -First 1; ",
            "if ($ja) {{ $s.SelectVoice($ja.VoiceInfo.Name) }}; ",
            "$s.SetOutputToWaveFile('{wav_str}'); ",
            "$s.Speak('こんばんは、今日は渋谷のライブに来てくれてありがとう！'); ",
            "$s.Dispose();"
        ),
        wav_str = wav_str
    );
    let synth_status = std::process::Command::new("powershell")
        .args(["-NoProfile", "-Command", &synth_script])
        .status()
        .expect("synthesize WAV");
    assert!(synth_status.success());

    // Local mock Deepgram WS server echoing Partial + Final once live WASAPI PCM arrives.
    let dg_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dg_addr = dg_listener.local_addr().unwrap();
    let dg_srv = tokio::spawn(async move {
        let (stream, _) = dg_listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let (mut sink, mut reader) = ws.split();
        let mut total_samples = 0usize;
        let mut sent_partial = false;
        let mut sent_final = false;
        while let Some(Ok(msg)) = reader.next().await {
            match msg {
                Message::Binary(bin) => {
                    total_samples += bin.len() / 2;
                    if !sent_partial && total_samples >= 8_000 {
                        sent_partial = true;
                        let frame = serde_json::json!({
                            "type": "Results",
                            "start": 0.0,
                            "duration": 0.5,
                            "is_final": false,
                            "speech_final": false,
                            "channel": { "alternatives": [{ "transcript": "こんばんは、今日は渋谷の" }] }
                        });
                        let _ = sink.send(Message::Text(frame.to_string().into())).await;
                    }
                    if !sent_final && total_samples >= 24_000 {
                        sent_final = true;
                        let frame = serde_json::json!({
                            "type": "Results",
                            "start": 0.0,
                            "duration": 1.5,
                            "is_final": true,
                            "speech_final": true,
                            "channel": { "alternatives": [{ "transcript": "こんばんは、今日は渋谷のライブに来てくれてありがとう！" }] }
                        });
                        let _ = sink.send(Message::Text(frame.to_string().into())).await;
                    }
                }
                Message::Text(t) if t.contains("CloseStream") => {
                    let _ = sink.send(Message::Close(None)).await;
                    break;
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    });

    let audio = create_audio_capture(Arc::new(NoopEventSink));
    let sub = audio.subscribe_pcm();
    audio
        .start_capture(AudioSourceMode::SystemDevice { device_id: None }, false)
        .expect("start WASAPI system loopback");

    let cfg = DeepgramConfig::from_endpoint(
        DeepgramAsrConfig {
            base_url: format!("ws://{dg_addr}/v1/listen"),
            api_key: "dg_wasapi_live_key".to_string(),
            model: "nova-3".to_string(),
            endpointing_ms: 300,
            enable_keyterms: false,
        },
        "ja".to_string(),
    );
    let mut provider = DeepgramProvider::with_noop_sink(cfg);
    let (out_tx, mut out_rx) = mpsc::channel::<AsrOutput>(16);
    provider.start(sub, out_tx).await.expect("start Deepgram");

    let play_wav = wav_path.to_string_lossy().to_string();
    let t0 = Instant::now();
    let play_handle = tokio::task::spawn_blocking(move || {
        let script = format!(
            "$p = New-Object System.Media.SoundPlayer '{}'; $p.PlaySync();",
            play_wav.replace('\'', "''")
        );
        std::process::Command::new("powershell")
            .args(["-NoProfile", "-Command", &script])
            .status()
    });

    let mut partials = 0usize;
    let mut final_out: Option<AsrOutput> = None;
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    while tokio::time::Instant::now() < deadline && final_out.is_none() {
        if let Ok(Some(item)) = tokio::time::timeout(Duration::from_secs(4), out_rx.recv()).await {
            match item.stage {
                AsrStage::Partial => {
                    partials += 1;
                    println!(
                        "[T05 WASAPI->Deepgram] Partial at {}ms: {}",
                        t0.elapsed().as_millis(),
                        item.text_ja
                    );
                }
                AsrStage::Final => {
                    println!(
                        "[T05 WASAPI->Deepgram] Final at {}ms: pcm_samples={} text={}",
                        t0.elapsed().as_millis(),
                        item.audio_pcm_16k.as_ref().map_or(0, Vec::len),
                        item.text_ja
                    );
                    final_out = Some(item);
                }
            }
        }
    }

    let play_status = play_handle.await.unwrap().expect("WAV playback");
    assert!(play_status.success());

    provider.stop().await.expect("stop Deepgram");
    let _ = audio.stop_capture();
    dg_srv.await.unwrap();

    assert!(partials >= 1, "expected Partial from live WASAPI loopback");
    let final_item = final_out.expect("expected Final from live WASAPI loopback");
    let pcm = final_item.audio_pcm_16k.expect("Final must contain PCM slice");
    assert_eq!(pcm.len(), 24_000);
    let peak = pcm.iter().fold(0.0_f32, |a, &s| a.max(s.abs()));
    assert!(
        peak > 0.01,
        "captured WASAPI Final PCM slice should contain real audio energy (peak={peak})"
    );
}

#[tokio::test]
async fn e2e_stop_preserves_close_stream_final_and_unblocks_stalled_downstream() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let ws = tokio_tungstenite::accept_async(stream).await.unwrap();
        let (mut sink, mut reader) = ws.split();
        let mut sent_initial = false;

        while let Some(Ok(msg)) = reader.next().await {
            match msg {
                Message::Binary(_) if !sent_initial => {
                    sent_initial = true;
                    // Send two messages to fill a cap-1 stalled downstream channel.
                    for idx in 1..=2 {
                        let frame = serde_json::json!({
                            "type": "Results",
                            "start": 0.0,
                            "duration": 0.032,
                            "is_final": true,
                            "speech_final": true,
                            "channel": { "alternatives": [{ "transcript": format!("先行句{idx}") }] }
                        });
                        let _ = sink.send(Message::Text(frame.to_string().into())).await;
                    }
                }
                Message::Text(t) if t.contains("CloseStream") => {
                    let final_frame = serde_json::json!({
                        "type": "Results",
                        "start": 0.0,
                        "duration": 0.032,
                        "is_final": true,
                        "speech_final": true,
                        "channel": { "alternatives": [{ "transcript": "末句フラッシュ成功" }] }
                    });
                    let _ = sink
                        .send(Message::Text(final_frame.to_string().into()))
                        .await;
                    let _ = sink.send(Message::Close(None)).await;
                    break;
                }
                Message::Close(_) => break,
                _ => {}
            }
        }
    });

    let tmp = tempdir().unwrap();
    let config = Arc::new(ConfigStore::load_or_init(tmp.path().join("config.json")).unwrap());
    config
        .update_with(|cfg| {
            cfg.asr.provider = AsrProviderKind::Deepgram;
            cfg.asr.deepgram.base_url = format!("ws://{addr}/v1/listen");
            cfg.asr.deepgram.api_key = "dg_stalled_test".to_string();
            cfg.asr.deepgram.enable_keyterms = false;
        })
        .unwrap();
    let db = Database::open(&tmp.path().join("app.db")).unwrap();
    let glossary = GlossaryStore::new(db);
    let sink = Arc::new(RecordingSink::new());
    let manager = AsrManager::new(tmp.path().join("models"), config, sink.clone()).unwrap();
    let audio = MockAudioCapture::new();

    // Keep `_stalled_rx` alive without reading so `downstream_tx` blocks once cap-1 fills.
    let (downstream_tx, _stalled_rx) = mpsc::channel::<AsrOutput>(1);
    manager
        .start(
            audio.subscribe_pcm(),
            &glossary,
            Some(AsrProviderKind::Deepgram),
            None,
            Some(downstream_tx),
        )
        .await
        .unwrap();

    let chunk = Arc::new(AudioChunk {
        samples: generate_tone_samples(440.0, 32, 0.3),
        timestamp_ms: 1000,
    });
    let _ = audio.pcm_tx.send(chunk);

    // Wait until the first two messages arrive (stalling forward_task on downstream_tx cap=1).
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while sink.outputs.lock().unwrap().len() < 2 && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    // Stop must NOT deadlock and must still drain the CloseStream trailing Final into `sink`.
    tokio::time::timeout(Duration::from_secs(3), manager.stop())
        .await
        .expect("manager.stop() must not deadlock on stalled downstream")
        .unwrap();
    server.await.unwrap();

    let texts: Vec<String> = sink
        .outputs
        .lock()
        .unwrap()
        .iter()
        .map(|o| o.text_ja.clone())
        .collect();
    assert!(
        texts.iter().any(|t| t == "末句フラッシュ成功"),
        "CloseStream trailing Final was dropped: {texts:?}"
    );
}

#[tokio::test]
async fn e2e_openai_prompt_rejection_fallback_and_strict_json_validation() {
    // Part A: HTTP 200 HTML response must fail connection test instead of returning Ok.
    let html_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let html_addr = html_listener.local_addr().unwrap();
    let html_srv = tokio::spawn(async move {
        let (mut stream, _) = html_listener.accept().await.unwrap();
        let _ = read_http_request(&mut stream).await;
        let resp = "HTTP/1.1 200 OK\r\nContent-Type: text/html\r\nContent-Length: 20\r\nConnection: close\r\n\r\n<html>Sign in</html>";
        let _ = stream.write_all(resp.as_bytes()).await;
    });
    let html_res = test_openai_compat_connection(
        &OpenAiAsrConfig {
            base_url: format!("http://{html_addr}/v1"),
            api_key: "sk-test".to_string(),
            model: "whisper-1".to_string(),
            timeout_ms: 5_000,
        },
        "ja",
    )
    .await;
    html_srv.await.unwrap();
    assert!(!html_res.ok, "HTTP 200 HTML page must fail strict JSON validation");

    // Part B: HTTP 400 rejecting `prompt` retries once without `prompt` and latches fallback.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen_prompts = Arc::new(Mutex::new(Vec::<Option<String>>::new()));
    let seen_srv = Arc::clone(&seen_prompts);

    let server = tokio::spawn(async move {
        for _ in 0..3 {
            let Ok(Ok((mut stream, _))) =
                tokio::time::timeout(Duration::from_secs(10), listener.accept()).await
            else {
                break;
            };
            let (_path, headers, body) = read_http_request(&mut stream).await;
            let content_type = headers.get("content-type").cloned().unwrap_or_default();
            let (fields, _) = parse_multipart(&content_type, &body);
            let has_prompt = fields.get("prompt").cloned();
            seen_srv.lock().unwrap().push(has_prompt.clone());
            if has_prompt.is_some() {
                write_http_json_response(
                    &mut stream,
                    400,
                    "Bad Request",
                    r#"{"error":{"message":"prompt parameter is not supported for this model"}}"#,
                )
                .await;
            } else {
                write_http_json_response(
                    &mut stream,
                    200,
                    "OK",
                    r#"{"text":"プロンプト自動降格成功"}"#,
                )
                .await;
            }
        }
    });

    let mut cfg = OpenAiCompatConfig::from_endpoint(
        OpenAiAsrConfig {
            base_url: format!("http://{addr}/v1"),
            api_key: "sk-prompt-fallback".to_string(),
            model: "gpt-4o-mini-transcribe".to_string(),
            timeout_ms: 5_000,
        },
        "ja".to_string(),
        VadSettings {
            threshold: 0.45,
            min_speech_ms: 180,
            min_silence_ms: 400,
            max_speech_ms: 8_000,
        },
    );
    cfg.initial_glossary_prompt = "星街すいせい".to_string();

    let mut provider = OpenAiCompatProvider::with_noop_sink(cfg);
    let (pcm_tx, pcm_rx) = broadcast::channel::<Arc<AudioChunk>>(PCM_CHANNEL_CAPACITY);
    let (out_tx, mut out_rx) = mpsc::channel::<AsrOutput>(16);
    provider
        .start(PcmSubscription::new(pcm_rx), out_tx)
        .await
        .unwrap();

    let speech = synthesize_japanese_speech_16k("こんにちは");
    let silence = vec![0.0_f32; 16_000];
    for (idx, frame) in speech
        .iter()
        .chain(silence.iter())
        .copied()
        .collect::<Vec<_>>()
        .chunks(OUTPUT_CHUNK_SAMPLES)
        .enumerate()
    {
        let _ = pcm_tx.send(Arc::new(AudioChunk {
            samples: frame.to_vec(),
            timestamp_ms: 1000 + (idx as i64) * 32,
        }));
        tokio::time::sleep(Duration::from_millis(2)).await;
    }

    let out = tokio::time::timeout(Duration::from_secs(8), out_rx.recv())
        .await
        .expect("receive fallback transcript")
        .expect("channel open");
    assert_eq!(out.text_ja, "プロンプト自動降格成功");

    provider.stop().await.unwrap();
    server.abort();

    let prompts = seen_prompts.lock().unwrap();
    assert!(prompts.len() >= 2);
    assert!(prompts[0].is_some(), "first attempt should include prompt");
    assert!(prompts[1].is_none(), "retry should omit prompt");
}

#[tokio::test]
async fn e2e_deepgram_configure_rejection_preserves_url_keyterms() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let seen_keyterms = Arc::new(Mutex::new(Vec::<Vec<String>>::new()));
    let seen_srv = Arc::clone(&seen_keyterms);

    let server = tokio::spawn(async move {
        for conn_idx in 0..2 {
            let (stream, _) = listener.accept().await.unwrap();
            let seen_inner = Arc::clone(&seen_srv);
            let ws = accept_hdr_async(stream, |req: &Request, resp: Response| {
                seen_inner
                    .lock()
                    .unwrap()
                    .push(parse_query_keyterms(&req.uri().to_string()));
                Ok(resp)
            })
            .await
            .unwrap();
            let (mut sink, mut reader) = ws.split();
            if conn_idx == 0 {
                while let Some(Ok(msg)) = reader.next().await {
                    if let Message::Text(t) = msg {
                        if t.contains("Configure") {
                            let err_frame = serde_json::json!({
                                "type": "Error",
                                "err_msg": "Configure frame unsupported on this endpoint"
                            });
                            let _ = sink.send(Message::Text(err_frame.to_string().into())).await;
                            let _ = reader.next().await;
                            break;
                        }
                    }
                }
            } else {
                let mut sent = false;
                while let Some(Ok(msg)) = reader.next().await {
                    match msg {
                        Message::Binary(_) if !sent => {
                            sent = true;
                            let frame = serde_json::json!({
                                "type": "Results",
                                "start": 0.0,
                                "duration": 0.032,
                                "is_final": true,
                                "speech_final": true,
                                "channel": { "alternatives": [{ "transcript": "URL用語維持OK" }] }
                            });
                            let _ = sink.send(Message::Text(frame.to_string().into())).await;
                        }
                        Message::Text(t) if t.contains("CloseStream") => {
                            let _ = sink.send(Message::Close(None)).await;
                            break;
                        }
                        Message::Close(_) => break,
                        _ => {}
                    }
                }
            }
        }
    });

    let mut cfg = DeepgramConfig::from_endpoint(
        DeepgramAsrConfig {
            base_url: format!("ws://{addr}/v1/listen"),
            api_key: "dg_configure_fallback".to_string(),
            model: "nova-3".to_string(),
            endpointing_ms: 300,
            enable_keyterms: true,
        },
        "ja".to_string(),
    );
    cfg.initial_keyterms = vec!["星街すいせい".to_string()];

    let mut provider = DeepgramProvider::with_noop_sink(cfg);
    let (pcm_tx, pcm_rx) = broadcast::channel::<Arc<AudioChunk>>(PCM_CHANNEL_CAPACITY);
    let (out_tx, mut out_rx) = mpsc::channel::<AsrOutput>(16);
    provider
        .start(PcmSubscription::new(pcm_rx), out_tx)
        .await
        .unwrap();

    // Trigger hot glossary keyterms update preserving punctuation like ';' and '()'.
    provider
        .update_glossary_keyterms(vec![
            "STEINS;GATE".to_string(),
            "hololive (EN)".to_string(),
        ])
        .await
        .unwrap();

    tokio::time::sleep(Duration::from_millis(120)).await;
    let _ = pcm_tx.send(Arc::new(AudioChunk {
        samples: generate_tone_samples(440.0, 32, 0.3),
        timestamp_ms: 2000,
    }));

    let out = tokio::time::timeout(Duration::from_secs(3), out_rx.recv())
        .await
        .expect("receive output after Configure fallback")
        .expect("channel open");
    assert_eq!(out.text_ja, "URL用語維持OK");

    provider.stop().await.unwrap();
    server.await.unwrap();

    let attempts = seen_keyterms.lock().unwrap();
    assert_eq!(attempts.len(), 2);
    assert_eq!(attempts[0], vec!["星街すいせい".to_string()]);
    assert_eq!(
        attempts[1],
        vec!["STEINS;GATE".to_string(), "hololive (EN)".to_string()]
    );
}
