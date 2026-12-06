use std::io::Write;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kotobalive_lib::config::ConfigStore;
use kotobalive_lib::db::Database;
use kotobalive_lib::dictionary::{
    AiExplainDeltaEvent, AiExplainRequest, DictImportProgressEvent, DictionaryEventSink,
    DictionaryService,
};
use kotobalive_lib::glossary::GlossaryStore;
use kotobalive_lib::nlp::analyze_japanese;
use kotobalive_lib::translate::OpenAiCompatLlmClient;
use serde_json::json;
use tempfile::tempdir;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use zip::write::SimpleFileOptions;
use zip::ZipWriter;

#[derive(Default)]
struct RecordingSink {
    progress: Mutex<Vec<DictImportProgressEvent>>,
    explain: Mutex<Vec<AiExplainDeltaEvent>>,
}

impl DictionaryEventSink for RecordingSink {
    fn on_import_progress(&self, event: DictImportProgressEvent) {
        self.progress.lock().unwrap().push(event);
    }

    fn on_ai_explain_delta(&self, event: AiExplainDeltaEvent) {
        self.explain.lock().unwrap().push(event);
    }
}

fn build_service(dir: &std::path::Path) -> (Arc<DictionaryService>, Arc<ConfigStore>, Arc<RecordingSink>) {
    let config = Arc::new(ConfigStore::load_or_init(dir.join("config.json")).unwrap());
    let app_db = Database::open(&dir.join("app.db")).unwrap();
    let glossary = GlossaryStore::new(app_db);
    let llm_client = Arc::new(OpenAiCompatLlmClient::new().unwrap());
    let sink = Arc::new(RecordingSink::default());
    let service = Arc::new(
        DictionaryService::open(
            &dir.join("dictionaries.db"),
            config.clone(),
            glossary,
            llm_client,
            sink.clone(),
        )
        .unwrap(),
    );
    (service, config, sink)
}

#[test]
fn e2e_builtin_10_words_lookup_benchmark_and_nlp_integration() {
    let dir = tempdir().unwrap();
    let (service, _cfg, _sink) = build_service(dir.path());

    // Ensure dictionaries.db is physically separate from app.db
    assert!(dir.path().join("app.db").exists());
    assert!(dir.path().join("dictionaries.db").exists());

    let dicts = service.list_dictionaries().unwrap();
    assert_eq!(dicts.len(), 1);
    let builtin_entries = dicts[0].entry_count;
    assert!(builtin_entries >= 20_000);

    // End-to-end NLP -> lookup check on an inflected sentence
    let tokens = analyze_japanese("昨日は何も食べなかったけど応援ありがとう！").unwrap();
    let taberu_tok = tokens.iter().find(|t| t.lemma == "食べる").expect("lemma 食べる");
    let taberu_res = service
        .lookup(&taberu_tok.surface, &taberu_tok.lemma, Some(&taberu_tok.reading))
        .unwrap();
    assert!(!taberu_res.entries.is_empty());
    assert_eq!(taberu_res.entries[0].expression, "食べる");

    let queries: &[(&str, &str, Option<&str>)] = &[
        ("食べなかった", "食べる", Some("たべなかった")),
        ("ありがとう", "ありがとう", Some("ありがとう")),
        ("行きました", "行く", Some("いきました")),
        ("楽しかった", "楽しい", Some("たのしかった")),
        ("嬉しい", "嬉しい", Some("うれしい")),
        ("応援", "応援", Some("おうえん")),
        ("配信", "配信", Some("はいしん")),
        ("歌った", "歌う", Some("うたった")),
        ("頑張って", "頑張る", Some("がんばって")),
        ("先生", "先生", Some("せんせい")),
    ];

    let mut total_ms = 0.0;
    let mut max_ms = 0.0_f64;
    for &(surface, lemma, reading) in queries {
        let t0 = Instant::now();
        let res = service.lookup(surface, lemma, reading).unwrap();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        total_ms += ms;
        max_ms = max_ms.max(ms);
        assert!(
            !res.entries.is_empty(),
            "expected builtin hit for surface={surface}, lemma={lemma}"
        );
        println!(
            "[BUILTIN LOOKUP] {surface} (lemma={lemma}) -> {} ({:.2}ms) | {}",
            res.entries[0].expression,
            ms,
            res.entries[0].glosses.first().cloned().unwrap_or_default()
        );
    }

    let avg_ms = total_ms / queries.len() as f64;
    println!(
        "[BENCHMARK] builtin_entries={builtin_entries}, avg={avg_ms:.2}ms, max={max_ms:.2}ms"
    );
    assert!(avg_ms < 15.0, "average lookup {avg_ms:.2}ms exceeded 15ms target");
}

#[test]
fn e2e_multibank_yomitan_import_priority_toggle_and_delete() {
    let dir = tempdir().unwrap();
    let (service, _cfg, sink) = build_service(dir.path());
    let builtin_id = service.list_dictionaries().unwrap()[0].id.clone();

    let zip_path = dir.path().join("multi_bank_v3.zip");
    {
        let f = std::fs::File::create(&zip_path).unwrap();
        let mut zip = ZipWriter::new(f);
        let opts = SimpleFileOptions::default();

        zip.start_file("index.json", opts).unwrap();
        zip.write_all(
            br#"{"title":"MultiBank Test Dict","revision":"2026.12","format":3,"sequenced":true}"#,
        )
        .unwrap();

        let bank1 = r#"[
            ["食べる", "たべる", "v1 vt", "v1", 500, [{"type":"structured-content","content":{"tag":"ol","content":[{"tag":"li","content":{"tag":"div","content":["进食；吃饭",{"tag":"details","content":"例句折叠"}]}}]}}], 1, "common"]
        ]"#;
        zip.start_file("term_bank_1.json", opts).unwrap();
        zip.write_all(bank1.as_bytes()).unwrap();

        let bank2 = r#"[
            ["推し", "おし", "n", "", 300, ["最喜欢的成员；推"], 2, ""],
            ["有難う", "ありがとう", "int", "", 100, [{"type":"text","text":"感谢，多谢"}], 3, ""]
        ]"#;
        zip.start_file("term_bank_2.json", opts).unwrap();
        zip.write_all(bank2.as_bytes()).unwrap();

        zip.finish().unwrap();
    }

    let imported = service.import_yomitan(&zip_path).unwrap();
    assert_eq!(imported.entry_count, 3);
    assert!(sink.progress.lock().unwrap().iter().any(|p| p.status == "completed"));

    // Move imported dict ahead of builtin
    service
        .reorder(&[imported.id.clone(), builtin_id.clone()])
        .unwrap();
    let res = service.lookup("食べなかった", "食べる", Some("たべなかった")).unwrap();
    assert_eq!(res.entries[0].dictionary_id, imported.id);
    assert_eq!(res.entries[0].glosses, vec!["进食；吃饭"]);

    // Pure kana lookup hits kanji entry via reading index
    let kana_hit = service.lookup("ありがとう", "ありがとう", None).unwrap();
    assert_eq!(kana_hit.entries[0].dictionary_id, imported.id);
    assert!(kana_hit.entries[0].glosses.iter().any(|g| g.contains("感谢")));

    // Disable -> filtered out
    service.set_enabled(&imported.id, false).unwrap();
    let disabled_res = service.lookup("食べる", "食べる", None).unwrap();
    assert!(disabled_res.entries.iter().all(|e| e.dictionary_id != imported.id));

    // Delete -> completely removed
    service.delete(&imported.id).unwrap();
    assert_eq!(service.list_dictionaries().unwrap().len(), 1);
}

#[tokio::test]
async fn e2e_ai_explain_stream_and_cancel() {
    let dir = tempdir().unwrap();
    let (service, cfg_store, sink) = build_service(dir.path());

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let Ok((mut socket, _)) = listener.accept().await else {
            return;
        };
        let mut buf = [0u8; 4096];
        let _ = socket.read(&mut buf).await;
        let head = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nConnection: close\r\n\r\n";
        let _ = socket.write_all(head.as_bytes()).await;
        for text in ["语境含义：表示没吃。", " 活用：食べる 的否定过去形。"] {
            let line = format!(
                "data: {}\n\n",
                json!({"choices":[{"delta":{"content": text}}]})
            );
            let _ = socket.write_all(line.as_bytes()).await;
            let _ = socket.flush().await;
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
        let _ = socket.write_all(b"data: [DONE]\n\n").await;
    });

    let mut cfg = cfg_store.get().unwrap();
    cfg.translation.explain_follows_realtime = false;
    cfg.translation.explain_model.base_url = format!("http://{addr}/v1");
    cfg.translation.explain_model.model = "explain-test-model".to_string();
    cfg.translation.explain_model.api_key = "sk-test-explain".to_string();
    cfg_store.update(cfg).unwrap();

    service
        .start_ai_explain_stream(AiExplainRequest {
            request_id: "e2e-exp-1".to_string(),
            surface: "食べなかった".to_string(),
            lemma: "食べる".to_string(),
            reading: "たべなかった".to_string(),
            sentence_ja: "昨日は何も食べなかった".to_string(),
            sentence_translation: Some("昨天什么都没吃".to_string()),
        })
        .unwrap();

    for _ in 0..80 {
        if sink.explain.lock().unwrap().iter().any(|e| e.is_done) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let events = sink.explain.lock().unwrap().clone();
    let last = events.last().expect("at least one event");
    assert!(last.is_done);
    assert!(last.error.is_none());
    assert!(last.full_text.contains("否定过去形"));

    server.abort();
}

/// Real large Yomitan v3 archive benchmark (set `KOTOBALIVE_TEST_YOMITAN_ZIP` to a real `.zip`).
#[test]
#[ignore = "requires KOTOBALIVE_TEST_YOMITAN_ZIP pointing to a real Yomitan v3 .zip archive"]
fn e2e_real_yomitan_zip_import_and_lookup_benchmark() {
    let zip_path = PathBuf::from(
        std::env::var("KOTOBALIVE_TEST_YOMITAN_ZIP")
            .expect("KOTOBALIVE_TEST_YOMITAN_ZIP env var must be set"),
    );
    let dir = tempdir().unwrap();
    let (service, _cfg, sink) = build_service(dir.path());
    let builtin_id = service.list_dictionaries().unwrap()[0].id.clone();

    let import_start = Instant::now();
    let imported = service.import_yomitan(&zip_path).unwrap();
    let import_ms = import_start.elapsed().as_millis();
    let progress_count = sink.progress.lock().unwrap().len();
    println!(
        "[REAL YOMITAN IMPORT] title={}, entries={}, elapsed={}ms, progress_events={}",
        imported.title, imported.entry_count, import_ms, progress_count
    );
    assert!(imported.entry_count > 10_000);
    assert!(progress_count >= 3);

    // Reorder real Yomitan dictionary first
    service
        .reorder(&[imported.id.clone(), builtin_id.clone()])
        .unwrap();

    for &(surface, lemma, reading) in &[
        ("食べなかった", "食べる", Some("たべなかった")),
        ("ありがとう", "ありがとう", Some("ありがとう")),
        ("推し", "推し", Some("おし")),
        ("日本語", "日本語", Some("にほんご")),
    ] {
        let t0 = Instant::now();
        let res = service.lookup(surface, lemma, reading).unwrap();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        assert!(!res.entries.is_empty());
        assert_eq!(res.entries[0].dictionary_id, imported.id);
        for entry in &res.entries {
            for g in &entry.glosses {
                assert!(!g.contains("structured-content"), "raw JSON leaked: {g}");
                assert!(!g.contains("\"tag\""), "raw JSON leaked: {g}");
            }
        }
        println!(
            "[REAL YOMITAN LOOKUP] {surface} -> {} ({:.2}ms) | {:?}",
            res.entries[0].expression,
            ms,
            res.entries[0].glosses.iter().take(2).collect::<Vec<_>>()
        );
        assert!(ms < 15.0, "lookup with real large Yomitan dict took {ms:.2}ms");
    }

    // Disable & verify
    service.set_enabled(&imported.id, false).unwrap();
    let res_disabled = service.lookup("食べる", "食べる", None).unwrap();
    assert_eq!(res_disabled.entries[0].dictionary_id, builtin_id);

    // Delete & verify space reclaimed cleanly
    let del_start = Instant::now();
    service.delete(&imported.id).unwrap();
    println!(
        "[REAL YOMITAN DELETE] deleted in {}ms, remaining_dicts={}",
        del_start.elapsed().as_millis(),
        service.list_dictionaries().unwrap().len()
    );
    assert_eq!(service.list_dictionaries().unwrap().len(), 1);
}
