import type {
  AppConfig,
  ConfigPatch,
  ConnectionTestResult,
  LlmPreset,
  LlmProviderEndpoint,
  LocalModelInfo,
  OverlaySettingsPatch,
  ShortcutSettings,
  ShortcutUpdateResult,
  SubtitleToken,
  ThemeMode,
  VadSettings,
} from "@/lib/ipc";
import type { ResolvedThemeMode } from "@/design-system";

export type SettingsSectionId =
  | "appearance"
  | "asr"
  | "translation"
  | "dictionaries"
  | "system";

export interface SettingsCenterViewProps {
  config: AppConfig;
  resolvedThemeMode: ResolvedThemeMode;
  appDataDir?: string;
  isPortable?: boolean;
  isCaptureRunning?: boolean;
  initialSection?: SettingsSectionId;
  onPatchConfig: (patch: ConfigPatch) => Promise<AppConfig>;
  onSetTheme: (theme: ThemeMode) => Promise<AppConfig>;
  onPatchOverlay: (patch: OverlaySettingsPatch) => Promise<AppConfig>;
  onUpsertTranslationProvider: (
    endpoint: LlmProviderEndpoint,
  ) => Promise<AppConfig>;
  onDeleteTranslationProvider: (id: string) => Promise<AppConfig>;
  onUpdateShortcuts: (
    shortcuts: ShortcutSettings,
  ) => Promise<ShortcutUpdateResult>;
  onReopenOnboarding: () => void;
  onNotice: (status: string | null, error?: string | null) => void;
  onPickOpenFile?: (opts: {
    title: string;
    extensions: string[];
  }) => Promise<string | null>;
  onOpenDataDir?: () => Promise<void>;
  onTestProviderEndpoint?: (
    endpoint: LlmProviderEndpoint,
  ) => Promise<ConnectionTestResult>;
}

export function extractUrlOrigin(rawUrl: string): string | null {
  const trimmed = rawUrl.trim();
  if (!trimmed) return null;
  try {
    return new URL(trimmed).origin.toLowerCase();
  } catch {
    return trimmed.toLowerCase();
  }
}

export function shouldClearApiKeyOnPresetChange(
  prevBaseUrl: string,
  nextBaseUrl: string,
): boolean {
  const prevOrigin = extractUrlOrigin(prevBaseUrl);
  const nextOrigin = extractUrlOrigin(nextBaseUrl);
  if (!prevOrigin) return false;
  return prevOrigin !== nextOrigin;
}

export const DEFAULT_SHORTCUTS: ShortcutSettings = {
  toggle_overlay: "Alt+Shift+O",
  toggle_click_through_lock: "Alt+Shift+L",
  toggle_capture: "Alt+Shift+R",
};

export const DEFAULT_VAD_SETTINGS: VadSettings = {
  threshold: 0.42,
  min_speech_ms: 160,
  min_silence_ms: 600,
  max_speech_ms: 15000,
};

export const SOURCE_LANGUAGE_OPTIONS = [
  { value: "ja", label: "日语 (ja · 默认)" },
  { value: "en", label: "英语 (en)" },
  { value: "zh", label: "中文 (zh)" },
  { value: "ko", label: "韩语 (ko)" },
  { value: "auto", label: "自动检测 (auto)" },
] as const;

export const TARGET_LANGUAGE_OPTIONS = [
  { value: "zh-CN", label: "简体中文 (zh-CN)" },
  { value: "zh-TW", label: "繁体中文 (zh-TW)" },
  { value: "en", label: "英语 (en)" },
  { value: "ja", label: "日语 (ja)" },
] as const;

export const FONT_FAMILY_PRESETS = [
  { value: "", label: "系统默认日文字体（推荐）" },
  { value: '"Yu Gothic UI"', label: "Yu Gothic UI（游ゴシック）" },
  { value: '"BIZ UDPGothic"', label: "BIZ UDPGothic（高可读无衬线）" },
  { value: '"Meiryo"', label: "Meiryo（メイリオ）" },
  { value: '"Noto Sans JP"', label: "Noto Sans JP" },
  { value: '"Hiragino Sans"', label: "Hiragino Sans（ヒラギノ角ゴ）" },
  { value: '"Microsoft YaHei UI"', label: "Microsoft YaHei UI（微软雅黑）" },
  { value: "__custom__", label: "自定义字体族…" },
] as const;

export const FALLBACK_LLM_PRESETS: readonly LlmPreset[] = [
  {
    id: "deepseek",
    name: "DeepSeek",
    description: "性价比高，日语口语与直播翻译表现优秀",
    base_url: "https://api.deepseek.com/v1",
    default_model: "deepseek-chat",
    requires_api_key: true,
    is_local: false,
    recommended_temperature: 0.2,
  },
  {
    id: "openai",
    name: "OpenAI",
    description: "低延迟 GPT-4o-mini / GPT-4.1-mini 云端接口",
    base_url: "https://api.openai.com/v1",
    default_model: "gpt-4o-mini",
    requires_api_key: true,
    is_local: false,
    recommended_temperature: 0.2,
  },
  {
    id: "ollama",
    name: "Ollama（本地）",
    description: "连接本机 Ollama OpenAI 兼容端点，无需 API Key",
    base_url: "http://127.0.0.1:11434/v1",
    default_model: "qwen2.5:7b",
    requires_api_key: false,
    is_local: true,
    recommended_temperature: 0.2,
  },
  {
    id: "lmstudio",
    name: "LM Studio（本地）",
    description: "连接本地 LM Studio 推理服务（默认端口 1234）",
    base_url: "http://127.0.0.1:1234/v1",
    default_model: "local-model",
    requires_api_key: false,
    is_local: true,
    recommended_temperature: 0.2,
  },
  {
    id: "sakurallm",
    name: "SakuraLLM（本地）",
    description: "面向日译中轻小说与二次元语境的专用本地模型",
    base_url: "http://127.0.0.1:8080/v1",
    default_model: "sakura-14b-qwen2.5-v1.0",
    requires_api_key: false,
    is_local: true,
    recommended_temperature: 0.1,
  },
];

export const FALLBACK_LOCAL_MODELS: readonly LocalModelInfo[] = [
  {
    id: "kotoba-whisper-v2-q5_0",
    name: "Kotoba-Whisper v2 (Q5_0)",
    file_name: "ggml-kotoba-whisper-v2.0-q5_0.bin",
    description: "日语直播、MC 与日常口语主推模型，兼顾速度与准确率",
    tier: "recommended",
    quantization: "Q5_0",
    expected_size_bytes: 538_000_000,
    downloaded: false,
    size_bytes: null,
    path: null,
    download_url: null,
    mirror_url: null,
    is_custom: false,
  },
  {
    id: "whisper-large-v3-turbo-q5_0",
    name: "Whisper Large v3 Turbo (Q5_0)",
    file_name: "ggml-large-v3-turbo-q5_0.bin",
    description: "多语种均衡高速模型，适合日语混杂英语或中英内容",
    tier: "balanced",
    quantization: "Q5_0",
    expected_size_bytes: 574_000_000,
    downloaded: false,
    size_bytes: null,
    path: null,
    download_url: null,
    mirror_url: null,
    is_custom: false,
  },
];

export interface PreviewSampleLine {
  id: string;
  text_ja: string;
  translation: string;
  tokens: SubtitleToken[];
}

export const PREVIEW_SAMPLE_LINES: readonly PreviewSampleLine[] = [
  {
    id: "preview-1",
    text_ja: "みなさんこんばんは！今日も配信に来てくれてありがとう！",
    translation: "大家晚上好！今天也谢谢大家来看直播！",
    tokens: [
      {
        surface: "みなさん",
        lemma: "みなさん",
        reading: "みなさん",
        pos: "名詞",
        ruby: [{ text: "みなさん", reading: null }],
        lookup_able: true,
      },
      {
        surface: "こんばんは",
        lemma: "こんばんは",
        reading: "こんばんは",
        pos: "感動詞",
        ruby: [{ text: "こんばんは", reading: null }],
        lookup_able: true,
      },
      {
        surface: "！",
        lemma: "！",
        reading: "",
        pos: "記号",
        ruby: [{ text: "！", reading: null }],
        lookup_able: false,
      },
      {
        surface: "今日",
        lemma: "今日",
        reading: "きょう",
        pos: "名詞",
        ruby: [{ text: "今日", reading: "きょう" }],
        lookup_able: true,
      },
      {
        surface: "も",
        lemma: "も",
        reading: "も",
        pos: "助詞",
        ruby: [{ text: "も", reading: null }],
        lookup_able: false,
      },
      {
        surface: "配信",
        lemma: "配信",
        reading: "はいしん",
        pos: "名詞",
        ruby: [{ text: "配信", reading: "はいしん" }],
        lookup_able: true,
      },
      {
        surface: "に",
        lemma: "に",
        reading: "に",
        pos: "助詞",
        ruby: [{ text: "に", reading: null }],
        lookup_able: false,
      },
      {
        surface: "来て",
        lemma: "来る",
        reading: "きて",
        pos: "動詞",
        ruby: [
          { text: "来", reading: "き" },
          { text: "て", reading: null },
        ],
        lookup_able: true,
      },
      {
        surface: "くれて",
        lemma: "くれる",
        reading: "くれて",
        pos: "動詞",
        ruby: [{ text: "くれて", reading: null }],
        lookup_able: true,
      },
      {
        surface: "ありがとう",
        lemma: "ありがとう",
        reading: "ありがとう",
        pos: "感動詞",
        ruby: [{ text: "ありがとう", reading: null }],
        lookup_able: true,
      },
      {
        surface: "！",
        lemma: "！",
        reading: "",
        pos: "記号",
        ruby: [{ text: "！", reading: null }],
        lookup_able: false,
      },
    ],
  },
  {
    id: "preview-2",
    text_ja: "次の新曲はステージの照明にも注目してほしいな。",
    translation: "下一首新歌希望大家也留意一下舞台灯光哦。",
    tokens: [
      {
        surface: "次",
        lemma: "次",
        reading: "つぎ",
        pos: "名詞",
        ruby: [{ text: "次", reading: "つぎ" }],
        lookup_able: true,
      },
      {
        surface: "の",
        lemma: "の",
        reading: "の",
        pos: "助詞",
        ruby: [{ text: "の", reading: null }],
        lookup_able: false,
      },
      {
        surface: "新曲",
        lemma: "新曲",
        reading: "しんきょく",
        pos: "名詞",
        ruby: [{ text: "新曲", reading: "しんきょく" }],
        lookup_able: true,
      },
      {
        surface: "は",
        lemma: "は",
        reading: "は",
        pos: "助詞",
        ruby: [{ text: "は", reading: null }],
        lookup_able: false,
      },
      {
        surface: "ステージ",
        lemma: "ステージ",
        reading: "ステージ",
        pos: "名詞",
        ruby: [{ text: "ステージ", reading: null }],
        lookup_able: true,
      },
      {
        surface: "の",
        lemma: "の",
        reading: "の",
        pos: "助詞",
        ruby: [{ text: "の", reading: null }],
        lookup_able: false,
      },
      {
        surface: "照明",
        lemma: "照明",
        reading: "しょうめい",
        pos: "名詞",
        ruby: [{ text: "照明", reading: "しょうめい" }],
        lookup_able: true,
      },
      {
        surface: "にも",
        lemma: "にも",
        reading: "にも",
        pos: "助詞",
        ruby: [{ text: "にも", reading: null }],
        lookup_able: false,
      },
      {
        surface: "注目",
        lemma: "注目",
        reading: "ちゅうもく",
        pos: "名詞",
        ruby: [{ text: "注目", reading: "ちゅうもく" }],
        lookup_able: true,
      },
      {
        surface: "して",
        lemma: "する",
        reading: "して",
        pos: "動詞",
        ruby: [{ text: "して", reading: null }],
        lookup_able: true,
      },
      {
        surface: "ほしいな",
        lemma: "ほしい",
        reading: "ほしいな",
        pos: "形容詞",
        ruby: [{ text: "ほしいな", reading: null }],
        lookup_able: true,
      },
      {
        surface: "。",
        lemma: "。",
        reading: "",
        pos: "記号",
        ruby: [{ text: "。", reading: null }],
        lookup_able: false,
      },
    ],
  },
  {
    id: "preview-3",
    text_ja: "アンコール本当に嬉しかった、また週末に会おうね！",
    translation: "安可真的超开心，周末再见面吧！",
    tokens: [
      {
        surface: "アンコール",
        lemma: "アンコール",
        reading: "アンコール",
        pos: "名詞",
        ruby: [{ text: "アンコール", reading: null }],
        lookup_able: true,
      },
      {
        surface: "本当",
        lemma: "本当",
        reading: "ほんとう",
        pos: "名詞",
        ruby: [{ text: "本当", reading: "ほんとう" }],
        lookup_able: true,
      },
      {
        surface: "に",
        lemma: "に",
        reading: "に",
        pos: "助詞",
        ruby: [{ text: "に", reading: null }],
        lookup_able: false,
      },
      {
        surface: "嬉しかった",
        lemma: "嬉しい",
        reading: "うれしかった",
        pos: "形容詞",
        ruby: [
          { text: "嬉", reading: "うれ" },
          { text: "しかった", reading: null },
        ],
        lookup_able: true,
      },
      {
        surface: "、",
        lemma: "、",
        reading: "",
        pos: "記号",
        ruby: [{ text: "、", reading: null }],
        lookup_able: false,
      },
      {
        surface: "また",
        lemma: "また",
        reading: "また",
        pos: "副詞",
        ruby: [{ text: "また", reading: null }],
        lookup_able: true,
      },
      {
        surface: "週末",
        lemma: "週末",
        reading: "しゅうまつ",
        pos: "名詞",
        ruby: [{ text: "週末", reading: "しゅうまつ" }],
        lookup_able: true,
      },
      {
        surface: "に",
        lemma: "に",
        reading: "に",
        pos: "助詞",
        ruby: [{ text: "に", reading: null }],
        lookup_able: false,
      },
      {
        surface: "会おう",
        lemma: "会う",
        reading: "あおう",
        pos: "動詞",
        ruby: [
          { text: "会", reading: "あ" },
          { text: "おう", reading: null },
        ],
        lookup_able: true,
      },
      {
        surface: "ね！",
        lemma: "ね",
        reading: "ね",
        pos: "助詞",
        ruby: [{ text: "ね！", reading: null }],
        lookup_able: false,
      },
    ],
  },
];

export function formatBytes(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB"];
  let value = bytes;
  let unitIdx = 0;
  while (value >= 1024 && unitIdx < units.length - 1) {
    value /= 1024;
    unitIdx += 1;
  }
  const digits = unitIdx >= 2 ? 1 : 0;
  return `${value.toFixed(digits)} ${units[unitIdx]}`;
}

export function formatMb(bytes: number): string {
  if (!Number.isFinite(bytes) || bytes <= 0) return "0.0 MB";
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}
