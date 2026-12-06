use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kotobalive_lib::config::{ConfigStore, LlmProfileConfig, LlmProviderEndpoint};
use kotobalive_lib::db::Database;
use kotobalive_lib::glossary::{GlossaryStore, UpsertGlossaryEntryInput};
use kotobalive_lib::translate::{
    ChatMessage, OpenAiCompatLlmClient, TranslationDeltaEvent, TranslationEventSink,
    TranslationRole, TranslationService,
};
use serde_json::Value;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;

#[derive(Default)]
struct RecordingSink {
    events: Mutex<Vec<TranslationDeltaEvent>>,
}

impl RecordingSink {
    fn snapshot(&self) -> Vec<TranslationDeltaEvent> {
        self.events.lock().unwrap().clone()
    }
}

impl TranslationEventSink for RecordingSink {
    fn on_delta(&self, event: TranslationDeltaEvent) {
        self.events.lock().unwrap().push(event);
    }
}

async fn read_http_request(socket: &mut tokio::net::TcpStream) -> Option<(String, Option<String>, Value)> {
    let mut buf = Vec::new();
    let mut tmp = [0u8; 4096];
    let mut header_end = None;
    let mut content_len = 0usize;

    loop {
        let n = socket.read(&mut tmp).await.ok()?;
        if n == 0 {
            break;
        }
        buf.extend_from_slice(&tmp[..n]);
        if header_end.is_none() {
            if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                header_end = Some(pos + 4);
                let headers = String::from_utf8_lossy(&buf[..pos]);
                for line in headers.lines() {
                    if let Some((k, v)) = line.split_once(':') {
                        if k.trim().eq_ignore_ascii_case("content-length") {
                            content_len = v.trim().parse().unwrap_or(0);
                        }
                    }
                }
            }
        }
        if let Some(end) = header_end {
            if buf.len() >= end + content_len {
                break;
            }
        }
    }

    let end = header_end?;
    let header_text = String::from_utf8_lossy(&buf[..end - 4]);
    let path = header_text
        .lines()
        .next()?
        .split_whitespace()
        .nth(1)?
        .to_string();
    let auth = header_text.lines().find_map(|line| {
        let (k, v) = line.split_once(':')?;
        if k.trim().eq_ignore_ascii_case("authorization") {
            Some(v.trim().to_string())
        } else {
            None
        }
    });
    let body: Value = serde_json::from_slice(&buf[end..end + content_len]).unwrap_or(Value::Null);
    Some((path, auth, body))
}

#[tokio::test]
async fn e2e_utf8_chunk_split_sse_and_reusable_explain_cancellation() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();

    let server = tokio::spawn(async move {
        // Request 1: split a multi-byte UTF-8 Chinese character across TCP writes.
        if let Ok((mut socket, _)) = listener.accept().await {
            let _ = read_http_request(&mut socket).await;
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            let _ = socket.write_all(head.as_bytes()).await;
            let sse_line = "data: {\"choices\":[{\"delta\":{\"content\":\"偶像舞台最棒了！\"}}]}\n\n";
            let raw = sse_line.as_bytes();
            // Intentionally split mid-UTF-8 character!
            let split_at = raw.len() / 2 + 1;
            let _ = socket.write_all(&raw[..split_at]).await;
            let _ = socket.flush().await;
            tokio::time::sleep(Duration::from_millis(10)).await;
            let _ = socket.write_all(&raw[split_at..]).await;
            let _ = socket.write_all(b"data: [DONE]\n\n").await;
            let _ = socket.flush().await;
        }

        // Request 2: slow stream that should be cancelled mid-flight by T09 caller.
        if let Ok((mut socket, _)) = listener.accept().await {
            let _ = read_http_request(&mut socket).await;
            let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
            let _ = socket.write_all(head.as_bytes()).await;
            let _ = socket
                .write_all(b"data: {\"choices\":[{\"delta\":{\"content\":\"\xe8\xa7\xa3\xe6\x9e\x90\"}}]}\n\n")
                .await;
            let _ = socket.flush().await;
            tokio::time::sleep(Duration::from_secs(5)).await;
        }
    });

    let client = OpenAiCompatLlmClient::new().unwrap();
    let mut profile = LlmProfileConfig::default_explain();
    profile.base_url = format!("http://{addr}/v1");
    profile.api_key = String::new();
    profile.model = "local-test".to_string();

    let messages = vec![
        ChatMessage::system("Explain clearly."),
        ChatMessage::user("アイドルステージ最高！"),
    ];

    // 1. Verify UTF-8 chunk split decodes without replacement characters.
    let mut streamed = String::new();
    let result = client
        .stream_chat_completion(&profile, &messages, None, |d| streamed.push_str(&d))
        .await
        .unwrap();
    assert_eq!(result, "偶像舞台最棒了！");
    assert_eq!(streamed, "偶像舞台最棒了！");

    // 2. Verify cooperative cancellation for T09 AI explain stream.
    let (cancel_tx, cancel_rx) = watch::channel(false);
    let cancel_tx_clone = cancel_tx.clone();
    let started = Instant::now();
    let res = client
        .stream_chat_completion(&profile, &messages, Some(cancel_rx), move |_delta| {
            let _ = cancel_tx_clone.send(true);
        })
        .await;
    assert!(res.is_err(), "expected cancellation error");
    assert!(
        started.elapsed() < Duration::from_secs(1),
        "cancellation took too long: {:?}",
        started.elapsed()
    );

    server.abort();
}

#[tokio::test]
async fn e2e_scene_preset_switch_updates_provider_model_language_and_glossary() {
    let dir = tempdir().unwrap();
    let config = Arc::new(ConfigStore::load_or_init(dir.path().join("config.json")).unwrap());
    let db = Database::open(&dir.path().join("app.db")).unwrap();
    let glossary = GlossaryStore::new(db);
    let sink = Arc::new(RecordingSink::default());

    let captured = Arc::new(Mutex::new(Vec::<(Option<String>, Value)>::new()));
    let captured_srv = Arc::clone(&captured);

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        loop {
            let Ok((mut socket, _)) = listener.accept().await else {
                break;
            };
            let captured_srv = Arc::clone(&captured_srv);
            tokio::spawn(async move {
                if let Some((_path, auth, body)) = read_http_request(&mut socket).await {
                    let sys = body["messages"][0]["content"].as_str().unwrap_or("");
                    let out = if sys.contains("- スタダ -> 星尘甜心") {
                        "星尘甜心登场啦！"
                    } else {
                        "星尘战士出击！"
                    };
                    captured_srv.lock().unwrap().push((auth, body));
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\ndata: {{\"choices\":[{{\"delta\":{{\"content\":\"{out}\"}}}}]}}\n\ndata: [DONE]\n\n"
                    );
                    let _ = socket.write_all(resp.as_bytes()).await;
                }
            });
        }
    });

    // Two glossary profiles for two scenes with different translations of the same fictional term.
    let idol_gloss = glossary
        .create_profile("偶像场景术语".to_string(), "".to_string())
        .unwrap();
    glossary
        .upsert_entry(UpsertGlossaryEntryInput {
            id: None,
            profile_id: idol_gloss.id.clone(),
            term: "スタダ".to_string(),
            reading: None,
            translation: "星尘甜心".to_string(),
            category: Some("group".to_string()),
            note: None,
            enabled: true,
        })
        .unwrap();

    let game_gloss = glossary
        .create_profile("游戏场景术语".to_string(), "".to_string())
        .unwrap();
    glossary
        .upsert_entry(UpsertGlossaryEntryInput {
            id: None,
            profile_id: game_gloss.id.clone(),
            term: "スタダ".to_string(),
            reading: None,
            translation: "星尘战士".to_string(),
            category: Some("game_term".to_string()),
            note: None,
            enabled: true,
        })
        .unwrap();

    let base_url = format!("http://{addr}/v1");
    let mut cfg = config.get().unwrap();
    cfg.translation.realtime_model.base_url = base_url.clone();
    cfg.translation.realtime_model.api_key = "sk-default-key".to_string();
    cfg.translation.realtime_model.model = "global-model".to_string();
    cfg.translation.providers.push(LlmProviderEndpoint {
        id: "scene-provider".to_string(),
        name: "Scene Custom Provider".to_string(),
        base_url: base_url.clone(),
        api_key: "sk-scene-provider".to_string(),
        default_model: "scene-default-model".to_string(),
    });

    if let Some(idol) = cfg.scene_presets.iter_mut().find(|p| p.id == "idol_live") {
        idol.glossary_profile_id = Some(idol_gloss.id.clone());
        idol.translation_provider_override = Some("scene-provider".to_string());
        idol.translation_model_override = Some("idol-specialized-model".to_string());
        idol.target_language_override = Some("zh-CN".to_string());
        idol.system_prompt_override = Some("偶像直播专属：译为{{target_lang}}".to_string());
    }
    if let Some(game) = cfg.scene_presets.iter_mut().find(|p| p.id == "game") {
        game.glossary_profile_id = Some(game_gloss.id.clone());
        game.translation_provider_override = None;
        game.translation_model_override = None;
        game.target_language_override = Some("zh-TW".to_string());
        game.system_prompt_override = None;
    }
    cfg.active_scene_preset_id = "idol_live".to_string();
    config.update(cfg).unwrap();

    let service = TranslationService::new(config.clone(), glossary.clone(), sink.clone()).unwrap();

    let r1 = service
        .translate_sentence_manual("scene-1".to_string(), "スタダが登場！".to_string())
        .await
        .unwrap();
    assert_eq!(r1, "星尘甜心登场啦！");

    // Switch active scene to "game" and translate the same sentence.
    let mut cfg2 = config.get().unwrap();
    cfg2.active_scene_preset_id = "game".to_string();
    let updated_cfg2 = config.update(cfg2).unwrap();
    service.on_config_updated(&updated_cfg2);

    let r2 = service
        .translate_sentence_manual("scene-2".to_string(), "スタダが登場！".to_string())
        .await
        .unwrap();
    assert_eq!(r2, "星尘战士出击！");

    {
        let reqs = captured.lock().unwrap();
        assert_eq!(reqs.len(), 2);
        // Scene 1 used scene-provider key, overridden model, custom prompt + idol glossary.
        assert_eq!(reqs[0].0.as_deref(), Some("Bearer sk-scene-provider"));
        assert_eq!(reqs[0].1["model"], "idol-specialized-model");
        let sys0 = reqs[0].1["messages"][0]["content"].as_str().unwrap();
        assert!(sys0.contains("偶像直播专属"));
        assert!(sys0.contains("- スタダ -> 星尘甜心"));

        // Scene 2 fell back to global realtime_model key & model, zh-TW target & game glossary.
        assert_eq!(reqs[1].0.as_deref(), Some("Bearer sk-default-key"));
        assert_eq!(reqs[1].1["model"], "global-model");
        let sys1 = reqs[1].1["messages"][0]["content"].as_str().unwrap();
        assert!(sys1.contains("繁體中文 (zh-TW)"));
        assert!(sys1.contains("- スタダ -> 星尘战士"));
    }

    assert!(sink
        .snapshot()
        .iter()
        .any(|e| e.utterance_id == "scene-2" && e.is_done && e.full_text == "星尘战士出击！"));

    server.abort();
}

/// Real local Ollama / OpenAI-compatible live E2E verification.
/// Run explicitly with:
/// `KOTOBA_LIVE_LLM_BASE_URL=http://127.0.0.1:11434/v1 KOTOBA_LIVE_LLM_MODEL=aya:8b cargo test --test translate_e2e e2e_live_openai_compatible_endpoint -- --ignored --nocapture`
#[tokio::test]
#[ignore = "requires a running local Ollama or cloud OpenAI-compatible endpoint"]
async fn e2e_live_openai_compatible_endpoint() {
    let base_url = std::env::var("KOTOBA_LIVE_LLM_BASE_URL")
        .unwrap_or_else(|_| "http://127.0.0.1:11434/v1".to_string());
    let model =
        std::env::var("KOTOBA_LIVE_LLM_MODEL").unwrap_or_else(|_| "aya:8b".to_string());
    let api_key = std::env::var("KOTOBA_LIVE_LLM_API_KEY").unwrap_or_default();

    let dir = tempdir().unwrap();
    let config = Arc::new(ConfigStore::load_or_init(dir.path().join("config.json")).unwrap());
    let db = Database::open(&dir.path().join("app.db")).unwrap();
    let glossary = GlossaryStore::new(db);

    struct TimedSink {
        started: Mutex<Instant>,
        first_token_ms: Mutex<Option<u64>>,
        events: Mutex<Vec<TranslationDeltaEvent>>,
    }

    impl TranslationEventSink for TimedSink {
        fn on_delta(&self, event: TranslationDeltaEvent) {
            if !event.delta.is_empty() {
                let mut ttft = self.first_token_ms.lock().unwrap();
                if ttft.is_none() {
                    *ttft = Some(self.started.lock().unwrap().elapsed().as_millis() as u64);
                }
            }
            self.events.lock().unwrap().push(event);
        }
    }

    let sink = Arc::new(TimedSink {
        started: Mutex::new(Instant::now()),
        first_token_ms: Mutex::new(None),
        events: Mutex::new(Vec::new()),
    });

    // Configure realtime (valid endpoint) + explain (deliberately wrong model to test dual-role isolation).
    let mut cfg = config.get().unwrap();
    cfg.translation.realtime_model.base_url = base_url.clone();
    cfg.translation.realtime_model.api_key = api_key;
    cfg.translation.realtime_model.model = model.clone();
    cfg.translation.realtime_model.temperature = 0.1;
    cfg.translation.realtime_model.timeout_ms = 60_000;
    cfg.translation.realtime_model.context_window_sentences = 4;

    cfg.translation.explain_model.base_url = base_url.clone();
    cfg.translation.explain_model.api_key = String::new();
    cfg.translation.explain_model.model = "nonexistent-explain-model-xyz".to_string();
    cfg.translation.explain_follows_realtime = false;
    config.update(cfg).unwrap();

    let service = TranslationService::new(config.clone(), glossary.clone(), sink.clone()).unwrap();

    // 1. Dual-role connectivity test: realtime succeeds, explain fails with clear 404.
    let rt_test = service.test_profile(TranslationRole::Realtime).await.unwrap();
    println!("[T08 Live] realtime test: {rt_test:?}");
    assert!(rt_test.ok, "realtime test failed: {rt_test:?}");

    let ex_test = service.test_profile(TranslationRole::Explain).await.unwrap();
    println!("[T08 Live] explain test (expected error): {ex_test:?}");
    assert!(!ex_test.ok, "explain test should fail for nonexistent model");

    // 2. Streaming translation with active glossary profile (distinctive fictional coinages).
    let g_idol = glossary
        .create_profile("Live测试术语A".to_string(), "".to_string())
        .unwrap();
    glossary
        .upsert_entry(UpsertGlossaryEntryInput {
            id: None,
            profile_id: g_idol.id.clone(),
            term: "キラキラ星団".to_string(),
            reading: Some("きらきらせいだん".to_string()),
            translation: "星辉闪耀团".to_string(),
            category: Some("group".to_string()),
            note: None,
            enabled: true,
        })
        .unwrap();
    glossary.set_active_profile(Some(g_idol.id.clone())).unwrap();

    *sink.started.lock().unwrap() = Instant::now();
    *sink.first_token_ms.lock().unwrap() = None;
    let t0 = Instant::now();
    let tr1 = service
        .translate_sentence_manual(
            "live-1".to_string(),
            "今日はキラキラ星団のライブに来てくれて本当にありがとう！".to_string(),
        )
        .await
        .unwrap();
    let total1 = t0.elapsed().as_millis();
    let ttft1 = sink.first_token_ms.lock().unwrap().unwrap_or(0);
    println!(
        "[T08 Live] model={model} live-1 TTFT={ttft1}ms total={total1}ms -> {tr1}"
    );
    assert!(!tr1.trim().is_empty());
    assert!(
        tr1.contains("星辉闪耀团"),
        "expected glossary term '星辉闪耀团' in output, got: {tr1}"
    );

    // 3. Follow-up sentence with omitted subject using sliding context window (= 4).
    *sink.started.lock().unwrap() = Instant::now();
    *sink.first_token_ms.lock().unwrap() = None;
    let t1 = Instant::now();
    let tr2 = service
        .translate_sentence_manual(
            "live-2".to_string(),
            "次の曲もみんなで盛り上がっていこうね！".to_string(),
        )
        .await
        .unwrap();
    let total2 = t1.elapsed().as_millis();
    let ttft2 = sink.first_token_ms.lock().unwrap().unwrap_or(0);
    println!(
        "[T08 Live] model={model} live-2 (ctx=4) TTFT={ttft2}ms total={total2}ms -> {tr2}"
    );
    assert!(!tr2.trim().is_empty());
    assert_eq!(service.context_snapshot().len(), 2);

    // 4. Switch glossary profile to verify immediate change on the same term.
    let g_alt = glossary
        .create_profile("Live测试术语B".to_string(), "".to_string())
        .unwrap();
    glossary
        .upsert_entry(UpsertGlossaryEntryInput {
            id: None,
            profile_id: g_alt.id.clone(),
            term: "キラキラ星団".to_string(),
            reading: None,
            translation: "极光骑士队".to_string(),
            category: Some("group".to_string()),
            note: None,
            enabled: true,
        })
        .unwrap();
    glossary.set_active_profile(Some(g_alt.id)).unwrap();
    service.clear_context();

    let tr3 = service
        .translate_sentence_manual(
            "live-3".to_string(),
            "キラキラ星団の新曲です！".to_string(),
        )
        .await
        .unwrap();
    println!("[T08 Live] model={model} live-3 (glossary switched) -> {tr3}");
    assert!(
        tr3.contains("极光骑士队"),
        "expected switched glossary term '极光骑士队' in output, got: {tr3}"
    );
}

/// Public cloud HTTPS/rustls TLS & error-redaction probe (verifies clean 401 handling without
/// leaking the API key).
#[tokio::test]
#[ignore = "requires outbound internet access"]
async fn e2e_live_cloud_tls_auth_probe() {
    let client = OpenAiCompatLlmClient::new().unwrap();
    let mut profile = LlmProfileConfig::default_realtime();
    profile.base_url = "https://api.deepseek.com/v1".to_string();
    profile.api_key = "sk-kotobalive-probe-invalid-key-99999".to_string();
    profile.model = "deepseek-chat".to_string();
    profile.timeout_ms = 10_000;

    let res = client.test_connection(&profile, "realtime").await;
    println!("[T08 Cloud TLS Probe] {res:?}");
    assert!(!res.ok);
    assert_eq!(res.status_code, Some(401));
    assert!(
        !res.message.contains("sk-kotobalive-probe-invalid-key-99999"),
        "raw API key leaked in cloud error message: {}",
        res.message
    );
}
