use std::sync::Mutex;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use futures_util::StreamExt;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use tokio::sync::watch;
use tracing::{debug, warn};
use url::Url;

use crate::asr::cloud_common::{redact_secret_text, sanitize_url_for_log, ConnectionTestResult};
use crate::config::LlmProfileConfig;
use crate::error::{AppError, AppResult};
use crate::translate::prompt::{format_context_turns, render_system_prompt};
use crate::translate::{TranslationProvider, TranslationRequest};

const MIN_TIMEOUT_MS: u64 = 2_000;
const MAX_TIMEOUT_MS: u64 = 120_000;
const TEST_MAX_TIMEOUT_MS: u64 = 20_000;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ChatRole {
    System,
    User,
    Assistant,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatMessage {
    pub role: ChatRole,
    pub content: String,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::System,
            content: content.into(),
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::User,
            content: content.into(),
        }
    }

    pub fn assistant(content: impl Into<String>) -> Self {
        Self {
            role: ChatRole::Assistant,
            content: content.into(),
        }
    }
}

#[derive(Debug, Serialize)]
struct ChatCompletionsRequest<'a> {
    model: &'a str,
    messages: &'a [ChatMessage],
    stream: bool,
    temperature: f32,
    #[serde(skip_serializing_if = "Option::is_none")]
    top_p: Option<f32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    max_tokens: Option<u32>,
}

#[derive(Debug, Deserialize)]
struct ChatCompletionChunk {
    #[serde(default)]
    choices: Vec<StreamChoice>,
    #[serde(default)]
    error: Option<ApiErrorBody>,
}

#[derive(Debug, Deserialize)]
struct StreamChoice {
    #[serde(default)]
    delta: Option<DeltaContent>,
    #[serde(default)]
    message: Option<DeltaContent>,
    #[serde(default)]
    finish_reason: Option<String>,
}

#[derive(Debug, Deserialize)]
struct DeltaContent {
    #[serde(default)]
    content: Option<String>,
}

#[derive(Debug, Deserialize)]
struct ApiErrorBody {
    #[serde(default)]
    message: Option<String>,
}

/// Normalizes an OpenAI-compatible `base_url` to its `/chat/completions` endpoint.
///
/// Accepts URLs with or without a trailing slash as well as full `/chat/completions` URLs,
/// e.g. `http://localhost:11434/v1`, `http://localhost:11434/v1/`, or
/// `https://api.deepseek.com/v1/chat/completions`.
pub fn build_chat_completions_url(base_url: &str) -> AppResult<Url> {
    let trimmed = base_url.trim();
    if trimmed.is_empty() {
        return Err(AppError::InvalidInput(
            "OpenAI-compatible LLM base_url cannot be empty".to_string(),
        ));
    }

    let mut parsed = Url::parse(trimmed).map_err(|err| {
        AppError::InvalidInput(format!("invalid OpenAI-compatible LLM base_url: {err}"))
    })?;
    if !matches!(parsed.scheme(), "http" | "https") {
        return Err(AppError::InvalidInput(format!(
            "OpenAI-compatible LLM base_url must use http:// or https://, got '{}'",
            parsed.scheme()
        )));
    }

    let path_trimmed = parsed.path().trim_end_matches('/');
    let normalized_path = if path_trimmed.ends_with("/chat/completions") {
        path_trimmed.to_string()
    } else if path_trimmed.is_empty() {
        "/chat/completions".to_string()
    } else {
        format!("{path_trimmed}/chat/completions")
    };
    parsed.set_path(&normalized_path);
    Ok(parsed)
}

/// Reusable OpenAI-Compatible HTTP/SSE client shared by `T08` real-time subtitle translation
/// and `T09` AI word/context explanation.
#[derive(Clone)]
pub struct OpenAiCompatLlmClient {
    http: Client,
}

impl OpenAiCompatLlmClient {
    pub fn new() -> AppResult<Self> {
        let http = Client::builder()
            .pool_idle_timeout(Duration::from_secs(60))
            .build()
            .map_err(|err| AppError::Translation(format!("failed to build HTTP client: {err}")))?;
        Ok(Self { http })
    }

    /// Performs a non-streaming `/chat/completions` call and returns the trimmed content.
    pub async fn chat_completion(
        &self,
        profile: &LlmProfileConfig,
        messages: &[ChatMessage],
        cancel_rx: Option<watch::Receiver<bool>>,
    ) -> AppResult<String> {
        let (endpoint_url, model, api_key, timeout) = prepare_request_params(profile)?;
        let payload = ChatCompletionsRequest {
            model: &model,
            messages,
            stream: false,
            temperature: profile.temperature,
            top_p: profile.top_p,
            max_tokens: profile.max_tokens,
        };

        let mut req = self
            .http
            .post(endpoint_url.clone())
            .timeout(timeout)
            .json(&payload);
        if !api_key.is_empty() {
            req = req.bearer_auth(&api_key);
        }

        let resp = send_cancellable(req.send(), cancel_rx.clone(), &api_key).await?;
        let status = resp.status();
        let status_code = status.as_u16();
        let body = read_text_cancellable(resp, cancel_rx, &api_key).await?;

        if !status.is_success() {
            let safe_body = redact_secret_text(body.trim(), &[api_key.as_str()]);
            return Err(AppError::Translation(format_http_error(
                status_code,
                &safe_body,
            )));
        }

        let parsed: ChatCompletionChunk = serde_json::from_str(&body).map_err(|err| {
            let safe_err = redact_secret_text(&err.to_string(), &[api_key.as_str()]);
            AppError::Translation(format!("无法解析模型响应 JSON：{safe_err}"))
        })?;
        if let Some(err_body) = parsed.error {
            let msg = err_body.message.unwrap_or_else(|| "模型返回错误".to_string());
            let safe = redact_secret_text(&msg, &[api_key.as_str()]);
            return Err(AppError::Translation(safe));
        }

        let content = extract_choice_content(&parsed).unwrap_or_default();
        Ok(content.trim().to_string())
    }

    /// Performs a streaming SSE `/chat/completions` call, forwarding incremental text deltas
    /// to `on_delta` (with leading whitespace trimmed before the first non-whitespace token)
    /// and returning the final trimmed text.
    ///
    /// Designed to be called directly by both `T08` real-time translation and `T09` AI context
    /// explanation (`explain_model`).
    pub async fn stream_chat_completion<F>(
        &self,
        profile: &LlmProfileConfig,
        messages: &[ChatMessage],
        mut cancel_rx: Option<watch::Receiver<bool>>,
        mut on_delta: F,
    ) -> AppResult<String>
    where
        F: FnMut(String) + Send,
    {
        if is_cancelled(&cancel_rx) {
            return Err(AppError::Translation("cancelled".to_string()));
        }

        let (endpoint_url, model, api_key, timeout) = prepare_request_params(profile)?;
        let safe_url = sanitize_url_for_log(endpoint_url.as_str());
        let started_at = Instant::now();

        let payload = ChatCompletionsRequest {
            model: &model,
            messages,
            stream: true,
            temperature: profile.temperature,
            top_p: profile.top_p,
            max_tokens: profile.max_tokens,
        };

        let mut req = self
            .http
            .post(endpoint_url)
            .header(reqwest::header::ACCEPT, "text/event-stream")
            .timeout(timeout)
            .json(&payload);
        if !api_key.is_empty() {
            req = req.bearer_auth(&api_key);
        }

        debug!(
            endpoint = %safe_url,
            model = %model,
            has_api_key = !api_key.is_empty(),
            timeout_ms = timeout.as_millis() as u64,
            "Starting OpenAI-compatible SSE chat completion"
        );

        let resp = send_cancellable(req.send(), cancel_rx.clone(), &api_key).await?;
        let status = resp.status();
        let status_code = status.as_u16();
        let content_type = resp
            .headers()
            .get(reqwest::header::CONTENT_TYPE)
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_ascii_lowercase();

        if !status.is_success() {
            let body = read_text_cancellable(resp, cancel_rx, &api_key).await?;
            let safe_body = redact_secret_text(body.trim(), &[api_key.as_str()]);
            let msg = format_http_error(status_code, &safe_body);
            warn!(
                endpoint = %safe_url,
                model = %model,
                status_code,
                error = %msg,
                "OpenAI-compatible LLM request returned HTTP error"
            );
            return Err(AppError::Translation(msg));
        }

        // Graceful fallback if an OpenAI-compatible proxy returns plain JSON instead of SSE.
        if content_type.starts_with("application/json") {
            let body = read_text_cancellable(resp, cancel_rx, &api_key).await?;
            let parsed: ChatCompletionChunk = serde_json::from_str(&body).map_err(|err| {
                let safe_err = redact_secret_text(&err.to_string(), &[api_key.as_str()]);
                AppError::Translation(format!("无法解析模型响应 JSON：{safe_err}"))
            })?;
            if let Some(err_body) = parsed.error {
                let msg = err_body.message.unwrap_or_else(|| "模型返回错误".to_string());
                return Err(AppError::Translation(redact_secret_text(
                    &msg,
                    &[api_key.as_str()],
                )));
            }
            let cleaned = extract_choice_content(&parsed)
                .unwrap_or_default()
                .trim()
                .to_string();
            if !cleaned.is_empty() {
                on_delta(cleaned.clone());
            }
            return Ok(cleaned);
        }

        let mut stream = resp.bytes_stream();
        let mut raw_buf: Vec<u8> = Vec::with_capacity(4096);
        let mut sse_parser = SseEventParser::default();
        let mut full_text = String::new();
        let mut ttft_ms: Option<u64> = None;
        let mut received_finish = false;
        let mut done = false;

        while !done {
            let next_chunk = if let Some(rx) = cancel_rx.as_mut() {
                tokio::select! {
                    biased;
                    _ = rx.wait_for(|&c| c) => {
                        return Err(AppError::Translation("cancelled".to_string()));
                    }
                    chunk = stream.next() => chunk,
                }
            } else {
                stream.next().await
            };

            let Some(chunk_res) = next_chunk else {
                break;
            };

            let chunk = chunk_res.map_err(|err| {
                let is_timeout = err.is_timeout();
                let safe = format_reqwest_error_safe(err, &api_key);
                if is_timeout {
                    AppError::Translation(format!("流式响应超时：{safe}"))
                } else {
                    AppError::Translation(format!("流式读取中断：{safe}"))
                }
            })?;

            raw_buf.extend_from_slice(&chunk);

            while let Some(line_bytes) = take_next_sse_line(&mut raw_buf, false) {
                let line = String::from_utf8_lossy(&line_bytes);
                if let Some(outcome) = sse_parser.feed_line(&line, &api_key)? {
                    if let Some(piece) = outcome.delta {
                        emit_sanitized_delta(
                            &piece,
                            &mut full_text,
                            &mut ttft_ms,
                            started_at,
                            &mut on_delta,
                        );
                    }
                    if outcome.finished {
                        received_finish = true;
                    }
                    if outcome.done {
                        done = true;
                        break;
                    }
                }
            }
        }

        // Flush any remaining buffered SSE lines and pending event at clean EOF.
        if !done {
            while let Some(line_bytes) = take_next_sse_line(&mut raw_buf, true) {
                let line = String::from_utf8_lossy(&line_bytes);
                if let Some(outcome) = sse_parser.feed_line(&line, &api_key)? {
                    if let Some(piece) = outcome.delta {
                        emit_sanitized_delta(
                            &piece,
                            &mut full_text,
                            &mut ttft_ms,
                            started_at,
                            &mut on_delta,
                        );
                    }
                    if outcome.finished {
                        received_finish = true;
                    }
                    if outcome.done {
                        done = true;
                        break;
                    }
                }
            }
        }
        if !done {
            if let Some(outcome) = sse_parser.flush(&api_key)? {
                if let Some(piece) = outcome.delta {
                    emit_sanitized_delta(
                        &piece,
                        &mut full_text,
                        &mut ttft_ms,
                        started_at,
                        &mut on_delta,
                    );
                }
                if outcome.finished {
                    received_finish = true;
                }
                if outcome.done {
                    done = true;
                }
            }
        }

        if !done && !received_finish {
            return Err(AppError::Translation(
                "流式响应提前中断：未收到结束标记".to_string(),
            ));
        }

        let final_text = full_text.trim().to_string();
        debug!(
            endpoint = %safe_url,
            model = %model,
            ttft_ms = ?ttft_ms,
            total_ms = started_at.elapsed().as_millis() as u64,
            chars = final_text.chars().count(),
            "Completed OpenAI-compatible SSE chat completion"
        );

        Ok(final_text)
    }

    /// Tests endpoint reachability, API key validity, and model availability for an LLM profile.
    pub async fn test_connection(
        &self,
        profile: &LlmProfileConfig,
        role_label: &str,
    ) -> ConnectionTestResult {
        let started_at = Instant::now();
        let endpoint_url = match build_chat_completions_url(&profile.base_url) {
            Ok(url) => url,
            Err(err) => {
                return ConnectionTestResult {
                    ok: false,
                    provider: role_label.to_string(),
                    latency_ms: 0,
                    status_code: None,
                    message: err.to_string(),
                };
            }
        };

        let model = profile.model.trim();
        if model.is_empty() {
            return ConnectionTestResult {
                ok: false,
                provider: role_label.to_string(),
                latency_ms: 0,
                status_code: None,
                message: "请先填写模型名称（例如 deepseek-chat / gpt-4o-mini / qwen2.5:7b）"
                    .to_string(),
            };
        }

        let api_key = profile.api_key.trim();
        let timeout_ms = profile.timeout_ms.clamp(MIN_TIMEOUT_MS, TEST_MAX_TIMEOUT_MS);
        let probe_messages = [ChatMessage::user("Reply OK")];
        let payload = ChatCompletionsRequest {
            model,
            messages: &probe_messages,
            stream: false,
            temperature: 0.0,
            top_p: None,
            max_tokens: Some(8),
        };

        let mut req = self
            .http
            .post(endpoint_url.clone())
            .timeout(Duration::from_millis(timeout_ms))
            .json(&payload);
        if !api_key.is_empty() {
            req = req.bearer_auth(api_key);
        }

        let resp = match req.send().await {
            Ok(r) => r,
            Err(err) => {
                let is_timeout = err.is_timeout();
                let safe = format_reqwest_error_safe(err, api_key);
                let message = if is_timeout {
                    format!("连接超时：请检查网络或 Base URL 可达性 ({safe})")
                } else {
                    format!("网络请求失败：{safe}")
                };
                return ConnectionTestResult {
                    ok: false,
                    provider: role_label.to_string(),
                    latency_ms: started_at.elapsed().as_millis() as u64,
                    status_code: None,
                    message,
                };
            }
        };

        let status = resp.status();
        let status_code = status.as_u16();
        let body = match resp.text().await {
            Ok(text) => text,
            Err(err) => {
                let is_timeout = err.is_timeout();
                let safe = format_reqwest_error_safe(err, api_key);
                let message = if is_timeout {
                    format!("读取响应超时：{safe}")
                } else {
                    format!("读取响应失败：{safe}")
                };
                return ConnectionTestResult {
                    ok: false,
                    provider: role_label.to_string(),
                    latency_ms: started_at.elapsed().as_millis() as u64,
                    status_code: Some(status_code),
                    message,
                };
            }
        };
        let safe_body = redact_secret_text(body.trim(), &[api_key]);
        let latency_ms = started_at.elapsed().as_millis() as u64;

        if !status.is_success() {
            return ConnectionTestResult {
                ok: false,
                provider: role_label.to_string(),
                latency_ms,
                status_code: Some(status_code),
                message: format_http_error(status_code, &safe_body),
            };
        }

        let parsed = match serde_json::from_str::<ChatCompletionChunk>(&body) {
            Ok(p) => p,
            Err(err) => {
                let safe_err = redact_secret_text(&err.to_string(), &[api_key]);
                return ConnectionTestResult {
                    ok: false,
                    provider: role_label.to_string(),
                    latency_ms,
                    status_code: Some(status_code),
                    message: format!("端点未返回有效的 OpenAI 兼容 JSON 响应：{safe_err}"),
                };
            }
        };

        if let Some(err_body) = parsed.error {
            let msg = err_body.message.unwrap_or_else(|| "模型返回错误".to_string());
            return ConnectionTestResult {
                ok: false,
                provider: role_label.to_string(),
                latency_ms,
                status_code: Some(status_code),
                message: redact_secret_text(&msg, &[api_key]),
            };
        }

        if parsed.choices.is_empty() {
            return ConnectionTestResult {
                ok: false,
                provider: role_label.to_string(),
                latency_ms,
                status_code: Some(status_code),
                message: "端点响应缺少有效的 choices 字段，请检查 Base URL 与模型名称".to_string(),
            };
        }

        ConnectionTestResult {
            ok: true,
            provider: role_label.to_string(),
            latency_ms,
            status_code: Some(status_code),
            message: format!("连接成功（模型 {model} 可用，耗时 {latency_ms}ms）"),
        }
    }
}

#[async_trait]
impl TranslationProvider for OpenAiCompatLlmClient {
    async fn translate_stream(
        &self,
        req: TranslationRequest,
        profile: &LlmProfileConfig,
        on_delta: Box<dyn Fn(String) + Send + Sync>,
    ) -> Result<String, AppError> {
        let context_block = format_context_turns(&req.context);
        let system_prompt = render_system_prompt(
            &profile.system_prompt,
            &req.target_language,
            &req.glossary_block,
            &context_block,
        );
        let messages = [
            ChatMessage::system(system_prompt),
            ChatMessage::user(req.text_ja),
        ];

        // Wrap `Fn` callback in a tiny mutex-free closure adapter for `FnMut`.
        let cb = Mutex::new(on_delta);
        self.stream_chat_completion(profile, &messages, None, move |delta| {
            if let Ok(guard) = cb.lock() {
                (guard)(delta);
            }
        })
        .await
    }
}

#[derive(Debug, Default, PartialEq, Eq)]
struct SseEventOutcome {
    delta: Option<String>,
    finished: bool,
    done: bool,
}

#[derive(Debug, Default)]
struct SseEventParser {
    data_lines: Vec<String>,
}

impl SseEventParser {
    fn feed_line(&mut self, line: &str, api_key: &str) -> AppResult<Option<SseEventOutcome>> {
        if line.is_empty() {
            return self.flush(api_key);
        }
        if line.starts_with(':') {
            return Ok(None);
        }
        if let Some(raw_data) = line.strip_prefix("data:") {
            // Per SSE spec, strip at most one leading space after `data:`.
            let data = raw_data.strip_prefix(' ').unwrap_or(raw_data);
            if data.trim() == "[DONE]" {
                let mut outcome = self.flush(api_key)?.unwrap_or_default();
                outcome.finished = true;
                outcome.done = true;
                return Ok(Some(outcome));
            }
            self.data_lines.push(data.to_string());
            return Ok(None);
        }
        if line == "data" {
            self.data_lines.push(String::new());
            return Ok(None);
        }
        Ok(None)
    }

    fn flush(&mut self, api_key: &str) -> AppResult<Option<SseEventOutcome>> {
        if self.data_lines.is_empty() {
            return Ok(None);
        }
        let joined = self.data_lines.join("\n");
        self.data_lines.clear();
        let data = joined.trim();
        if data.is_empty() {
            return Ok(None);
        }
        if data == "[DONE]" {
            return Ok(Some(SseEventOutcome {
                delta: None,
                finished: true,
                done: true,
            }));
        }

        let chunk: ChatCompletionChunk = match serde_json::from_str(data) {
            Ok(parsed) => parsed,
            Err(_) => {
                // Ignore non-JSON control frames or provider keepalive payloads cleanly.
                return Ok(None);
            }
        };

        if let Some(err_body) = chunk.error {
            let msg = err_body.message.unwrap_or_else(|| "流式推理返回错误".to_string());
            return Err(AppError::Translation(redact_secret_text(&msg, &[api_key])));
        }

        let delta = extract_choice_content(&chunk).filter(|content| !content.is_empty());
        let finished = chunk.choices.iter().any(|choice| {
            choice
                .finish_reason
                .as_deref()
                .is_some_and(|reason| !reason.trim().is_empty())
        });

        if delta.is_none() && !finished {
            Ok(None)
        } else {
            Ok(Some(SseEventOutcome {
                delta,
                finished,
                done: false,
            }))
        }
    }
}

/// Extracts the next SSE line separated by `\r\n`, `\n`, or `\r` from raw bytes without
/// breaking multi-byte UTF-8 sequences or splitting a `\r\n` pair across chunks.
fn take_next_sse_line(buf: &mut Vec<u8>, eof: bool) -> Option<Vec<u8>> {
    if let Some(pos) = buf.iter().position(|&b| b == b'\n' || b == b'\r') {
        if buf[pos] == b'\r' {
            if pos + 1 < buf.len() {
                let consume = if buf[pos + 1] == b'\n' { pos + 2 } else { pos + 1 };
                let line = buf[..pos].to_vec();
                buf.drain(..consume);
                return Some(line);
            }
            if !eof {
                return None;
            }
            let line = buf[..pos].to_vec();
            buf.drain(..=pos);
            return Some(line);
        }
        let line = buf[..pos].to_vec();
        buf.drain(..=pos);
        return Some(line);
    }

    if eof && !buf.is_empty() {
        return Some(std::mem::take(buf));
    }
    None
}

fn format_reqwest_error_safe(err: reqwest::Error, api_key: &str) -> String {
    redact_secret_text(&err.without_url().to_string(), &[api_key])
}

fn emit_sanitized_delta<F: FnMut(String)>(
    piece: &str,
    full_text: &mut String,
    ttft_ms: &mut Option<u64>,
    started_at: Instant,
    on_delta: &mut F,
) {
    let emitted = if full_text.is_empty() {
        piece.trim_start()
    } else {
        piece
    };
    if emitted.is_empty() {
        return;
    }
    if ttft_ms.is_none() {
        *ttft_ms = Some(started_at.elapsed().as_millis() as u64);
    }
    full_text.push_str(emitted);
    on_delta(emitted.to_string());
}

fn extract_choice_content(chunk: &ChatCompletionChunk) -> Option<String> {
    let choice = chunk.choices.first()?;
    choice
        .delta
        .as_ref()
        .and_then(|d| d.content.clone())
        .or_else(|| choice.message.as_ref().and_then(|m| m.content.clone()))
}

fn prepare_request_params(profile: &LlmProfileConfig) -> AppResult<(Url, String, String, Duration)> {
    let endpoint_url = build_chat_completions_url(&profile.base_url)?;
    let model = profile.model.trim().to_string();
    if model.is_empty() {
        return Err(AppError::InvalidInput(
            "OpenAI-compatible LLM model cannot be empty".to_string(),
        ));
    }
    let api_key = profile.api_key.trim().to_string();
    let timeout_ms = profile.timeout_ms.clamp(MIN_TIMEOUT_MS, MAX_TIMEOUT_MS);
    Ok((endpoint_url, model, api_key, Duration::from_millis(timeout_ms)))
}

fn is_cancelled(cancel_rx: &Option<watch::Receiver<bool>>) -> bool {
    cancel_rx.as_ref().is_some_and(|rx| *rx.borrow())
}

async fn send_cancellable(
    fut: impl std::future::Future<Output = Result<reqwest::Response, reqwest::Error>>,
    mut cancel_rx: Option<watch::Receiver<bool>>,
    api_key: &str,
) -> AppResult<reqwest::Response> {
    let res = if let Some(rx) = cancel_rx.as_mut() {
        tokio::select! {
            biased;
            _ = rx.wait_for(|&c| c) => {
                return Err(AppError::Translation("cancelled".to_string()));
            }
            r = fut => r,
        }
    } else {
        fut.await
    };

    res.map_err(|err| {
        let is_timeout = err.is_timeout();
        let safe = format_reqwest_error_safe(err, api_key);
        if is_timeout {
            AppError::Translation(format!("请求超时：请检查网络或端点可达性 ({safe})"))
        } else {
            AppError::Translation(format!("网络请求失败：{safe}"))
        }
    })
}

async fn read_text_cancellable(
    resp: reqwest::Response,
    mut cancel_rx: Option<watch::Receiver<bool>>,
    api_key: &str,
) -> AppResult<String> {
    let res = if let Some(rx) = cancel_rx.as_mut() {
        tokio::select! {
            biased;
            _ = rx.wait_for(|&c| c) => {
                return Err(AppError::Translation("cancelled".to_string()));
            }
            r = resp.text() => r,
        }
    } else {
        resp.text().await
    };

    res.map_err(|err| {
        let safe = format_reqwest_error_safe(err, api_key);
        AppError::Translation(format!("读取响应失败：{safe}"))
    })
}

fn format_http_error(status: u16, safe_body: &str) -> String {
    let snippet = extract_error_snippet(safe_body);
    match status {
        401 | 403 => format!("鉴权失败（HTTP {status}）：请检查 API Key 是否有效。{snippet}"),
        404 => format!("接口或模型不存在（HTTP 404）：请检查 Base URL 与模型名称。{snippet}"),
        429 => format!("请求限流或配额不足（HTTP 429）：请检查账户余额或速率限制。{snippet}"),
        400 | 422 => format!("请求参数或模型不可用（HTTP {status}）：{snippet}"),
        500..=599 => format!("模型服务异常（HTTP {status}）：{snippet}"),
        _ => format!("翻译请求失败（HTTP {status}）：{snippet}"),
    }
}

fn extract_error_snippet(body: &str) -> String {
    if body.is_empty() {
        return String::new();
    }
    if let Ok(val) = serde_json::from_str::<serde_json::Value>(body) {
        if let Some(msg) = val
            .pointer("/error/message")
            .or_else(|| val.get("message"))
            .or_else(|| val.get("detail"))
            .and_then(|v| v.as_str())
        {
            return truncate_chars(msg.trim(), 180);
        }
    }
    truncate_chars(body, 180)
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let mut out: String = s.chars().take(max_chars).collect();
    if s.chars().count() > max_chars {
        out.push_str("...");
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_chat_completions_url_variants() {
        assert_eq!(
            build_chat_completions_url("http://localhost:11434/v1")
                .unwrap()
                .as_str(),
            "http://localhost:11434/v1/chat/completions"
        );
        assert_eq!(
            build_chat_completions_url("http://localhost:11434/v1/")
                .unwrap()
                .as_str(),
            "http://localhost:11434/v1/chat/completions"
        );
        assert_eq!(
            build_chat_completions_url("https://api.deepseek.com/v1/chat/completions")
                .unwrap()
                .as_str(),
            "https://api.deepseek.com/v1/chat/completions"
        );
        assert_eq!(
            build_chat_completions_url(
                "https://demo.openai.azure.com/openai/deployments/gpt4?api-version=2024-06-01"
            )
            .unwrap()
            .as_str(),
            "https://demo.openai.azure.com/openai/deployments/gpt4/chat/completions?api-version=2024-06-01"
        );
        assert_eq!(
            build_chat_completions_url(
                "https://demo.openai.azure.com/openai/deployments/gpt4/chat/completions?api-version=2024-06-01"
            )
            .unwrap()
            .as_str(),
            "https://demo.openai.azure.com/openai/deployments/gpt4/chat/completions?api-version=2024-06-01"
        );
        assert!(build_chat_completions_url("").is_err());
        assert!(build_chat_completions_url("ws://localhost:11434/v1").is_err());
    }

    #[test]
    fn parses_multiline_sse_events_crlf_cr_and_finish_reason() {
        let mut buf = Vec::new();
        let mut parser = SseEventParser::default();

        // Multi-line data event with CRLF + standalone CR framing and finish_reason.
        buf.extend_from_slice(
            b": keepalive\r\ndata: {\r\ndata:   \"choices\":[{\"delta\":{\"content\":\"\xe4\xbd\xa0\xe5\xa5\xbd\"},\"finish_reason\":\"stop\"}]\r\ndata: }\r\n\r\ndata: [DONE]\r",
        );

        let mut outcomes = Vec::new();
        while let Some(line_bytes) = take_next_sse_line(&mut buf, false) {
            let line = String::from_utf8_lossy(&line_bytes);
            if let Some(o) = parser.feed_line(&line, "").unwrap() {
                outcomes.push(o);
            }
        }
        while let Some(line_bytes) = take_next_sse_line(&mut buf, true) {
            let line = String::from_utf8_lossy(&line_bytes);
            if let Some(o) = parser.feed_line(&line, "").unwrap() {
                outcomes.push(o);
            }
        }
        if let Some(o) = parser.flush("").unwrap() {
            outcomes.push(o);
        }

        assert_eq!(outcomes.len(), 2);
        assert_eq!(outcomes[0].delta.as_deref(), Some("你好"));
        assert!(outcomes[0].finished);
        assert!(!outcomes[0].done);
        assert!(outcomes[1].done);

        let mut err_parser = SseEventParser::default();
        assert!(err_parser
            .feed_line(
                r#"data: {"error":{"message":"invalid key sk-secret-12345"}}"#,
                "sk-secret-12345"
            )
            .unwrap()
            .is_none());
        let err = err_parser.feed_line("", "sk-secret-12345").unwrap_err();
        assert!(!err.to_string().contains("sk-secret-12345"));
        assert!(err.to_string().contains("[REDACTED]"));
    }
}
