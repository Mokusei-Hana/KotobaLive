use std::fs::{self, File};
use std::io::Write;
use std::path::PathBuf;
use std::sync::RwLock;

use serde::{Deserialize, Serialize};

use crate::error::{AppError, AppResult};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    #[default]
    System,
    Light,
    Dark,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AsrProviderKind {
    #[default]
    LocalWhisper,
    Deepgram,
    OpenaiCompat,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "lowercase")]
pub enum LocalComputeBackend {
    #[default]
    Auto,
    Cuda,
    Vulkan,
    Cpu,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct VadSettings {
    pub threshold: f32,
    pub min_speech_ms: u32,
    pub min_silence_ms: u32,
    pub max_speech_ms: u32,
}

impl Default for VadSettings {
    fn default() -> Self {
        Self {
            threshold: 0.5,
            min_speech_ms: 250,
            min_silence_ms: 450,
            max_speech_ms: 15_000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct CloudAsrEndpoint {
    pub base_url: String,
    pub api_key: String,
    pub model: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AsrSettings {
    pub provider: AsrProviderKind,
    pub local_backend: LocalComputeBackend,
    pub local_model: String,
    pub language: String,
    pub vad: VadSettings,
    pub deepgram: CloudAsrEndpoint,
    pub openai_compat: CloudAsrEndpoint,
}

impl Default for AsrSettings {
    fn default() -> Self {
        Self {
            provider: AsrProviderKind::LocalWhisper,
            local_backend: LocalComputeBackend::Auto,
            local_model: "kotoba-whisper-v2-q5_0".to_string(),
            language: "ja".to_string(),
            vad: VadSettings::default(),
            deepgram: CloudAsrEndpoint {
                base_url: "wss://api.deepgram.com/v1/listen".to_string(),
                api_key: String::new(),
                model: "nova-3".to_string(),
            },
            openai_compat: CloudAsrEndpoint {
                base_url: "https://api.openai.com/v1".to_string(),
                api_key: String::new(),
                model: "whisper-1".to_string(),
            },
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct LlmProfileConfig {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub model: String,
    pub system_prompt: String,
    pub temperature: f32,
    pub top_p: Option<f32>,
    pub max_tokens: Option<u32>,
    pub timeout_ms: u64,
    pub context_window_sentences: usize,
}

impl Default for LlmProfileConfig {
    fn default() -> Self {
        Self::default_realtime()
    }
}

impl LlmProfileConfig {
    pub fn default_realtime() -> Self {
        Self {
            id: "realtime-default".to_string(),
            name: "实时字幕翻译".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
            model: "gpt-4o-mini".to_string(),
            system_prompt: concat!(
                "你是一名专业的日语字幕实时翻译助手。请将用户输入的日语台词准确、自然、口语化地翻译为 {{target_lang}}。\n",
                "仅输出译文本身，不要添加解释、引号或多余前后缀。\n\n",
                "专有名词术语表（若出现请严格采用指定译名）：\n{{glossary}}\n\n",
                "最近上下文：\n{{context}}"
            )
            .to_string(),
            temperature: 0.2,
            top_p: Some(0.95),
            max_tokens: Some(256),
            timeout_ms: 15_000,
            context_window_sentences: 4,
        }
    }

    pub fn default_explain() -> Self {
        Self {
            id: "explain-default".to_string(),
            name: "AI 语境解析".to_string(),
            base_url: "https://api.openai.com/v1".to_string(),
            api_key: String::new(),
            model: "gpt-4o-mini".to_string(),
            system_prompt: concat!(
                "你是一名精于日语教学的语言导师。请使用 {{target_lang}} 简明拆解目标词语或句型在当前台词中的具体含义、活用形式与语感。\n",
                "请保持结构清晰、重点突出，优先结合上下文解释。\n\n",
                "当前场景术语表：\n{{glossary}}\n\n",
                "台词上下文：\n{{context}}"
            )
            .to_string(),
            temperature: 0.3,
            top_p: Some(0.95),
            max_tokens: Some(512),
            timeout_ms: 20_000,
            context_window_sentences: 2,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TranslationSettings {
    pub enabled: bool,
    pub target_language: String,
    pub realtime_model: LlmProfileConfig,
    pub explain_model: LlmProfileConfig,
    pub explain_follows_realtime: bool,
}

impl Default for TranslationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            target_language: "zh-CN".to_string(),
            realtime_model: LlmProfileConfig::default_realtime(),
            explain_model: LlmProfileConfig::default_explain(),
            explain_follows_realtime: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct OverlaySettings {
    pub font_size: u32,
    pub ruby_size: u32,
    pub opacity: f32,
    pub max_lines: usize,
    pub show_furigana: bool,
    pub show_translation: bool,
    pub click_through_locked: bool,
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self {
            font_size: 24,
            ruby_size: 12,
            opacity: 0.88,
            max_lines: 2,
            show_furigana: true,
            show_translation: true,
            click_through_locked: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ShortcutSettings {
    pub toggle_overlay: String,
    pub toggle_click_through_lock: String,
    pub toggle_capture: String,
}

impl Default for ShortcutSettings {
    fn default() -> Self {
        Self {
            toggle_overlay: "Alt+Shift+O".to_string(),
            toggle_click_through_lock: "Alt+Shift+L".to_string(),
            toggle_capture: "Alt+Shift+R".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct StorageSettings {
    pub audio_cache_max_mb: u64,
    pub retain_session_audio: bool,
}

impl Default for StorageSettings {
    fn default() -> Self {
        Self {
            audio_cache_max_mb: 512,
            retain_session_audio: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
#[serde(default)]
pub struct AppConfig {
    pub theme: ThemeMode,
    pub asr: AsrSettings,
    pub translation: TranslationSettings,
    pub overlay: OverlaySettings,
    pub shortcuts: ShortcutSettings,
    pub storage: StorageSettings,
}

pub struct ConfigStore {
    path: PathBuf,
    state: RwLock<AppConfig>,
}

impl ConfigStore {
    pub fn load_or_init(path: PathBuf) -> AppResult<Self> {
        let config = if path.exists() {
            let content = fs::read_to_string(&path)?;
            serde_json::from_str::<AppConfig>(&content)?
        } else {
            let default_cfg = AppConfig::default();
            write_json_atomic(&path, &default_cfg)?;
            default_cfg
        };

        Ok(Self {
            path,
            state: RwLock::new(config),
        })
    }

    pub fn get(&self) -> AppResult<AppConfig> {
        let guard = self
            .state
            .read()
            .map_err(|_| AppError::Internal("config lock poisoned".to_string()))?;
        Ok(guard.clone())
    }

    pub fn update(&self, config: AppConfig) -> AppResult<AppConfig> {
        let mut guard = self
            .state
            .write()
            .map_err(|_| AppError::Internal("config lock poisoned".to_string()))?;
        write_json_atomic(&self.path, &config)?;
        *guard = config.clone();
        Ok(config)
    }
}

fn write_json_atomic(path: &PathBuf, config: &AppConfig) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let tmp_path = path.with_extension("json.tmp");
    let serialized = serde_json::to_vec_pretty(config)?;
    {
        let mut file = File::create(&tmp_path)?;
        file.write_all(&serialized)?;
        file.sync_all()?;
    }
    fs::rename(&tmp_path, path)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn dual_llm_config_persists_independently() {
        let dir = tempdir().expect("create temp dir");
        let cfg_path = dir.path().join("config.json");

        let store = ConfigStore::load_or_init(cfg_path.clone()).expect("init config");
        let mut cfg = store.get().expect("read default config");

        cfg.translation.realtime_model.base_url = "http://localhost:11434/v1".to_string();
        cfg.translation.realtime_model.model = "sakura-7b-qwen2.5".to_string();
        cfg.translation.realtime_model.temperature = 0.1;
        cfg.translation.realtime_model.context_window_sentences = 6;

        cfg.translation.explain_model.base_url = "https://api.deepseek.com/v1".to_string();
        cfg.translation.explain_model.api_key = "sk-explain-test".to_string();
        cfg.translation.explain_model.model = "deepseek-chat".to_string();
        cfg.translation.explain_model.temperature = 0.4;
        cfg.translation.explain_model.context_window_sentences = 2;
        cfg.translation.explain_follows_realtime = false;

        store.update(cfg.clone()).expect("save updated config");

        let reloaded = ConfigStore::load_or_init(cfg_path).expect("reload config");
        let loaded_cfg = reloaded.get().expect("read reloaded config");
        assert_eq!(loaded_cfg, cfg);
        assert_ne!(
            loaded_cfg.translation.realtime_model.base_url,
            loaded_cfg.translation.explain_model.base_url
        );
    }
}
