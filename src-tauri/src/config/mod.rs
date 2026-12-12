use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use serde::{Deserialize, Deserializer, Serialize};
use uuid::Uuid;

use crate::error::{AppError, AppResult};

fn default_true() -> bool {
    true
}

fn default_accent_preset() -> String {
    "shiro".to_string()
}

fn default_accent_custom_hex() -> String {
    "#E0759A".to_string()
}

fn default_active_scene_preset_id() -> String {
    "idol_live".to_string()
}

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
pub enum SubtitleDisplayMode {
    OriginalOnly,
    TranslatedOnly,
    #[default]
    Bilingual,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AppearanceSettings {
    #[serde(default = "default_accent_preset")]
    pub accent_preset: String,
    #[serde(default = "default_accent_custom_hex")]
    pub accent_custom_hex: String,
    #[serde(default)]
    pub reduced_motion: bool,
    #[serde(default)]
    pub onboarding_completed: bool,
}

impl Default for AppearanceSettings {
    fn default() -> Self {
        Self {
            accent_preset: default_accent_preset(),
            accent_custom_hex: default_accent_custom_hex(),
            reduced_motion: false,
            onboarding_completed: false,
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum AsrProviderKind {
    #[default]
    LocalWhisper,
    Deepgram,
    #[serde(alias = "openai_compatible")]
    OpenaiCompat,
}

impl AsrProviderKind {
    pub fn as_config_str(self) -> &'static str {
        match self {
            Self::LocalWhisper => "local_whisper",
            Self::Deepgram => "deepgram",
            Self::OpenaiCompat => "openai_compat",
        }
    }

    pub fn as_provider_id(self) -> &'static str {
        match self {
            Self::LocalWhisper => "local_whisper",
            Self::Deepgram => "deepgram",
            Self::OpenaiCompat => "openai_compatible",
        }
    }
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
            threshold: 0.42,
            min_speech_ms: 160,
            min_silence_ms: 600,
            max_speech_ms: 15_000,
        }
    }
}

fn default_deepgram_base_url() -> String {
    "wss://api.deepgram.com/v1/listen".to_string()
}

fn default_deepgram_model() -> String {
    "nova-3".to_string()
}

fn default_deepgram_endpointing_ms() -> u32 {
    300
}

fn default_openai_asr_base_url() -> String {
    "https://api.openai.com/v1".to_string()
}

fn default_openai_asr_model() -> String {
    "whisper-1".to_string()
}

fn default_openai_asr_timeout_ms() -> u64 {
    20_000
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct DeepgramAsrConfig {
    #[serde(default = "default_deepgram_base_url")]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_deepgram_model")]
    pub model: String,
    #[serde(default = "default_deepgram_endpointing_ms")]
    pub endpointing_ms: u32,
    #[serde(default = "default_true")]
    pub enable_keyterms: bool,
}

impl Default for DeepgramAsrConfig {
    fn default() -> Self {
        Self {
            base_url: default_deepgram_base_url(),
            api_key: String::new(),
            model: default_deepgram_model(),
            endpointing_ms: default_deepgram_endpointing_ms(),
            enable_keyterms: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct OpenAiAsrConfig {
    #[serde(default = "default_openai_asr_base_url")]
    pub base_url: String,
    #[serde(default)]
    pub api_key: String,
    #[serde(default = "default_openai_asr_model")]
    pub model: String,
    #[serde(default = "default_openai_asr_timeout_ms")]
    pub timeout_ms: u64,
}

impl Default for OpenAiAsrConfig {
    fn default() -> Self {
        Self {
            base_url: default_openai_asr_base_url(),
            api_key: String::new(),
            model: default_openai_asr_model(),
            timeout_ms: default_openai_asr_timeout_ms(),
        }
    }
}

/// Backward-compatible alias retained for earlier T01 imports.
pub type CloudAsrEndpoint = OpenAiAsrConfig;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AsrSettings {
    pub provider: AsrProviderKind,
    pub local_backend: LocalComputeBackend,
    pub local_model: String,
    pub language: String,
    pub vad: VadSettings,
    pub deepgram: DeepgramAsrConfig,
    #[serde(alias = "openai_asr")]
    pub openai_compat: OpenAiAsrConfig,
}

impl Default for AsrSettings {
    fn default() -> Self {
        Self {
            provider: AsrProviderKind::LocalWhisper,
            local_backend: LocalComputeBackend::Auto,
            local_model: "kotoba-whisper-v2-q5_0".to_string(),
            language: "ja".to_string(),
            vad: VadSettings::default(),
            deepgram: DeepgramAsrConfig::default(),
            openai_compat: OpenAiAsrConfig::default(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(default)]
pub struct LlmProviderEndpoint {
    pub id: String,
    pub name: String,
    pub base_url: String,
    pub api_key: String,
    pub default_model: String,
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

fn deserialize_double_option<'de, T, D>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    T: Deserialize<'de>,
    D: Deserializer<'de>,
{
    Option::<T>::deserialize(deserializer).map(Some)
}

#[derive(Debug, Default, Deserialize)]
#[serde(default)]
struct LlmProfilePatch {
    id: Option<String>,
    name: Option<String>,
    base_url: Option<String>,
    api_key: Option<String>,
    model: Option<String>,
    system_prompt: Option<String>,
    temperature: Option<f32>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    top_p: Option<Option<f32>>,
    #[serde(default, deserialize_with = "deserialize_double_option")]
    max_tokens: Option<Option<u32>>,
    timeout_ms: Option<u64>,
    context_window_sentences: Option<usize>,
}

fn deserialize_explain_model<'de, D>(deserializer: D) -> Result<LlmProfileConfig, D::Error>
where
    D: Deserializer<'de>,
{
    let patch = LlmProfilePatch::deserialize(deserializer)?;
    let mut cfg = LlmProfileConfig::default_explain();
    if let Some(v) = patch.id {
        cfg.id = v;
    }
    if let Some(v) = patch.name {
        cfg.name = v;
    }
    if let Some(v) = patch.base_url {
        cfg.base_url = v;
    }
    if let Some(v) = patch.api_key {
        cfg.api_key = v;
    }
    if let Some(v) = patch.model {
        cfg.model = v;
    }
    if let Some(v) = patch.system_prompt {
        cfg.system_prompt = v;
    }
    if let Some(v) = patch.temperature {
        cfg.temperature = v;
    }
    if let Some(v) = patch.top_p {
        cfg.top_p = v;
    }
    if let Some(v) = patch.max_tokens {
        cfg.max_tokens = v;
    }
    if let Some(v) = patch.timeout_ms {
        cfg.timeout_ms = v;
    }
    if let Some(v) = patch.context_window_sentences {
        cfg.context_window_sentences = v;
    }
    Ok(cfg)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct TranslationSettings {
    pub enabled: bool,
    pub target_language: String,
    pub realtime_model: LlmProfileConfig,
    #[serde(
        default = "LlmProfileConfig::default_explain",
        deserialize_with = "deserialize_explain_model"
    )]
    pub explain_model: LlmProfileConfig,
    pub explain_follows_realtime: bool,
    #[serde(default)]
    pub providers: Vec<LlmProviderEndpoint>,
}

impl Default for TranslationSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            target_language: "zh-CN".to_string(),
            realtime_model: LlmProfileConfig::default_realtime(),
            explain_model: LlmProfileConfig::default_explain(),
            explain_follows_realtime: false,
            providers: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(default)]
struct OverlaySettingsRaw {
    font_size: u32,
    ruby_size: u32,
    opacity: f32,
    max_lines: u8,
    show_furigana: bool,
    display_mode: Option<SubtitleDisplayMode>,
    show_translation: Option<bool>,
    click_through_locked: bool,
    font_family: Option<String>,
    original_color: Option<String>,
    translation_color: Option<String>,
    #[serde(default = "default_true")]
    use_accent_highlight: bool,
}

impl Default for OverlaySettingsRaw {
    fn default() -> Self {
        Self {
            font_size: 24,
            ruby_size: 12,
            opacity: 0.84,
            max_lines: 2,
            show_furigana: true,
            display_mode: None,
            show_translation: None,
            click_through_locked: false,
            font_family: None,
            original_color: None,
            translation_color: None,
            use_accent_highlight: true,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(from = "OverlaySettingsRaw")]
pub struct OverlaySettings {
    pub font_size: u32,
    pub ruby_size: u32,
    pub opacity: f32,
    pub max_lines: u8,
    pub show_furigana: bool,
    pub display_mode: SubtitleDisplayMode,
    #[serde(default, skip_serializing)]
    pub show_translation: Option<bool>,
    pub click_through_locked: bool,
    #[serde(default)]
    pub font_family: Option<String>,
    #[serde(default)]
    pub original_color: Option<String>,
    #[serde(default)]
    pub translation_color: Option<String>,
    #[serde(default = "default_true")]
    pub use_accent_highlight: bool,
}

impl From<OverlaySettingsRaw> for OverlaySettings {
    fn from(raw: OverlaySettingsRaw) -> Self {
        let display_mode = match raw.display_mode {
            Some(mode) => mode,
            None => match raw.show_translation {
                Some(false) => SubtitleDisplayMode::OriginalOnly,
                Some(true) | None => SubtitleDisplayMode::Bilingual,
            },
        };

        Self {
            font_size: raw.font_size,
            ruby_size: raw.ruby_size,
            opacity: raw.opacity,
            max_lines: raw.max_lines,
            show_furigana: raw.show_furigana,
            display_mode,
            show_translation: None,
            click_through_locked: raw.click_through_locked,
            font_family: raw.font_family,
            original_color: raw.original_color,
            translation_color: raw.translation_color,
            use_accent_highlight: raw.use_accent_highlight,
        }
    }
}

impl Default for OverlaySettings {
    fn default() -> Self {
        Self::from(OverlaySettingsRaw::default())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ScenePreset {
    pub id: String,
    pub name: String,
    pub icon: String,
    pub is_builtin: bool,
    pub preferred_audio_mode: Option<String>,
    pub glossary_profile_id: Option<String>,
    pub display_mode: SubtitleDisplayMode,
    pub show_furigana: bool,
    pub translation_enabled: bool,
    pub overlay_opacity: f32,
    pub overlay_max_lines: u8,
    pub overlay_font_size: u32,
    pub lock_click_through_on_start: bool,
    #[serde(default)]
    pub asr_provider_override: Option<AsrProviderKind>,
    #[serde(default)]
    pub source_language_override: Option<String>,
    #[serde(default)]
    pub target_language_override: Option<String>,
    #[serde(default)]
    pub translation_provider_override: Option<String>,
    #[serde(default)]
    pub translation_model_override: Option<String>,
    #[serde(default)]
    pub system_prompt_override: Option<String>,
}

impl Default for ScenePreset {
    fn default() -> Self {
        Self {
            id: "custom".to_string(),
            name: "自定义场景".to_string(),
            icon: "sparkles".to_string(),
            is_builtin: false,
            preferred_audio_mode: Some("process".to_string()),
            glossary_profile_id: None,
            display_mode: SubtitleDisplayMode::Bilingual,
            show_furigana: true,
            translation_enabled: true,
            overlay_opacity: 0.84,
            overlay_max_lines: 2,
            overlay_font_size: 24,
            lock_click_through_on_start: false,
            asr_provider_override: None,
            source_language_override: None,
            target_language_override: None,
            translation_provider_override: None,
            translation_model_override: None,
            system_prompt_override: None,
        }
    }
}

pub fn default_scene_presets() -> Vec<ScenePreset> {
    vec![
        ScenePreset {
            id: "idol_live".to_string(),
            name: "偶像直播".to_string(),
            icon: "sparkles".to_string(),
            is_builtin: true,
            preferred_audio_mode: Some("process".to_string()),
            glossary_profile_id: None,
            display_mode: SubtitleDisplayMode::Bilingual,
            show_furigana: true,
            translation_enabled: true,
            overlay_opacity: 0.84,
            overlay_max_lines: 2,
            overlay_font_size: 24,
            lock_click_through_on_start: false,
            ..ScenePreset::default()
        },
        ScenePreset {
            id: "language_study".to_string(),
            name: "语言学习".to_string(),
            icon: "book-open".to_string(),
            is_builtin: true,
            preferred_audio_mode: Some("system".to_string()),
            glossary_profile_id: None,
            display_mode: SubtitleDisplayMode::Bilingual,
            show_furigana: true,
            translation_enabled: true,
            overlay_opacity: 0.9,
            overlay_max_lines: 3,
            overlay_font_size: 24,
            lock_click_through_on_start: false,
            ..ScenePreset::default()
        },
        ScenePreset {
            id: "video".to_string(),
            name: "视频 / 番剧".to_string(),
            icon: "tv".to_string(),
            is_builtin: true,
            preferred_audio_mode: Some("process".to_string()),
            glossary_profile_id: None,
            display_mode: SubtitleDisplayMode::Bilingual,
            show_furigana: false,
            translation_enabled: true,
            overlay_opacity: 0.78,
            overlay_max_lines: 2,
            overlay_font_size: 22,
            lock_click_through_on_start: false,
            ..ScenePreset::default()
        },
        ScenePreset {
            id: "game".to_string(),
            name: "游戏游玩".to_string(),
            icon: "gamepad-2".to_string(),
            is_builtin: true,
            preferred_audio_mode: Some("process".to_string()),
            glossary_profile_id: None,
            display_mode: SubtitleDisplayMode::TranslatedOnly,
            show_furigana: false,
            translation_enabled: true,
            overlay_opacity: 0.75,
            overlay_max_lines: 1,
            overlay_font_size: 22,
            lock_click_through_on_start: true,
            ..ScenePreset::default()
        },
    ]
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

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ModelMirrorMode {
    #[default]
    Official,
    HfMirror,
    Custom,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum ProxyMode {
    #[default]
    System,
    None,
    Custom,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Deserialize)]
pub struct ModelDownloadNetworkConfig {
    #[serde(rename = "mirror_mode")]
    pub model_mirror: ModelMirrorMode,
    pub custom_mirror_url: Option<String>,
    pub proxy_mode: ProxyMode,
    pub custom_proxy_url: Option<String>,
}

fn is_zero_u64(v: &u64) -> bool {
    *v == 0
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AppConfig {
    /// Monotonic runtime commit revision for cross-window stale-response rejection
    /// (stripped when persisting `config.json`).
    #[serde(default, skip_serializing_if = "is_zero_u64")]
    pub config_revision: u64,
    pub theme: ThemeMode,
    #[serde(default)]
    pub appearance: AppearanceSettings,
    pub asr: AsrSettings,
    pub translation: TranslationSettings,
    pub overlay: OverlaySettings,
    pub shortcuts: ShortcutSettings,
    pub storage: StorageSettings,
    #[serde(default = "default_scene_presets")]
    pub scene_presets: Vec<ScenePreset>,
    #[serde(default = "default_active_scene_preset_id")]
    pub active_scene_preset_id: String,
    #[serde(default = "default_true")]
    pub minimize_to_tray: bool,
    #[serde(default)]
    pub model_mirror: ModelMirrorMode,
    #[serde(default)]
    pub custom_mirror_url: Option<String>,
    #[serde(default)]
    pub proxy_mode: ProxyMode,
    #[serde(default)]
    pub custom_proxy_url: Option<String>,
    #[serde(default)]
    pub github: crate::releases::Network,
}

impl AppConfig {
    pub fn download_network_config(&self) -> ModelDownloadNetworkConfig {
        ModelDownloadNetworkConfig {
            model_mirror: self.model_mirror,
            custom_mirror_url: self.custom_mirror_url.clone(),
            proxy_mode: self.proxy_mode,
            custom_proxy_url: self.custom_proxy_url.clone(),
        }
    }
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            config_revision: 0,
            theme: ThemeMode::default(),
            appearance: AppearanceSettings::default(),
            asr: AsrSettings::default(),
            translation: TranslationSettings::default(),
            overlay: OverlaySettings::default(),
            shortcuts: ShortcutSettings::default(),
            storage: StorageSettings::default(),
            scene_presets: default_scene_presets(),
            active_scene_preset_id: default_active_scene_preset_id(),
            minimize_to_tray: true,
            model_mirror: ModelMirrorMode::default(),
            custom_mirror_url: None,
            proxy_mode: ProxyMode::default(),
            custom_proxy_url: None,
            github: Default::default(),
        }
    }
}

type OnCommitHook = Arc<dyn Fn(&AppConfig) + Send + Sync>;

pub struct ConfigStore {
    path: PathBuf,
    state: RwLock<AppConfig>,
    revision: AtomicU64,
    write_lock: Mutex<()>,
    on_commit: RwLock<Option<OnCommitHook>>,
}

impl ConfigStore {
    pub fn load_or_init(path: PathBuf) -> AppResult<Self> {
        let mut config = if path.exists() {
            let content = fs::read_to_string(&path)?;
            serde_json::from_str::<AppConfig>(&content)?
        } else {
            let default_cfg = AppConfig::default();
            write_json_atomic(&path, &default_cfg)?;
            default_cfg
        };
        config.config_revision = 1;

        Ok(Self {
            path,
            state: RwLock::new(config),
            revision: AtomicU64::new(1),
            write_lock: Mutex::new(()),
            on_commit: RwLock::new(None),
        })
    }

    /// Registers a single post-commit listener invoked in strict commit order while holding the
    /// serialized write lock (after disk flush and memory swap, without holding `state`).
    pub fn set_on_commit(&self, hook: OnCommitHook) {
        if let Ok(mut slot) = self.on_commit.write() {
            *slot = Some(hook);
        }
    }

    pub fn get(&self) -> AppResult<AppConfig> {
        let guard = self
            .state
            .read()
            .map_err(|_| AppError::Internal("config lock poisoned".to_string()))?;
        Ok(guard.clone())
    }

    pub fn update(&self, config: AppConfig) -> AppResult<AppConfig> {
        let _write_guard = self
            .write_lock
            .lock()
            .map_err(|_| AppError::Internal("config write lock poisoned".to_string()))?;
        self.commit_locked(config)
    }

    /// Atomically reads the latest config, applies `mutate`, persists to disk, updates memory,
    /// and notifies subscribers in strict commit order.
    pub fn update_with<F>(&self, mutate: F) -> AppResult<AppConfig>
    where
        F: FnOnce(&mut AppConfig),
    {
        let _write_guard = self
            .write_lock
            .lock()
            .map_err(|_| AppError::Internal("config write lock poisoned".to_string()))?;
        let mut next = self.get()?;
        mutate(&mut next);
        self.commit_locked(next)
    }

    /// Like `update_with`, but skips disk write and subscriber notification when `mutate` returns `false`.
    pub fn update_with_if_changed<F>(&self, mutate: F) -> AppResult<Option<AppConfig>>
    where
        F: FnOnce(&mut AppConfig) -> bool,
    {
        let _write_guard = self
            .write_lock
            .lock()
            .map_err(|_| AppError::Internal("config write lock poisoned".to_string()))?;
        let mut next = self.get()?;
        if !mutate(&mut next) {
            return Ok(None);
        }
        self.commit_locked(next).map(Some)
    }

    fn commit_locked(&self, mut config: AppConfig) -> AppResult<AppConfig> {
        let mut disk_config = config.clone();
        disk_config.config_revision = 0;
        write_json_atomic(&self.path, &disk_config)?;
        let next_rev = self.revision.fetch_add(1, Ordering::AcqRel) + 1;
        config.config_revision = next_rev;
        {
            let mut guard = self
                .state
                .write()
                .map_err(|_| AppError::Internal("config lock poisoned".to_string()))?;
            *guard = config.clone();
        }
        let hook = self.on_commit.read().ok().and_then(|slot| slot.clone());
        if let Some(cb) = hook {
            cb(&config);
        }
        Ok(config)
    }
}

fn write_json_atomic(path: &PathBuf, config: &AppConfig) -> AppResult<()> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }

    let file_name = path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("config.json");
    let tmp_name = format!("{file_name}.{}.{}.tmp", std::process::id(), Uuid::new_v4().simple());
    let tmp_path = path.with_file_name(tmp_name);

    let serialized = serde_json::to_vec_pretty(config)?;
    let write_res = (|| -> std::io::Result<()> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp_path)?;
        file.write_all(&serialized)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(err) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err.into());
    }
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

    #[test]
    fn legacy_config_migrates_show_translation_to_display_mode_ssot() {
        let dir = tempdir().expect("create temp dir");
        let cfg_path = dir.path().join("config.json");

        let legacy_json = r#"{
            "theme": "dark",
            "overlay": {
                "font_size": 26,
                "ruby_size": 13,
                "opacity": 0.85,
                "max_lines": 2,
                "show_furigana": true,
                "show_translation": false,
                "click_through_locked": false
            }
        }"#;
        fs::write(&cfg_path, legacy_json).expect("write legacy config");

        let store = ConfigStore::load_or_init(cfg_path.clone()).expect("load legacy config");
        let cfg = store.get().expect("read migrated config");

        assert_eq!(cfg.theme, ThemeMode::Dark);
        assert_eq!(cfg.appearance.accent_preset, "shiro");
        assert_eq!(cfg.overlay.display_mode, SubtitleDisplayMode::OriginalOnly);
        assert_eq!(cfg.overlay.show_translation, None);
        assert_eq!(cfg.scene_presets.len(), 4);
        assert_eq!(cfg.active_scene_preset_id, "idol_live");

        store.update(cfg).expect("persist migrated config");
        let written = fs::read_to_string(&cfg_path).expect("read written json");
        assert!(written.contains("\"display_mode\": \"original_only\""));
        assert!(!written.contains("show_translation"));
    }

    #[test]
    fn scene_preset_overrides_and_providers_roundtrip() {
        let dir = tempdir().expect("create temp dir");
        let cfg_path = dir.path().join("config.json");

        let store = ConfigStore::load_or_init(cfg_path.clone()).expect("init config");
        let mut cfg = store.get().expect("read default config");

        cfg.appearance.accent_preset = "sakura".to_string();
        cfg.appearance.reduced_motion = true;
        cfg.overlay.display_mode = SubtitleDisplayMode::TranslatedOnly;
        cfg.translation.providers.push(LlmProviderEndpoint {
            id: "deepseek".to_string(),
            name: "DeepSeek 官方".to_string(),
            base_url: "https://api.deepseek.com/v1".to_string(),
            api_key: "sk-ds-demo".to_string(),
            default_model: "deepseek-chat".to_string(),
        });
        if let Some(idol) = cfg.scene_presets.iter_mut().find(|p| p.id == "idol_live") {
            idol.glossary_profile_id = Some("glossary-idol-a".to_string());
            idol.translation_provider_override = Some("deepseek".to_string());
            idol.translation_model_override = Some("deepseek-chat".to_string());
            idol.target_language_override = Some("zh-CN".to_string());
            idol.system_prompt_override = Some("自然口语化翻译偶像舞台 MC".to_string());
        }

        store.update(cfg.clone()).expect("save config");
        let reloaded = ConfigStore::load_or_init(cfg_path).expect("reload config");
        let loaded = reloaded.get().expect("get reloaded");
        assert_eq!(loaded, cfg);
        assert_eq!(loaded.translation.providers.len(), 1);
        let idol = loaded
            .scene_presets
            .iter()
            .find(|p| p.id == "idol_live")
            .expect("idol_live preset exists");
        assert_eq!(idol.glossary_profile_id.as_deref(), Some("glossary-idol-a"));
        assert_eq!(
            idol.translation_provider_override.as_deref(),
            Some("deepseek")
        );
    }

    #[test]
    fn cloud_asr_config_supports_legacy_fields_and_t05_aliases() {
        let legacy_json = r#"{
            "asr": {
                "provider": "openai_compatible",
                "deepgram": {
                    "base_url": "wss://api.deepgram.com/v1/listen",
                    "api_key": "dg_test",
                    "model": "nova-3"
                },
                "openai_asr": {
                    "base_url": "https://api.groq.com/openai/v1",
                    "api_key": "gsk_test",
                    "model": "whisper-large-v3-turbo",
                    "timeout_ms": 12000
                }
            }
        }"#;

        let parsed: AppConfig = serde_json::from_str(legacy_json).expect("deserialize aliases");
        assert_eq!(parsed.asr.provider, AsrProviderKind::OpenaiCompat);
        assert_eq!(parsed.asr.deepgram.endpointing_ms, 300);
        assert!(parsed.asr.deepgram.enable_keyterms);
        assert_eq!(
            parsed.asr.openai_compat.base_url,
            "https://api.groq.com/openai/v1"
        );
        assert_eq!(parsed.asr.openai_compat.model, "whisper-large-v3-turbo");
        assert_eq!(parsed.asr.openai_compat.timeout_ms, 12_000);
        assert_eq!(parsed.model_mirror, ModelMirrorMode::Official);
        assert_eq!(parsed.custom_mirror_url, None);
        assert_eq!(parsed.proxy_mode, ProxyMode::System);
        assert_eq!(parsed.custom_proxy_url, None);
    }

    #[test]
    fn model_download_network_settings_roundtrip_and_default_compat() {
        let dir = tempdir().expect("create temp dir");
        let cfg_path = dir.path().join("config.json");

        let legacy_json = r#"{"theme": "light"}"#;
        fs::write(&cfg_path, legacy_json).expect("write legacy config");

        let store = ConfigStore::load_or_init(cfg_path.clone()).expect("load legacy");
        let mut cfg = store.get().expect("read config");
        assert_eq!(cfg.model_mirror, ModelMirrorMode::Official);
        assert_eq!(cfg.proxy_mode, ProxyMode::System);
        assert!(cfg.custom_mirror_url.is_none());
        assert!(cfg.custom_proxy_url.is_none());

        cfg.model_mirror = ModelMirrorMode::Custom;
        cfg.custom_mirror_url = Some("https://mirror.example.com".to_string());
        cfg.proxy_mode = ProxyMode::Custom;
        cfg.custom_proxy_url = Some("socks5://127.0.0.1:10808".to_string());
        store.update(cfg.clone()).expect("persist");

        let reloaded = ConfigStore::load_or_init(cfg_path).expect("reload");
        let loaded = reloaded.get().expect("get reloaded");
        assert_eq!(loaded, cfg);
    }

    #[test]
    fn partial_explain_model_preserves_explain_defaults_and_explicit_nulls() {
        let partial_json = r#"{
            "translation": {
                "explain_model": {
                    "model": "deepseek-chat",
                    "max_tokens": null
                }
            }
        }"#;
        let parsed: AppConfig = serde_json::from_str(partial_json).expect("deserialize partial");
        let defaults = LlmProfileConfig::default_explain();
        assert_eq!(parsed.translation.explain_model.model, "deepseek-chat");
        assert_eq!(parsed.translation.explain_model.max_tokens, None);
        assert_eq!(
            parsed.translation.explain_model.system_prompt,
            defaults.system_prompt
        );
        assert_eq!(
            parsed.translation.explain_model.timeout_ms,
            defaults.timeout_ms
        );
        assert_eq!(
            parsed.translation.explain_model.context_window_sentences,
            defaults.context_window_sentences
        );
        assert_eq!(parsed.translation.explain_model.top_p, defaults.top_p);
    }
}
