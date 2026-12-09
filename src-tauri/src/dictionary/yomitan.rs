use std::collections::HashSet;
use std::fmt;
use std::fs::File;
use std::io::{self, BufReader, Read};
use std::path::Path;

use serde::de::{self, DeserializeSeed, Deserializer, SeqAccess, Visitor};
use serde::Deserialize;
use serde_json::Value;
use zip::ZipArchive;

use crate::error::{AppError, AppResult};

/// Maximum uncompressed size allowed for `index.json` (2 MiB).
pub const MAX_INDEX_JSON_BYTES: u64 = 2 * 1024 * 1024;
/// Maximum uncompressed size allowed for a single `term_bank_*.json` member (128 MiB).
pub const MAX_TERM_BANK_BYTES: u64 = 128 * 1024 * 1024;
/// Maximum cumulative uncompressed bytes allowed across all parsed members in one `.zip` (1 GiB).
pub const MAX_TOTAL_UNCOMPRESSED_BYTES: u64 = 1024 * 1024 * 1024;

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

/// Opens a Yomitan `.zip` package, validates that it contains exactly one dictionary root
/// (`index.json`), parses `index.json` with an uncompressed byte cap, and returns the sorted list
/// of `term_bank_*.json` member names belonging to that dictionary directory.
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

    let mut index_members: Vec<(String, String)> = Vec::new();
    let mut all_term_banks: Vec<(String, u32, String)> = Vec::new();

    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|err| AppError::Dictionary(format!("读取 ZIP 条目失败：{err}")))?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().to_string();
        if is_ignored_zip_metadata_path(&name) {
            continue;
        }
        let (dir_prefix, file_name) = split_zip_dir_and_file(&name);
        if file_name == "index.json" {
            index_members.push((dir_prefix, name));
        } else if let Some(num) = parse_term_bank_number(file_name) {
            all_term_banks.push((dir_prefix, num, name));
        }
    }

    if index_members.is_empty() {
        return Err(AppError::Dictionary(
            "无效的 Yomitan 词典包：缺少 index.json".to_string(),
        ));
    }
    if index_members.len() > 1 {
        return Err(AppError::Dictionary(format!(
            "压缩包内包含多个词典目录（共 {} 个 index.json），请分别导入单个 Yomitan 词典包",
            index_members.len()
        )));
    }

    let (root_dir, index_name) = index_members.remove(0);

    let index: YomitanIndex = {
        let entry = archive
            .by_name(&index_name)
            .map_err(|err| AppError::Dictionary(format!("读取 index.json 失败：{err}")))?;
        let mut total_bytes = 0u64;
        let mut bounded = BoundedReader::new(
            entry,
            MAX_INDEX_JSON_BYTES,
            &mut total_bytes,
            MAX_TOTAL_UNCOMPRESSED_BYTES,
        );
        let mut buf = Vec::new();
        bounded.read_to_end(&mut buf).map_err(|err| {
            AppError::Dictionary(format!("读取 index.json 失败：{err}"))
        })?;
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

    let mut term_banks: Vec<(u32, String)> = all_term_banks
        .into_iter()
        .filter(|(dir, _, _)| dir == &root_dir)
        .map(|(_, num, name)| (num, name))
        .collect();

    if term_banks.is_empty() {
        return Err(AppError::Dictionary(
            "该 Yomitan 词典包不含 term_bank_*.json 词条文件".to_string(),
        ));
    }

    term_banks.sort_by(|a, b| a.0.cmp(&b.0).then_with(|| a.1.cmp(&b.1)));
    let sorted_names = term_banks.into_iter().map(|(_, n)| n).collect();

    Ok((archive, index, sorted_names))
}

fn is_ignored_zip_metadata_path(name: &str) -> bool {
    name.split('/').any(|seg| seg == "__MACOSX")
        || name
            .rsplit('/')
            .next()
            .is_some_and(|file| file.starts_with("._"))
}

fn split_zip_dir_and_file(name: &str) -> (String, &str) {
    match name.rsplit_once('/') {
        Some((dir, file)) => (dir.to_string(), file),
        None => (String::new(), name),
    }
}

fn parse_term_bank_number(file_name: &str) -> Option<u32> {
    let rest = file_name.strip_prefix("term_bank_")?;
    let num_str = rest.strip_suffix(".json")?;
    num_str.parse::<u32>().ok()
}

/// Reader wrapper that enforces per-member and cumulative uncompressed byte caps to prevent
/// ZIP bomb OOMs during streaming decompression.
pub struct BoundedReader<'a, R: Read> {
    inner: R,
    member_read: u64,
    member_limit: u64,
    total_read: &'a mut u64,
    total_limit: u64,
}

impl<'a, R: Read> BoundedReader<'a, R> {
    pub fn new(
        inner: R,
        member_limit: u64,
        total_read: &'a mut u64,
        total_limit: u64,
    ) -> Self {
        Self {
            inner,
            member_read: 0,
            member_limit,
            total_read,
            total_limit,
        }
    }
}

impl<R: Read> Read for BoundedReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let member_rem = self.member_limit.saturating_sub(self.member_read);
        let total_rem = self.total_limit.saturating_sub(*self.total_read);
        let allowed = member_rem.min(total_rem);

        // Allow reading up to `allowed + 1` bytes so we distinguish exact limit from overflow.
        let max_to_read = if allowed == u64::MAX {
            buf.len()
        } else {
            (allowed.saturating_add(1)).min(buf.len() as u64) as usize
        };
        if max_to_read == 0 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Yomitan 词典解压体积超过安全上限，已中止导入",
            ));
        }

        let n = self.inner.read(&mut buf[..max_to_read])?;
        if n == 0 {
            return Ok(0);
        }

        self.member_read = self.member_read.saturating_add(n as u64);
        *self.total_read = self.total_read.saturating_add(n as u64);
        if self.member_read > self.member_limit || *self.total_read > self.total_limit {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "Yomitan 词典解压体积超过安全上限，已中止导入",
            ));
        }
        Ok(n)
    }
}

/// Streams a single Yomitan v3 `term_bank_*.json` file element-by-element without buffering the
/// entire JSON array in memory, validating required Yomitan v3 row structure and invoking
/// `on_entry` for each valid parsed entry.
pub fn stream_term_bank_json<R, F>(reader: R, bank_name: &str, mut on_entry: F) -> AppResult<()>
where
    R: Read,
    F: FnMut(ParsedTermEntry) -> AppResult<()>,
{
    struct TermBankSeed<'a, F> {
        bank_name: &'a str,
        on_entry: &'a mut F,
        app_err: &'a mut Option<AppError>,
    }

    impl<'de, F> DeserializeSeed<'de> for TermBankSeed<'_, F>
    where
        F: FnMut(ParsedTermEntry) -> AppResult<()>,
    {
        type Value = ();

        fn deserialize<D>(self, deserializer: D) -> Result<Self::Value, D::Error>
        where
            D: Deserializer<'de>,
        {
            struct TermBankVisitor<'a, F> {
                bank_name: &'a str,
                on_entry: &'a mut F,
                app_err: &'a mut Option<AppError>,
            }

            impl<'de, F> Visitor<'de> for TermBankVisitor<'_, F>
            where
                F: FnMut(ParsedTermEntry) -> AppResult<()>,
            {
                type Value = ();

                fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
                    formatter.write_str("a Yomitan v3 term_bank JSON array")
                }

                fn visit_seq<A>(self, mut seq: A) -> Result<Self::Value, A::Error>
                where
                    A: SeqAccess<'de>,
                {
                    let mut row_idx: usize = 0;
                    while let Some(row) = seq.next_element::<Value>()? {
                        row_idx += 1;
                        match parse_term_bank_row(&row, self.bank_name, row_idx) {
                            Ok(Some(entry)) => {
                                if let Err(err) = (self.on_entry)(entry) {
                                    *self.app_err = Some(err);
                                    return Err(de::Error::custom("aborted by callback"));
                                }
                            }
                            Ok(None) => {}
                            Err(err) => {
                                *self.app_err = Some(err);
                                return Err(de::Error::custom("invalid term_bank row"));
                            }
                        }
                    }
                    Ok(())
                }
            }

            deserializer.deserialize_seq(TermBankVisitor {
                bank_name: self.bank_name,
                on_entry: self.on_entry,
                app_err: self.app_err,
            })
        }
    }

    let buffered = BufReader::new(reader);
    let mut de = serde_json::Deserializer::from_reader(buffered);
    let mut app_err: Option<AppError> = None;

    let res = TermBankSeed {
        bank_name,
        on_entry: &mut on_entry,
        app_err: &mut app_err,
    }
    .deserialize(&mut de);

    if let Some(err) = app_err {
        return Err(err);
    }

    res.map_err(|err| AppError::Dictionary(format!("解析 {bank_name} JSON 失败：{err}")))?;
    de.end()
        .map_err(|err| AppError::Dictionary(format!("解析 {bank_name} 尾部数据失败：{err}")))?;
    Ok(())
}

/// Parses a single Yomitan v3 `term_bank_*.json` byte slice into cleaned entries.
pub fn parse_term_bank_json(bytes: &[u8]) -> AppResult<Vec<ParsedTermEntry>> {
    let mut out = Vec::new();
    stream_term_bank_json(bytes, "term_bank.json", |entry| {
        out.push(entry);
        Ok(())
    })?;
    Ok(out)
}

fn parse_term_bank_row(
    row: &Value,
    bank_name: &str,
    row_idx: usize,
) -> AppResult<Option<ParsedTermEntry>> {
    let Some(arr) = row.as_array() else {
        return Err(AppError::Dictionary(format!(
            "{bank_name} 第 {row_idx} 行格式损坏：预期为词条数组"
        )));
    };
    if arr.len() < 6 {
        return Err(AppError::Dictionary(format!(
            "{bank_name} 第 {row_idx} 行字段不足：预期至少 6 项，实际 {} 项",
            arr.len()
        )));
    }

    let Some(expression_raw) = arr[0].as_str() else {
        return Err(AppError::Dictionary(format!(
            "{bank_name} 第 {row_idx} 行格式损坏：expression 必须为字符串"
        )));
    };
    let expression = expression_raw.trim().to_string();
    if expression.is_empty() {
        return Err(AppError::Dictionary(format!(
            "{bank_name} 第 {row_idx} 行格式损坏：expression 不能为空"
        )));
    }

    let Some(reading_raw) = arr[1].as_str() else {
        return Err(AppError::Dictionary(format!(
            "{bank_name} 第 {row_idx} 行格式损坏：reading 必须为字符串"
        )));
    };
    let reading = reading_raw.trim().to_string();

    let def_tags = match &arr[2] {
        Value::String(s) => s.trim(),
        Value::Null => "",
        _ => {
            return Err(AppError::Dictionary(format!(
                "{bank_name} 第 {row_idx} 行格式损坏：definitionTags 必须为字符串或 null"
            )));
        }
    };

    let rules = match &arr[3] {
        Value::String(s) => s.trim().to_string(),
        Value::Null => String::new(),
        _ => {
            return Err(AppError::Dictionary(format!(
                "{bank_name} 第 {row_idx} 行格式损坏：rules 必须为字符串"
            )));
        }
    };

    let score = arr[4]
        .as_i64()
        .or_else(|| arr[4].as_f64().map(|f| f.round() as i64))
        .ok_or_else(|| {
            AppError::Dictionary(format!(
                "{bank_name} 第 {row_idx} 行格式损坏：score 必须为数字"
            ))
        })?;

    if !arr[5].is_array() {
        return Err(AppError::Dictionary(format!(
            "{bank_name} 第 {row_idx} 行格式损坏：glossary 必须为数组"
        )));
    }

    let glosses = extract_glosses(&arr[5]);
    if glosses.is_empty() {
        // Structurally valid entry with no textual glosses (e.g. image-only entry) -> skip cleanly.
        return Ok(None);
    }

    let sequence = arr.get(6).and_then(Value::as_i64).unwrap_or(0);
    let term_tags = arr.get(7).and_then(Value::as_str).unwrap_or("").trim();
    let combined_tags = merge_tag_strings(def_tags, term_tags);

    Ok(Some(ParsedTermEntry {
        expression,
        reading,
        definition_tags: combined_tags,
        rules,
        score,
        glosses,
        sequence,
    }))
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
                    if contains_block_elements(content) {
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
                "td" | "th" | "p" | "div" | "li" | "tr" => {
                    if !buf.is_empty() && !buf.ends_with(' ') {
                        buf.push(' ');
                    }
                    if let Some(c) = map.get("content") {
                        collect_inline_text(c, include_details, buf);
                    }
                    if !buf.is_empty() && !buf.ends_with(' ') {
                        buf.push(' ');
                    }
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

    #[test]
    fn separates_block_paragraphs_inside_li_and_rejects_malformed_rows() {
        let glossary = json!([
            {
                "type": "structured-content",
                "content": {
                    "tag": "ul",
                    "content": [
                        {
                            "tag": "li",
                            "content": [
                                {"tag": "p", "content": "to eat"},
                                {"tag": "p", "content": "to live on"}
                            ]
                        }
                    ]
                }
            }
        ]);
        assert_eq!(extract_glosses(&glossary), vec!["to eat", "to live on"]);

        let malformed = r#"[["食べる", "たべる", "v1"]]"#.as_bytes();
        assert!(parse_term_bank_json(malformed).is_err());

        // Image-only structurally valid entry should skip cleanly without failing.
        let image_only =
            r#"[["絵", "え", "", "", 0, [{"type":"image","path":"a.png"}], 1, ""]]"#.as_bytes();
        assert!(parse_term_bank_json(image_only).unwrap().is_empty());
    }
}
