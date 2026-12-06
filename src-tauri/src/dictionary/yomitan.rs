use std::collections::HashSet;
use std::fs::File;
use std::io::Read;
use std::path::Path;

use serde::Deserialize;
use serde_json::Value;
use zip::ZipArchive;

use crate::error::{AppError, AppResult};

const SKIP_DATA_CONTENTS: &[&str] = &[
    "backlink",
    "attribution",
    "references",
    "details-entry-examples",
];

#[derive(Debug, Clone, Deserialize)]
pub struct YomitanIndex {
    pub title: String,
    #[serde(default)]
    pub revision: String,
    #[serde(default)]
    pub format: Option<u32>,
    #[serde(default)]
    pub version: Option<u32>,
}

impl YomitanIndex {
    pub fn format_version(&self) -> Option<u32> {
        self.format.or(self.version)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParsedTermEntry {
    pub expression: String,
    pub reading: String,
    pub definition_tags: String,
    pub rules: String,
    pub score: i64,
    pub glosses: Vec<String>,
    pub sequence: i64,
}

/// Opens a Yomitan `.zip` package, parses `index.json`, and returns the sorted list of
/// `term_bank_*.json` member names inside the archive.
pub fn open_yomitan_zip(path: &Path) -> AppResult<(ZipArchive<File>, YomitanIndex, Vec<String>)> {
    if !path.exists() {
        return Err(AppError::NotFound(format!(
            "Yomitan zip file not found: {}",
            path.display()
        )));
    }
    let file = File::open(path)?;
    let mut archive = ZipArchive::new(file)
        .map_err(|err| AppError::Dictionary(format!("无法打开 Yomitan ZIP 文件：{err}")))?;

    let mut index_member: Option<String> = None;
    let mut term_banks: Vec<(u32, String)> = Vec::new();

    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|err| AppError::Dictionary(format!("读取 ZIP 条目失败：{err}")))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        let file_name = name.rsplit('/').next().unwrap_or(name.as_str());
        if file_name == "index.json" {
            index_member = Some(name);
        } else if let Some(num) = parse_term_bank_number(file_name) {
            term_banks.push((num, name));
        }
    }

    let index_name = index_member.ok_or_else(|| {
        AppError::Dictionary("无效的 Yomitan 词典包：缺少 index.json".to_string())
    })?;

    let index: YomitanIndex = {
        let mut entry = archive
            .by_name(&index_name)
            .map_err(|err| AppError::Dictionary(format!("读取 index.json 失败：{err}")))?;
        let mut buf = Vec::new();
        entry.read_to_end(&mut buf)?;
        serde_json::from_slice(&buf)
            .map_err(|err| AppError::Dictionary(format!("解析 index.json 失败：{err}")))?
    };

    if index.title.trim().is_empty() {
        return Err(AppError::Dictionary(
            "无效的 Yomitan 词典包：index.json 缺少词典标题 title".to_string(),
        ));
    }

    if let Some(fmt) = index.format_version() {
        if fmt != 3 {
            return Err(AppError::Dictionary(format!(
                "暂仅支持 Yomitan format v3 词典包（当前包格式为 v{fmt}）"
            )));
        }
    }

    if term_banks.is_empty() {
        return Err(AppError::Dictionary(
            "该 Yomitan 词典包不含 term_bank_*.json 词条文件".to_string(),
        ));
    }

    term_banks.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let sorted_names = term_banks.into_iter().map(|(_, n)| n).collect();

    Ok((archive, index, sorted_names))
}

fn parse_term_bank_number(file_name: &str) -> Option<u32> {
    let rest = file_name.strip_prefix("term_bank_")?;
    let num_str = rest.strip_suffix(".json")?;
    num_str.parse::<u32>().ok()
}

/// Parses a single Yomitan v3 `term_bank_*.json` file into cleaned entries.
pub fn parse_term_bank_json(bytes: &[u8]) -> AppResult<Vec<ParsedTermEntry>> {
    let rows: Vec<Value> = serde_json::from_slice(bytes)
        .map_err(|err| AppError::Dictionary(format!("解析 term_bank JSON 失败：{err}")))?;

    let mut out = Vec::with_capacity(rows.len());
    for row in rows {
        let Some(arr) = row.as_array() else {
            continue;
        };
        if arr.len() < 6 {
            continue;
        }

        let expression = arr[0].as_str().unwrap_or("").trim().to_string();
        if expression.is_empty() {
            continue;
        }
        let reading = arr[1].as_str().unwrap_or("").trim().to_string();
        let def_tags = arr[2].as_str().unwrap_or("").trim();
        let rules = arr[3].as_str().unwrap_or("").trim().to_string();
        let score = arr[4]
            .as_i64()
            .or_else(|| arr[4].as_f64().map(|f| f.round() as i64))
            .unwrap_or(0);
        let glosses = extract_glosses(&arr[5]);
        if glosses.is_empty() {
            continue;
        }
        let sequence = arr.get(6).and_then(Value::as_i64).unwrap_or(0);
        let term_tags = arr.get(7).and_then(Value::as_str).unwrap_or("").trim();

        let combined_tags = merge_tag_strings(def_tags, term_tags);

        out.push(ParsedTermEntry {
            expression,
            reading,
            definition_tags: combined_tags,
            rules,
            score,
            glosses,
            sequence,
        });
    }

    Ok(out)
}

fn merge_tag_strings(def_tags: &str, term_tags: &str) -> String {
    let mut tags: Vec<&str> = Vec::new();
    for raw in [def_tags, term_tags] {
        for tok in raw.split_whitespace() {
            if !tok.is_empty() && !tags.contains(&tok) {
                tags.push(tok);
            }
        }
    }
    tags.join(" ")
}

/// Extracts clean, human-readable glossary strings from a Yomitan v3 glossary JSON value
/// (plain strings, `{type:"text"}`, `{type:"structured-content"}`, and deinflection tuples).
pub fn extract_glosses(glossary: &Value) -> Vec<String> {
    let mut raw_glosses = Vec::new();
    collect_glossary_value(glossary, false, &mut raw_glosses);

    // Fallback: if all content lived inside `<details>` blocks, extract with details enabled.
    if raw_glosses.is_empty() {
        collect_glossary_value(glossary, true, &mut raw_glosses);
    }

    let mut deduped = Vec::with_capacity(raw_glosses.len());
    let mut seen = HashSet::new();
    for item in raw_glosses {
        let cleaned = normalize_whitespace(&item);
        if cleaned.is_empty() || cleaned == "Wiktionary" {
            continue;
        }
        if seen.insert(cleaned.clone()) {
            deduped.push(cleaned);
        }
    }
    deduped
}

fn collect_glossary_value(val: &Value, include_details: bool, out: &mut Vec<String>) {
    match val {
        Value::String(s) => {
            for line in s.lines() {
                let cleaned = normalize_whitespace(line);
                if !cleaned.is_empty() {
                    out.push(cleaned);
                }
            }
        }
        Value::Array(items) => {
            // Yomitan v3 deinflection / non-lemma tuple: [target_term, [rule1, rule2, ...]]
            if items.len() == 2 {
                if let (Some(target), Some(reasons)) = (items[0].as_str(), items[1].as_array()) {
                    let target_clean = target.trim();
                    if !target_clean.is_empty() {
                        let reason_strs: Vec<&str> = reasons
                            .iter()
                            .filter_map(Value::as_str)
                            .map(str::trim)
                            .filter(|s| !s.is_empty())
                            .collect();
                        if reason_strs.is_empty() {
                            out.push(format!("→ {target_clean}"));
                        } else {
                            out.push(format!("→ {target_clean} ({})", reason_strs.join(", ")));
                        }
                        return;
                    }
                }
            }
            for item in items {
                collect_glossary_value(item, include_details, out);
            }
        }
        Value::Object(map) => {
            if let Some(kind) = map.get("type").and_then(Value::as_str) {
                match kind {
                    "text" => {
                        if let Some(text) = map.get("text").and_then(Value::as_str) {
                            let cleaned = normalize_whitespace(text);
                            if !cleaned.is_empty() {
                                out.push(cleaned);
                            }
                        }
                    }
                    "structured-content" => {
                        if let Some(content) = map.get("content") {
                            collect_structured_node(content, include_details, out);
                        }
                    }
                    "image" => {}
                    _ => {
                        if let Some(content) = map.get("content") {
                            collect_structured_node(content, include_details, out);
                        }
                    }
                }
            } else if map.contains_key("tag") || map.contains_key("content") {
                collect_structured_node(val, include_details, out);
            }
        }
        _ => {}
    }
}

fn collect_structured_node(node: &Value, include_details: bool, out: &mut Vec<String>) {
    match node {
        Value::String(s) => {
            let cleaned = normalize_whitespace(s);
            if !cleaned.is_empty() {
                out.push(cleaned);
            }
        }
        Value::Array(arr) => {
            if arr.iter().any(contains_block_elements) {
                let mut inline_buf = String::new();
                for child in arr {
                    if contains_block_elements(child) {
                        flush_inline_buf(&mut inline_buf, out);
                        collect_structured_node(child, include_details, out);
                    } else {
                        collect_inline_text(child, include_details, &mut inline_buf);
                    }
                }
                flush_inline_buf(&mut inline_buf, out);
            } else {
                let mut inline_buf = String::new();
                for child in arr {
                    collect_inline_text(child, include_details, &mut inline_buf);
                }
                flush_inline_buf(&mut inline_buf, out);
            }
        }
        Value::Object(map) => {
            if should_skip_node(map, include_details) {
                return;
            }
            if map.get("type").and_then(Value::as_str) == Some("structured-content") {
                if let Some(content) = map.get("content") {
                    collect_structured_node(content, include_details, out);
                }
                return;
            }
            if map.get("type").and_then(Value::as_str) == Some("text") {
                if let Some(text) = map.get("text").and_then(Value::as_str) {
                    let cleaned = normalize_whitespace(text);
                    if !cleaned.is_empty() {
                        out.push(cleaned);
                    }
                }
                return;
            }

            let tag = map
                .get("tag")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            let Some(content) = map.get("content") else {
                return;
            };

            match tag.as_str() {
                "li" => {
                    if has_nested_list(content) {
                        collect_structured_node(content, include_details, out);
                    } else {
                        let mut buf = String::new();
                        collect_inline_text(content, include_details, &mut buf);
                        flush_inline_buf(&mut buf, out);
                    }
                }
                "p" | "tr" => {
                    let mut buf = String::new();
                    collect_inline_text(content, include_details, &mut buf);
                    flush_inline_buf(&mut buf, out);
                }
                "div" => {
                    if contains_block_elements(content) {
                        collect_structured_node(content, include_details, out);
                    } else {
                        let mut buf = String::new();
                        collect_inline_text(content, include_details, &mut buf);
                        flush_inline_buf(&mut buf, out);
                    }
                }
                "ol" | "ul" | "table" | "thead" | "tbody" | "tfoot" | "details" => {
                    collect_structured_node(content, include_details, out);
                }
                _ => {
                    if contains_block_elements(content) {
                        collect_structured_node(content, include_details, out);
                    } else {
                        let mut buf = String::new();
                        collect_inline_text(content, include_details, &mut buf);
                        flush_inline_buf(&mut buf, out);
                    }
                }
            }
        }
        _ => {}
    }
}

fn collect_inline_text(node: &Value, include_details: bool, buf: &mut String) {
    match node {
        Value::String(s) => buf.push_str(s),
        Value::Array(arr) => {
            for child in arr {
                collect_inline_text(child, include_details, buf);
            }
        }
        Value::Object(map) => {
            if should_skip_node(map, include_details) {
                return;
            }
            if let Some(kind) = map.get("type").and_then(Value::as_str) {
                match kind {
                    "text" => {
                        if let Some(t) = map.get("text").and_then(Value::as_str) {
                            buf.push_str(t);
                        }
                        return;
                    }
                    "image" => return,
                    "structured-content" => {
                        if let Some(c) = map.get("content") {
                            collect_inline_text(c, include_details, buf);
                        }
                        return;
                    }
                    _ => {}
                }
            }

            let tag = map
                .get("tag")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_ascii_lowercase();
            match tag.as_str() {
                "rt" | "rp" | "img" | "style" | "script" => return,
                "br" => {
                    buf.push(' ');
                    return;
                }
                "td" | "th" => {
                    if !buf.is_empty() && !buf.ends_with(' ') {
                        buf.push(' ');
                    }
                    if let Some(c) = map.get("content") {
                        collect_inline_text(c, include_details, buf);
                    }
                    buf.push(' ');
                    return;
                }
                _ => {}
            }

            if let Some(content) = map.get("content") {
                collect_inline_text(content, include_details, buf);
            }
        }
        _ => {}
    }
}

fn should_skip_node(map: &serde_json::Map<String, Value>, include_details: bool) -> bool {
    let tag = map
        .get("tag")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(tag.as_str(), "style" | "script" | "img" | "rt" | "rp") {
        return true;
    }
    if !include_details && tag == "details" {
        return true;
    }
    if let Some(data) = map.get("data").and_then(Value::as_object) {
        if let Some(dc) = data.get("content").and_then(Value::as_str) {
            if SKIP_DATA_CONTENTS.contains(&dc) {
                return true;
            }
            if !include_details && dc == "examples" {
                return true;
            }
        }
    }
    false
}

fn contains_block_elements(node: &Value) -> bool {
    match node {
        Value::Array(arr) => arr.iter().any(contains_block_elements),
        Value::Object(map) => {
            if let Some(tag) = map.get("tag").and_then(Value::as_str) {
                if matches!(
                    tag.to_ascii_lowercase().as_str(),
                    "ol" | "ul" | "li" | "div" | "p" | "table" | "tr" | "details"
                ) {
                    return true;
                }
            }
            map.get("content").is_some_and(contains_block_elements)
        }
        _ => false,
    }
}

fn has_nested_list(node: &Value) -> bool {
    match node {
        Value::Array(arr) => arr.iter().any(has_nested_list),
        Value::Object(map) => {
            if let Some(tag) = map.get("tag").and_then(Value::as_str) {
                let lower = tag.to_ascii_lowercase();
                if matches!(lower.as_str(), "ol" | "ul") {
                    return true;
                }
                if lower == "details" {
                    return false;
                }
            }
            map.get("content").is_some_and(has_nested_list)
        }
        _ => false,
    }
}

fn flush_inline_buf(buf: &mut String, out: &mut Vec<String>) {
    let cleaned = normalize_whitespace(buf);
    if !cleaned.is_empty() {
        out.push(cleaned);
    }
    buf.clear();
}

pub fn normalize_whitespace(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut prev_space = true;
    for ch in input.chars() {
        if ch.is_whitespace() {
            if !prev_space {
                out.push(' ');
                prev_space = true;
            }
        } else {
            out.push(ch);
            prev_space = false;
        }
    }
    if out.ends_with(' ') {
        out.pop();
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn extracts_plain_string_and_text_object_glosses() {
        let glossary = json!([
            "to eat",
            {"type": "text", "text": "to live on"},
            "to eat"
        ]);
        let glosses = extract_glosses(&glossary);
        assert_eq!(glosses, vec!["to eat", "to live on"]);
    }

    #[test]
    fn extracts_kty_structured_content_and_skips_backlink_and_details() {
        let glossary = json!([
            {
                "type": "structured-content",
                "content": [
                    {
                        "tag": "ol",
                        "data": {"content": "glosses"},
                        "content": [
                            {
                                "tag": "li",
                                "content": [
                                    {
                                        "tag": "div",
                                        "content": [
                                            "吃",
                                            {
                                                "tag": "details",
                                                "data": {"content": "details-entry-examples"},
                                                "content": [
                                                    {"tag": "summary", "content": "3 例"},
                                                    {"tag": "div", "content": "ご飯を食べる"}
                                                ]
                                            }
                                        ]
                                    }
                                ]
                            },
                            {
                                "tag": "li",
                                "content": [
                                    {"tag": "div", "content": ["维持生计"]}
                                ]
                            }
                        ]
                    },
                    {
                        "tag": "div",
                        "data": {"content": "backlink"},
                        "content": [{"tag": "a", "href": "https://zh.wiktionary.org", "content": "Wiktionary"}]
                    }
                ]
            }
        ]);

        let glosses = extract_glosses(&glossary);
        assert_eq!(glosses, vec!["吃", "维持生计"]);
    }

    #[test]
    fn extracts_jitendex_nested_list_and_ruby_without_raw_json() {
        let glossary = json!([
            {
                "type": "structured-content",
                "content": {
                    "tag": "ol",
                    "data": {"content": "definitions"},
                    "content": [
                        {
                            "tag": "li",
                            "content": [
                                {
                                    "tag": "ul",
                                    "data": {"content": "glossary"},
                                    "content": [
                                        {
                                            "tag": "li",
                                            "content": [
                                                "to ",
                                                {"tag": "ruby", "content": ["食", {"tag": "rt", "content": "た"}]},
                                                "eat"
                                            ]
                                        },
                                        {"tag": "li", "content": "to consume"}
                                    ]
                                }
                            ]
                        }
                    ]
                }
            }
        ]);

        let glosses = extract_glosses(&glossary);
        assert_eq!(glosses, vec!["to 食eat", "to consume"]);
        for g in &glosses {
            assert!(!g.contains("structured-content"));
            assert!(!g.contains("\"tag\""));
        }
    }

    #[test]
    fn extracts_non_lemma_deinflection_tuple() {
        let glossary = json!([["おし", ["alternative kanji"]]]);
        let glosses = extract_glosses(&glossary);
        assert_eq!(glosses, vec!["→ おし (alternative kanji)"]);
    }

    #[test]
    fn parses_term_bank_rows_and_merges_tags() {
        let bytes = r#"[
            ["食べる", "たべる", "v1 vt", "v1", 100, ["吃", "to eat"], 1358280, "common"],
            ["ありがとう", "", "int", "", 90, [{"type":"structured-content","content":{"tag":"div","content":"谢谢"}}], 1586820, ""]
        ]"#
        .as_bytes();
        let entries = parse_term_bank_json(bytes).unwrap();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].expression, "食べる");
        assert_eq!(entries[0].reading, "たべる");
        assert_eq!(entries[0].definition_tags, "v1 vt common");
        assert_eq!(entries[0].glosses, vec!["吃", "to eat"]);
        assert_eq!(entries[1].expression, "ありがとう");
        assert_eq!(entries[1].glosses, vec!["谢谢"]);
    }
}
