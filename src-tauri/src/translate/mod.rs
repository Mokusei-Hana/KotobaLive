pub mod openai_client;
pub mod prompt;
pub mod service;

use async_trait::async_trait;
use serde::{Deserialize, Serialize};

use crate::config::LlmProfileConfig;
use crate::error::{AppError, AppResult};

pub use openai_client::{build_chat_completions_url, ChatMessage, ChatRole, OpenAiCompatLlmClient};
pub use prompt::{format_context_turns, format_target_language, render_system_prompt};
pub use service::{
    resolve_effective_explain_config, resolve_effective_realtime_config, EffectiveRealtimeConfig,
    TranslationService, MAX_CONCURRENT_TRANSLATIONS, MAX_CONTEXT_WINDOW,
};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ContextTurn {
    pub text_ja: String,
    pub translation: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranslationRequest {
    pub utterance_id: String,
    pub text_ja: String,
    pub target_language: String,
    pub context: Vec<ContextTurn>,
    pub glossary_block: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TranslationDeltaEvent {
    pub utterance_id: String,
    pub delta: String,
    pub full_text: String,
    pub is_done: bool,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum TranslationRole {
    Realtime,
    Explain,
}

impl TranslationRole {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Realtime => "realtime",
            Self::Explain => "explain",
        }
    }
}

pub fn parse_translation_role(input: &str) -> AppResult<TranslationRole> {
    match input.trim().to_ascii_lowercase().as_str() {
        "realtime" | "translate" | "translation" => Ok(TranslationRole::Realtime),
        "explain" | "ai_explain" => Ok(TranslationRole::Explain),
        other => Err(AppError::InvalidInput(format!(
            "unsupported translation profile role '{other}'; expected 'realtime' or 'explain'"
        ))),
    }
}

/// Built-in provider metadata template for one-click form autofill in Settings (`T14b`).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LlmPreset {
    pub id: String,
    pub name: String,
    pub description: String,
    pub base_url: String,
    pub default_model: String,
    pub requires_api_key: bool,
    pub is_local: bool,
    pub recommended_temperature: f32,
}

pub fn list_llm_presets() -> Vec<LlmPreset> {
    vec![
        LlmPreset {
            id: "deepseek".to_string(),
            name: "DeepSeek".to_string(),
            description: "高性价比云端中文翻译与语境解析模型".to_string(),
            base_url: "https://api.deepseek.com/v1".to_string(),
            default_model: "deepseek-chat".to_string(),
            requires_api_key: true,
            is_local: false,
            recommended_temperature: 0.2,
        },
        LlmPreset {
            id: "openai".to_string(),
            name: "OpenAI".to_string(),
            description: "OpenAI 官方接口（GPT-4o mini 等低延迟模型）".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            default_model: "gpt-4o-mini".to_string(),
            requires_api_key: true,
            is_local: false,
            recommended_temperature: 0.2,
        },
        LlmPreset {
            id: "gemini".to_string(),
            name: "Google Gemini (OpenAI 兼容)".to_string(),
            description: "Gemini OpenAI 兼容端点，适合低延迟多语种翻译".to_string(),
            base_url: "https://generativelanguage.googleapis.com/v1beta/openai".to_string(),
            default_model: "gemini-2.5-flash".to_string(),
            requires_api_key: true,
            is_local: false,
            recommended_temperature: 0.2,
        },
        LlmPreset {
            id: "siliconflow".to_string(),
            name: "SiliconFlow 硅基流动".to_string(),
            description: "国内高速云端推理网关（支持 Qwen / DeepSeek 等开源模型）".to_string(),
            base_url: "https://api.siliconflow.cn/v1".to_string(),
            default_model: "Qwen/Qwen2.5-7B-Instruct".to_string(),
            requires_api_key: true,
            is_local: false,
            recommended_temperature: 0.2,
        },
        LlmPreset {
            id: "ollama".to_string(),
            name: "Ollama 本地".to_string(),
            description: "本地 Ollama 服务，免 API Key，离线隐私运行".to_string(),
            base_url: "http://localhost:11434/v1".to_string(),
            default_model: "qwen2.5:7b".to_string(),
            requires_api_key: false,
            is_local: true,
            recommended_temperature: 0.2,
        },
        LlmPreset {
            id: "lm_studio".to_string(),
            name: "LM Studio 本地".to_string(),
            description: "本地 LM Studio OpenAI 兼容服务，免 API Key".to_string(),
            base_url: "http://localhost:1234/v1".to_string(),
            default_model: "local-model".to_string(),
            requires_api_key: false,
            is_local: true,
            recommended_temperature: 0.2,
        },
        LlmPreset {
            id: "sakura_local".to_string(),
            name: "SakuraLLM 本地".to_string(),
            description: "专精轻小说与二次元日译中的本地 llama-server / SakuraLLM 端点".to_string(),
            base_url: "http://127.0.0.1:8080/v1".to_string(),
            default_model: "sakura-7b-qwen2.5-v1.0".to_string(),
            requires_api_key: false,
            is_local: true,
            recommended_temperature: 0.1,
        },
    ]
}

#[async_trait]
pub trait TranslationProvider: Send + Sync {
    async fn translate_stream(
        &self,
        req: TranslationRequest,
        profile: &LlmProfileConfig,
        on_delta: Box<dyn Fn(String) + Send + Sync>,
    ) -> Result<String, AppError>;
}

/// Sink for forwarding streaming translation deltas to Tauri IPC (`subtitle:translation`).
pub trait TranslationEventSink: Send + Sync + 'static {
    fn on_delta(&self, event: TranslationDeltaEvent);
}

#[derive(Default)]
pub struct NoopTranslationEventSink;

impl TranslationEventSink for NoopTranslationEventSink {
    fn on_delta(&self, _event: TranslationDeltaEvent) {}
}
