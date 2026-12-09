use std::collections::BTreeMap;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

use crate::error::{AppError, AppResult};
use crate::vocab::models::{
    normalize_tags, AnkiConnectInfo, AnkiFieldMapping, VocabItem, DEFAULT_ANKI_CONNECT_ENDPOINT,
};

const ANKI_CONNECT_API_VERSION: u32 = 6;

#[derive(Serialize)]
struct AnkiRequest<'a> {
    action: &'a str,
    version: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<Value>,
}

#[derive(Deserialize)]
struct AnkiResponse<T> {
    result: Option<T>,
    error: Option<String>,
}

pub fn normalize_endpoint(endpoint: Option<&str>) -> AppResult<String> {
    let trimmed = endpoint
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(DEFAULT_ANKI_CONNECT_ENDPOINT);

    let parsed = url::Url::parse(trimmed).map_err(|_| {
        AppError::InvalidInput(format!(
            "AnkiConnect 地址格式无效：{trimmed}（示例：{DEFAULT_ANKI_CONNECT_ENDPOINT}）"
        ))
    })?;

    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(AppError::InvalidInput(format!(
            "AnkiConnect 地址必须使用 http:// 或 https:// 协议：{trimmed}"
        )));
    }

    Ok(trimmed.trim_end_matches('/').to_string())
}

async fn invoke_anki<T: DeserializeOwned>(
    client: &reqwest::Client,
    endpoint: &str,
    action: &str,
    params: Option<Value>,
) -> AppResult<T> {
    let payload = AnkiRequest {
        action,
        version: ANKI_CONNECT_API_VERSION,
        params,
    };

    let response = client.post(endpoint).json(&payload).send().await.map_err(|err| {
        if err.is_timeout() {
            AppError::Internal(format!(
                "连接 AnkiConnect 超时（{endpoint}），请确认 Anki 正在运行且未处于阻塞弹窗状态。"
            ))
        } else if err.is_connect() {
            AppError::Internal(format!(
                "无法连接到 AnkiConnect（{endpoint}）。请先启动 Anki，并确认已安装且启用 AnkiConnect 插件（插件代码 2055492159）。"
            ))
        } else {
            AppError::Internal(format!(
                "调用 AnkiConnect 失败（{endpoint} / {action}）：{err}"
            ))
        }
    })?;

    let status = response.status();
    if !status.is_success() {
        return Err(AppError::Internal(format!(
            "AnkiConnect 返回异常 HTTP 状态 {}（{endpoint}），请检查插件端口与权限配置。",
            status.as_u16()
        )));
    }

    let body: AnkiResponse<T> = response.json().await.map_err(|err| {
        AppError::Internal(format!(
            "解析 AnkiConnect 响应失败（{action}）：{err}。请确认目标地址为 AnkiConnect 服务。"
        ))
    })?;

    if let Some(error_msg) = body.error {
        return Err(AppError::InvalidInput(format!(
            "AnkiConnect 拒绝了 {action} 请求：{error_msg}"
        )));
    }

    body.result.ok_or_else(|| {
        AppError::Internal(format!(
            "AnkiConnect 未返回有效结果（{action}）。"
        ))
    })
}

pub async fn test_connection(
    client: &reqwest::Client,
    endpoint: Option<&str>,
) -> AppResult<AnkiConnectInfo> {
    let url = normalize_endpoint(endpoint)?;
    let version: u32 = invoke_anki(client, &url, "version", None).await?;
    let decks: Vec<String> = invoke_anki(client, &url, "deckNames", None).await?;
    let models: Vec<String> = invoke_anki(client, &url, "modelNames", None).await?;

    Ok(AnkiConnectInfo {
        endpoint: url,
        version,
        decks,
        models,
    })
}

pub async fn get_model_fields(
    client: &reqwest::Client,
    endpoint: Option<&str>,
    model_name: &str,
) -> AppResult<Vec<String>> {
    let trimmed_model = model_name.trim();
    if trimmed_model.is_empty() {
        return Err(AppError::InvalidInput(
            "请先选择 Anki 笔记模板（model_name 不能为空）。".to_string(),
        ));
    }
    let url = normalize_endpoint(endpoint)?;
    invoke_anki(
        client,
        &url,
        "modelFieldNames",
        Some(json!({ "modelName": trimmed_model })),
    )
    .await
}

pub async fn store_media_file(
    client: &reqwest::Client,
    endpoint: &str,
    filename: &str,
    data_base64: &str,
) -> AppResult<String> {
    invoke_anki(
        client,
        endpoint,
        "storeMediaFile",
        Some(json!({
            "filename": filename,
            "data": data_base64,
        })),
    )
    .await
}

pub async fn add_note(
    client: &reqwest::Client,
    endpoint: &str,
    deck_name: &str,
    model_name: &str,
    fields: BTreeMap<String, String>,
    tags: Vec<String>,
    allow_duplicate: bool,
) -> AppResult<i64> {
    invoke_anki(
        client,
        endpoint,
        "addNote",
        Some(json!({
            "note": {
                "deckName": deck_name,
                "modelName": model_name,
                "fields": fields,
                "options": {
                    "allowDuplicate": allow_duplicate
                },
                "tags": tags
            }
        })),
    )
    .await
}

/// Builds the Anki note `fields` map according to user-configured `AnkiFieldMapping`.
/// Escapes HTML metacharacters in plain text fields while keeping `[sound:...]` tags intact.
/// If multiple slots map to the same Anki field, non-empty values are concatenated with `<br>`.
pub fn build_note_fields(
    item: &VocabItem,
    mapping: &AnkiFieldMapping,
    audio_filename: Option<&str>,
) -> BTreeMap<String, String> {
    let mut fields = BTreeMap::<String, String>::new();

    let mut push_slot = |target_field: &Option<String>, value: &str, escape_html: bool| {
        let Some(field_name) = target_field
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        else {
            return;
        };
        let entry = fields.entry(field_name.to_string()).or_default();
        let trimmed_val = value.trim();
        if trimmed_val.is_empty() {
            return;
        }
        if !entry.is_empty() {
            entry.push_str("<br>");
        }
        if escape_html {
            entry.push_str(&escape_anki_html(trimmed_val));
        } else {
            entry.push_str(trimmed_val);
        }
    };

    push_slot(&mapping.word, &item.lemma, true);
    push_slot(&mapping.surface, &item.surface, true);
    push_slot(&mapping.reading, &item.reading, true);
    push_slot(&mapping.pos, &item.pos, true);
    push_slot(&mapping.meaning, &item.meaning_summary, true);
    push_slot(&mapping.ai_note, item.ai_note.as_deref().unwrap_or(""), true);
    push_slot(&mapping.example_sentence, &item.example_sentence_ja, true);
    push_slot(
        &mapping.example_translation,
        item.example_translation.as_deref().unwrap_or(""),
        true,
    );

    if let Some(filename) = audio_filename {
        let clean_name = filename.trim().replace(['\r', '\n'], "");
        if !clean_name.is_empty() {
            let sound_tag = format!("[sound:{clean_name}]");
            push_slot(&mapping.audio, &sound_tag, false);
        }
    }

    fields
}

/// Escapes HTML characters so Japanese dictionary tags like `<名>` / `<自五>` or `&` render
/// literally in Anki cards instead of being stripped as HTML markup.
pub fn escape_anki_html(raw: &str) -> String {
    let normalized = raw.replace("\r\n", "\n").replace('\r', "\n");
    let mut out = String::with_capacity(normalized.len() + 8);
    for ch in normalized.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' => out.push_str("<br>"),
            _ => out.push(ch),
        }
    }
    out
}

/// Combines item tags and extra push tags into Anki-safe tags (spaces normalized to `_`).
pub fn build_anki_tags(item_tags: &[String], extra_tags: &[String]) -> Vec<String> {
    normalize_tags(
        item_tags
            .iter()
            .chain(extra_tags.iter())
            .map(|t| t.trim().replace(char::is_whitespace, "_")),
    )
}

/// Derives a collision-safe ASCII filename for Anki's `collection.media` folder.
/// Standard single-level ASCII managed clips keep a clean `kotobalive_<stem>.wav` name;
/// paths with nested folders, non-ASCII characters, or sanitized punctuation append a short
/// deterministic path hash so distinct clips can never collide and overwrite each other.
pub fn build_anki_audio_filename(vocab_id: &str, audio_rel_path: &str) -> String {
    let normalized_rel = audio_rel_path.trim().replace('\\', "/");
    let stem = std::path::Path::new(&normalized_rel)
        .file_stem()
        .and_then(|s| s.to_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or(vocab_id);

    let mut sanitized = String::with_capacity(stem.len());
    let mut lossy = false;
    for c in stem.chars() {
        if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
            sanitized.push(c);
        } else {
            sanitized.push('_');
            lossy = true;
        }
    }

    // Check whether the path has nested subdirectories under `vocab_audio/` or non-standard structure.
    let nested = normalized_rel
        .strip_prefix("vocab_audio/")
        .is_none_or(|rest| rest.contains('/'));

    if lossy || nested || sanitized.is_empty() {
        let hash_input = if normalized_rel.is_empty() {
            vocab_id
        } else {
            &normalized_rel
        };
        let suffix = fnv1a_32(hash_input.as_bytes());
        if sanitized.is_empty() {
            format!("kotobalive_{suffix:08x}.wav")
        } else {
            format!("kotobalive_{sanitized}_{suffix:08x}.wav")
        }
    } else {
        format!("kotobalive_{sanitized}.wav")
    }
}

fn fnv1a_32(bytes: &[u8]) -> u32 {
    let mut hash: u32 = 0x811c_9dc5;
    for &b in bytes {
        hash ^= b as u32;
        hash = hash.wrapping_mul(0x0100_0193);
    }
    hash
}
