import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";

export type ThemeMode = "system" | "light" | "dark";
export type SubtitleDisplayMode =
  | "original_only"
  | "translated_only"
  | "bilingual";
export type AsrProviderKind = "local_whisper" | "deepgram" | "openai_compat";
export type LocalComputeBackend = "auto" | "cuda" | "vulkan" | "cpu";
export type ModelMirrorMode = "official" | "hf_mirror" | "custom";
export type ProxyMode = "system" | "none" | "custom";
export type GlossaryFormat = "json" | "csv";

export interface AppHealthInfo {
  version: string;
  app_data_dir: string;
  is_portable: boolean;
  os_name: string;
  os_version: string;
  os_build: number | null;
}

export interface AppearanceSettings {
  accent_preset: string;
  accent_custom_hex: string;
  reduced_motion: boolean;
  onboarding_completed: boolean;
}

export interface VadSettings {
  threshold: number;
  min_speech_ms: number;
  min_silence_ms: number;
  max_speech_ms: number;
}

export interface DeepgramAsrConfig {
  base_url: string;
  api_key: string;
  model: string;
  endpointing_ms: number;
  enable_keyterms: boolean;
}

export interface OpenAiAsrConfig {
  base_url: string;
  api_key: string;
  model: string;
  timeout_ms: number;
}

export type CloudAsrEndpoint = OpenAiAsrConfig;

export interface AsrSettings {
  provider: AsrProviderKind;
  local_backend: LocalComputeBackend;
  local_model: string;
  language: string;
  vad: VadSettings;
  deepgram: DeepgramAsrConfig;
  openai_compat: OpenAiAsrConfig;
}

export interface LlmProviderEndpoint {
  id: string;
  name: string;
  base_url: string;
  api_key: string;
  default_model: string;
}

export interface LlmProfileConfig {
  id: string;
  name: string;
  base_url: string;
  api_key: string;
  model: string;
  system_prompt: string;
  temperature: number;
  top_p: number | null;
  max_tokens: number | null;
  timeout_ms: number;
  context_window_sentences: number;
}

export interface TranslationSettings {
  enabled: boolean;
  target_language: string;
  realtime_model: LlmProfileConfig;
  explain_model: LlmProfileConfig;
  explain_follows_realtime: boolean;
  providers: LlmProviderEndpoint[];
}

export interface OverlaySettings {
  font_size: number;
  ruby_size: number;
  opacity: number;
  max_lines: number;
  show_furigana: boolean;
  display_mode: SubtitleDisplayMode;
  click_through_locked: boolean;
  font_family: string | null;
  original_color: string | null;
  translation_color: string | null;
  use_accent_highlight: boolean;
}

export interface ScenePreset {
  id: string;
  name: string;
  icon: string;
  is_builtin: boolean;
  preferred_audio_mode: string | null;
  glossary_profile_id: string | null;
  display_mode: SubtitleDisplayMode;
  show_furigana: boolean;
  translation_enabled: boolean;
  overlay_opacity: number;
  overlay_max_lines: number;
  overlay_font_size: number;
  lock_click_through_on_start: boolean;
  asr_provider_override: AsrProviderKind | null;
  source_language_override: string | null;
  target_language_override: string | null;
  translation_provider_override: string | null;
  translation_model_override: string | null;
  system_prompt_override: string | null;
}

export interface ShortcutSettings {
  toggle_overlay: string;
  toggle_click_through_lock: string;
  toggle_capture: string;
}

export interface StorageSettings {
  audio_cache_max_mb: number;
  retain_session_audio: boolean;
}

export interface AppConfig {
  config_revision?: number;
  theme: ThemeMode;
  appearance: AppearanceSettings;
  asr: AsrSettings;
  translation: TranslationSettings;
  overlay: OverlaySettings;
  shortcuts: ShortcutSettings;
  storage: StorageSettings;
  scene_presets: ScenePreset[];
  active_scene_preset_id: string;
  minimize_to_tray?: boolean;
  model_mirror?: ModelMirrorMode;
  custom_mirror_url?: string | null;
  proxy_mode?: ProxyMode;
  custom_proxy_url?: string | null;
  github?: GithubNetwork;
}

export interface GlossaryProfile {
  id: string;
  name: string;
  description: string;
  is_active: boolean;
  created_at: number;
  updated_at: number;
}

export interface GlossaryEntry {
  id: string;
  profile_id: string;
  term: string;
  reading: string | null;
  translation: string;
  category: string | null;
  note: string | null;
  enabled: boolean;
}

export interface CreateGlossaryProfileInput {
  name: string;
  description?: string;
}

export interface UpdateGlossaryProfileInput {
  id: string;
  name: string;
  description?: string;
}

export interface UpsertGlossaryEntryInput {
  id?: string | null;
  profile_id: string;
  term: string;
  reading?: string | null;
  translation: string;
  category?: string | null;
  note?: string | null;
  enabled?: boolean;
}

export interface GlossaryImportResult {
  profile: GlossaryProfile;
  imported_entries: number;
}

export type AudioSourceMode =
  | { mode: "system_device"; device_id?: string | null }
  | { mode: "process_loopback"; pid: number; window_hwnd?: number | null }
  | { mode: "microphone"; device_id?: string | null };

export interface AudioCaptureCapabilities {
  os_build: number;
  supports_process_loopback: boolean;
  fallback_notice: string | null;
}

export interface AudioOutputDevice {
  id: string;
  name: string;
  is_default: boolean;
}

export interface AudioInputDevice {
  id: string;
  name: string;
  is_default: boolean;
}

export interface AudioProcessSession {
  pid: number;
  window_hwnd?: number | null;
  process_name: string;
  display_name: string;
  is_active: boolean;
  has_audio_session?: boolean;
  icon_data_url?: string | null;
}

export interface AudioLevelEvent {
  rms: number;
  peak: number;
}

export interface AudioRuntimeStatus {
  running: boolean;
  active_mode: AudioSourceMode | null;
  degraded_from_process: boolean;
  target_label: string | null;
  rms_level: number;
}

export type AnchorPlacement = "bottom_inside" | "bottom_outside" | "top_inside";

export type AnchorRuntimeStatus =
  | "unbound"
  | "following"
  | "target_minimized"
  | "target_occluded"
  | "target_hidden"
  | "target_closed";

export interface OverlayAnchorCandidate {
  hwnd: number;
  pid: number;
  process_name: string;
  title: string;
  width: number;
  height: number;
  minimized: boolean;
  is_topmost: boolean;
  is_pip: boolean;
}

export interface OverlayAnchorRequest {
  hwnd: number;
  expected_pid?: number | null;
  placement?: AnchorPlacement | null;
  sync_width?: boolean;
  hide_when_occluded?: boolean;
}

export interface OverlayAnchorOptionsPatch {
  placement?: AnchorPlacement | null;
  sync_width?: boolean;
  hide_when_occluded?: boolean;
  reset_offset?: boolean;
}

export interface OverlayAnchorState {
  state_rev: number;
  generation: number;
  active: boolean;
  status: AnchorRuntimeStatus;
  hwnd: number | null;
  pid: number | null;
  process_name: string | null;
  title: string | null;
  is_pip: boolean;
  placement: AnchorPlacement;
  sync_width: boolean;
  hide_when_occluded: boolean;
  offset_x: number;
  offset_y: number;
  auto_hidden: boolean;
}

export type WindowPreviewStatus =
  | "ok"
  | "minimized"
  | "not_found"
  | "capture_failed"
  | "unsupported";

export interface WindowPreviewFrame {
  status: WindowPreviewStatus;
  width: number;
  height: number;
  title: string;
  rgba: Uint8ClampedArray | null;
}

const PREVIEW_TEXT_DECODER = new TextDecoder("utf-8");

function parseWindowPreviewPacket(buffer: ArrayBuffer): WindowPreviewFrame {
  const bytes = new Uint8Array(buffer);
  if (bytes.byteLength < 7) {
    return {
      status: "capture_failed",
      width: 0,
      height: 0,
      title: "",
      rgba: null,
    };
  }
  const view = new DataView(buffer);
  const statusCode = view.getUint8(0);
  const width = view.getUint16(1, true);
  const height = view.getUint16(3, true);
  const titleLen = view.getUint16(5, true);
  const titleEnd = Math.min(bytes.byteLength, 7 + titleLen);
  const title =
    titleLen > 0
      ? PREVIEW_TEXT_DECODER.decode(bytes.subarray(7, titleEnd))
      : "";
  const statusMap: Record<number, WindowPreviewStatus> = {
    0: "ok",
    1: "minimized",
    2: "not_found",
    3: "capture_failed",
    4: "unsupported",
  };
  const status = statusMap[statusCode] ?? "capture_failed";
  if (status !== "ok") {
    return { status, width, height, title, rgba: null };
  }
  const expectedRgbaLen = width * height * 4;
  if (
    7 + titleLen > bytes.byteLength ||
    width === 0 ||
    height === 0 ||
    expectedRgbaLen === 0 ||
    bytes.byteLength < titleEnd + expectedRgbaLen
  ) {
    return {
      status: "capture_failed",
      width: 0,
      height: 0,
      title,
      rgba: null,
    };
  }
  const rgba = new Uint8ClampedArray(buffer, titleEnd, expectedRgbaLen);
  return { status, width, height, title, rgba };
}

export interface RubySegment {
  text: string;
  reading: string | null;
}

export interface SubtitleToken {
  surface: string;
  lemma: string;
  reading: string;
  pos: string;
  ruby: RubySegment[];
  lookup_able: boolean;
}

export type UtteranceStage = "partial" | "final" | "translated";

export interface SubtitleEvent {
  utterance_id: string;
  session_id: string;
  stage: UtteranceStage;
  timestamp_ms: number;
  duration_ms: number;
  text_ja: string;
  tokens: SubtitleToken[];
  translation: string | null;
  translation_streaming: boolean;
  has_audio_clip: boolean;
  live_revision?: number;
  clear_epoch?: number;
  session_utterance_count?: number;
}

export interface TranslationDeltaEvent {
  utterance_id: string;
  delta: string;
  full_text: string;
  is_done: boolean;
  error: string | null;
  live_revision?: number;
  clear_epoch?: number;
}

export interface LiveSubtitleSnapshot {
  revision: number;
  clear_epoch: number;
  session_id: string | null;
  session_utterance_count: number;
  items: SubtitleEvent[];
}

export interface SubtitleClearEvent {
  live_revision: number;
  clear_epoch: number;
  session_id: string | null;
  session_utterance_count: number;
}

export type TranslationRole = "realtime" | "explain";

export interface LlmPreset {
  id: string;
  name: string;
  description: string;
  base_url: string;
  default_model: string;
  requires_api_key: boolean;
  is_local: boolean;
  recommended_temperature: number;
}

export interface DictionaryInfo {
  id: string;
  title: string;
  revision: string;
  source_type: "builtin" | "yomitan" | string;
  enabled: boolean;
  priority: number;
  entry_count: number;
}

export interface DictLookupEntry {
  dictionary_id: string;
  dictionary_title: string;
  expression: string;
  reading: string;
  tags: string[];
  glosses: string[];
}

export interface DictLookupResult {
  query_surface: string;
  query_lemma: string;
  entries: DictLookupEntry[];
}

export interface AiExplainRequest {
  request_id: string;
  surface: string;
  lemma: string;
  reading: string;
  sentence_ja: string;
  sentence_translation?: string | null;
}

export interface DictImportProgressEvent {
  filename: string;
  processed_entries: number;
  status: "starting" | "parsing" | "indexing" | "completed" | "failed" | string;
}

export interface AiExplainDeltaEvent {
  request_id: string;
  delta: string;
  full_text: string;
  is_done: boolean;
  error: string | null;
}

export interface SessionSummary {
  id: string;
  title: string;
  source_label: string;
  source_mode: string;
  asr_provider: string;
  glossary_profile_id: string | null;
  started_at: number;
  ended_at: number | null;
  utterance_count: number;
}

export interface UtteranceRecord {
  id: string;
  session_id: string;
  timestamp_ms: number;
  duration_ms: number;
  text_ja: string;
  tokens: SubtitleToken[];
  translation: string | null;
  audio_clip_path: string | null;
  audio_clip_bytes: number;
  has_audio_clip: boolean;
  created_at: number;
}

export interface UtteranceSearchHit {
  utterance: UtteranceRecord;
  session_title: string;
  session_started_at: number;
  matched_snippet: string;
}

export interface AudioClipData {
  clip_id: string;
  mime_type: string;
  wav_base64: string;
  sample_rate: number;
  duration_ms: number;
}

export interface AudioCacheStats {
  used_bytes: number;
  max_bytes: number;
  clip_count: number;
  retain_session_audio: boolean;
}

export type ExportFormat = "srt" | "markdown";

export interface ExportSessionResult {
  output_path: string;
  format: ExportFormat;
  utterance_count: number;
  bytes_written: number;
}

export type VocabState = "new" | "learning" | "review" | "relearning";
export type ReviewRating = "again" | "hard" | "good" | "easy";
export type DuplicateStrategy = "create_new" | "update_existing";

export interface VocabItem {
  id: string;
  lemma: string;
  surface: string;
  reading: string;
  pos: string;
  meaning_summary: string;
  ai_note: string | null;
  example_sentence_ja: string;
  example_translation: string | null;
  source_utterance_id: string | null;
  audio_path: string | null;
  has_audio_clip: boolean;
  tags: string[];
  anki_note_id: number | null;
  state: VocabState;
  due_at: number;
  stability: number;
  difficulty: number;
  reps: number;
  lapses: number;
  last_review_at: number | null;
  created_at: number;
  updated_at: number;
}

export interface CreateVocabInput {
  lemma: string;
  surface?: string;
  reading?: string;
  pos?: string;
  meaning_summary?: string;
  ai_note?: string | null;
  example_sentence_ja?: string;
  example_translation?: string | null;
  source_utterance_id?: string | null;
  audio_path?: string | null;
  tags?: string[];
  duplicate_strategy?: DuplicateStrategy;
}

export interface UpdateVocabInput {
  lemma?: string;
  surface?: string;
  reading?: string;
  pos?: string;
  meaning_summary?: string;
  ai_note?: string;
  example_sentence_ja?: string;
  example_translation?: string;
  tags?: string[];
}

export interface VocabListFilter {
  query?: string | null;
  tag?: string | null;
  state?: VocabState | null;
  due_only?: boolean;
  unsynced_anki_only?: boolean;
  limit?: number;
  offset?: number;
}

export interface ReviewRatingPreview {
  due_at: number;
  interval_ms: number;
  scheduled_days: number;
  label: string;
}

export interface ReviewIntervalPreviews {
  again: ReviewRatingPreview;
  hard: ReviewRatingPreview;
  good: ReviewRatingPreview;
  easy: ReviewRatingPreview;
}

export interface ReviewQueueItem {
  item: VocabItem;
  previews: ReviewIntervalPreviews;
}

export interface VocabStats {
  total: number;
  due_count: number;
  new_count: number;
  learning_count: number;
  review_count: number;
  mastered_count: number;
  reviewed_today: number;
}

export interface ReviewQueueResponse {
  items: ReviewQueueItem[];
  stats: VocabStats;
}

export interface AnkiConnectInfo {
  endpoint: string;
  version: number;
  decks: string[];
  models: string[];
}

export interface AnkiFieldMapping {
  word?: string | null;
  surface?: string | null;
  reading?: string | null;
  pos?: string | null;
  meaning?: string | null;
  ai_note?: string | null;
  example_sentence?: string | null;
  example_translation?: string | null;
  audio?: string | null;
}

export interface AnkiPushOptions {
  endpoint?: string;
  deck_name: string;
  model_name: string;
  field_mapping: AnkiFieldMapping;
  extra_tags?: string[];
  include_audio?: boolean;
  allow_duplicate?: boolean;
}

export interface AnkiPushItemResult {
  vocab_id: string;
  lemma: string;
  anki_note_id: number | null;
  skipped: boolean;
  uploaded_audio: string | null;
  error: string | null;
}

export interface AnkiPushResult {
  pushed_count: number;
  skipped_count: number;
  failed_count: number;
  results: AnkiPushItemResult[];
}

export interface ExportTsvResult {
  output_path: string;
  exported_count: number;
  bytes_written: number;
}

export interface LogicalRect {
  x: number;
  y: number;
  width: number;
  height: number;
}

export interface OverlayBounds {
  x: number;
  y: number;
  width: number;
  height: number;
  scale_factor: number;
}

export interface OverlayRuntimeState {
  visible: boolean;
  locked: boolean;
  hovered: boolean;
  bounds: OverlayBounds;
  anchor_active?: boolean;
  anchor_generation?: number;
}

export interface OverlayHoverEvent {
  hovered: boolean;
}

export interface OverlayLockEvent {
  locked: boolean;
}

export interface OverlaySettingsPatch {
  display_mode?: SubtitleDisplayMode;
  show_furigana?: boolean;
  click_through_locked?: boolean;
  opacity?: number;
  max_lines?: number;
  font_size?: number;
  ruby_size?: number;
  font_family?: string | null;
  original_color?: string | null;
  translation_color?: string | null;
  use_accent_highlight?: boolean;
}

export interface AppearanceSettingsPatch {
  accent_preset?: string;
  accent_custom_hex?: string;
  reduced_motion?: boolean;
  onboarding_completed?: boolean;
}

export interface AsrSettingsPatch {
  provider?: AsrProviderKind;
  local_model?: string;
  local_backend?: LocalComputeBackend;
  language?: string;
  deepgram?: DeepgramAsrConfig;
  openai_compat?: OpenAiAsrConfig;
  vad?: VadSettings;
}

export interface TranslationSettingsPatch {
  enabled?: boolean;
  target_language?: string;
  explain_follows_realtime?: boolean;
  realtime_model?: LlmProfileConfig;
  explain_model?: LlmProfileConfig;
}

export interface StorageSettingsPatch {
  audio_cache_max_mb?: number;
  retain_session_audio?: boolean;
}

export interface ConfigPatch {
  theme?: ThemeMode;
  appearance?: AppearanceSettingsPatch;
  asr?: AsrSettingsPatch;
  translation?: TranslationSettingsPatch;
  overlay?: OverlaySettingsPatch;
  storage?: StorageSettingsPatch;
  minimize_to_tray?: boolean;
  model_mirror?: ModelMirrorMode;
  custom_mirror_url?: string | null;
  proxy_mode?: ProxyMode;
  custom_proxy_url?: string | null;
  github?: GithubNetwork;
}

export interface ShortcutSyncFailure {
  action: string;
  shortcut: string;
  reason: string;
}

export interface ShortcutUpdateResult {
  config: AppConfig;
  failures: ShortcutSyncFailure[];
}

export type AsrStage = "partial" | "final";

export interface AsrOutputEvent {
  utterance_id: string;
  stage: AsrStage;
  text_ja: string;
  timestamp_ms: number;
  duration_ms: number;
  has_audio_clip: boolean;
}

export type AsrConnectionState =
  | "connecting"
  | "connected"
  | "reconnecting"
  | "error"
  | "stopped";

export interface AsrConnectionStatusEvent {
  provider: string;
  state: AsrConnectionState;
  message?: string;
}

export interface ConnectionTestResult {
  ok: boolean;
  provider: string;
  latency_ms: number;
  status_code?: number;
  message: string;
}

export interface ActiveBackendInfo {
  requested: string;
  active: string;
  device_name: string;
  fallback_reason: string | null;
}

export interface LocalModelInfo {
  id: string;
  name: string;
  file_name: string;
  description: string;
  tier: string;
  quantization: string;
  expected_size_bytes: number;
  downloaded: boolean;
  size_bytes: number | null;
  path: string | null;
  download_url: string | null;
  mirror_url: string | null;
  is_custom: boolean;
}

export type GithubNetwork = {
  mode: "direct" | "mirror" | "system" | "proxy";
  url?: string;
};

export interface SpeedTestResult {
  ok: boolean;
  /** 首字节响应延迟（毫秒） */
  latency_ms: number | null;
  /** 实测下载速率（字节/秒） */
  bytes_per_sec: number | null;
  /** 实际命中的节点或主机名（可选） */
  resolved_host?: string | null;
  /** 附加说明或失败原因 */
  message?: string | null;
}

export interface ModelSourceSpeedTestInput {
  mirror_mode: ModelMirrorMode;
  custom_mirror_url?: string | null;
  proxy_mode: ProxyMode;
  custom_proxy_url?: string | null;
}

export interface ComponentStatus {
  installed: boolean;
  supported: boolean;
  device: string | null;
  version: string;
  bytes: number;
}

export type MediaComponentAction =
  | "enable" | "disable" | "update" | "repair" | "remove" | "pause" | "resume";

export interface MediaComponentStatus {
  enabled: boolean;
  installed_version: string | null;
  has_files: boolean;
  version: string;
  bytes: number;
  downloaded: number;
  phase: "idle" | "checking" | "downloading" | "paused" | "installing" | "removing" | "failed";
  restart_required: boolean;
  message: string;
  error: string | null;
  retry: MediaComponentAction | null;
}

export type UpdateChannel = "stable" | "beta";

export type UpdatePhase =
  | "idle"
  | "checking"
  | "feed_unavailable"
  | "current"
  | "available"
  | "downloading"
  | "ready"
  | "deferred"
  | "restarting"
  | "applied"
  | "rolled_back"
  | "failed";

export type UpdateAssetKind = "app" | "resource" | "model" | "cuda";

export interface UpdateAsset {
  kind: UpdateAssetKind;
  name: string;
  version: string;
  asset: string;
  tag: string | null;
  sha256: string;
  size: number;
}

export interface UpdateSettings {
  channel: UpdateChannel;
  automatic: boolean;
  sequence: [number, number];
}

export interface UpdateStatus {
  phase: UpdatePhase;
  settings: UpdateSettings;
  portable: boolean;
  configured: boolean;
  current: string;
  target: string | null;
  notes: string;
  changes: UpdateAsset[];
  file: string;
  downloaded: number;
  total: number;
  fallback: boolean;
  message: string;
}

export type ModelDownloadStatus =
  | "starting"
  | "downloading"
  | "paused"
  | "verifying"
  | "completed"
  | "cancelled"
  | "failed";

export interface ModelDownloadProgressEvent {
  model_id: string;
  downloaded_bytes: number;
  total_bytes: number;
  status: ModelDownloadStatus;
  active_source?: ModelMirrorMode;
  error?: string;
}

export interface SerializedAppError {
  code: string;
  message: string;
  os_build?: number;
  fallback_notice?: string;
}

export function parseAppError(err: unknown): SerializedAppError {
  if (err && typeof err === "object" && "code" in err && "message" in err) {
    const obj = err as Record<string, unknown>;
    return {
      code: String(obj.code),
      message: String(obj.message),
      os_build: typeof obj.os_build === "number" ? obj.os_build : undefined,
      fallback_notice:
        typeof obj.fallback_notice === "string"
          ? obj.fallback_notice
          : undefined,
    };
  }
  return {
    code: "UNKNOWN_ERROR",
    message: typeof err === "string" ? err : String(err),
  };
}

// ---- Local Media Types (docs/LOCAL_MEDIA.md) ----

export interface MediaCapabilities {
  ffmpeg: boolean;
  ffprobe: boolean;
  libmpv: boolean;
  block_ms: number;
}

export interface MediaTrack {
  index: number;
  codec: string;
  language: string | null;
  title: string | null;
  channels: number;
  sample_rate: number;
}

export interface MediaInfo {
  id: string;
  path: string;
  duration_ms: number;
  format: string;
  video_codec: string | null;
  width: number;
  height: number;
  tracks: MediaTrack[];
}

export type MediaLayout = "embedded" | "detached";

export interface MediaViewport {
  x: number;
  y: number;
  width: number;
  height: number;
}

export type MediaSubtitleMode =
  | "off"
  | "original_only"
  | "translated_only"
  | "bilingual";

export interface MediaVideoStyle {
  font_family: string;
  font_size: number;
  translation_size: number;
  original_color: string;
  translation_color: string;
  outline_color: string;
  outline_width: number;
  bottom_margin: number;
  bold: boolean;
}

export interface MediaVideoSubtitles {
  mode: MediaSubtitleMode;
  style: MediaVideoStyle;
}

export interface MediaPosition {
  session_id: number;
  revision: number;
  position_ms: number;
}

export interface MediaPlayback extends MediaPosition {
  media_id: string;
  track: number;
  duration_ms: number;
  paused: boolean;
  speed: number;
  volume: number;
  ended: boolean;
  layout: MediaLayout;
  fullscreen: boolean;
  subtitle_job_id: string | null;
  subtitles: MediaVideoSubtitles;
}

export type MediaControlAction =
  | { type: "play" | "pause" | "close" | "status" }
  | { type: "seek" | "speed" | "volume" | "track"; value: number }
  | { type: "layout"; value: MediaLayout }
  | { type: "fullscreen"; value: boolean }
  | { type: "subtitle_job"; value: string }
  | {
      type: "subtitles";
      value: {
        mode?: MediaSubtitleMode;
        style?: Partial<MediaVideoStyle>;
      };
    };

export type MediaJobMode = "watch" | "full";
export type MediaJobAction = "pause" | "resume" | "cancel" | "watch" | "full";
export type MediaJobStatus =
  | "queued"
  | "running"
  | "waiting"
  | "blocked"
  | "paused"
  | "cancelled"
  | "completed"
  | "failed";

export interface MediaError {
  code: string;
  message: string;
}

export interface MediaSubtitleCounts {
  committed_count: number;
  preview_count: number;
  subtitle_revision: number;
}

export interface MediaJob extends MediaSubtitleCounts {
  id: string;
  media_id: string;
  track: number;
  translate: boolean;
  language: string;
  mode: MediaJobMode;
  status: MediaJobStatus;
  total: number;
  completed: number;
  current_block: number | null;
  error: MediaError | null;
}

export interface MediaCue {
  id: string;
  start_ms: number;
  end_ms: number;
  text: string;
  translation: string | null;
}

export interface MediaCueEvent extends MediaSubtitleCounts {
  job_id: string;
  block: number;
  cues: MediaCue[];
}

export interface MediaSubtitleSnapshot extends MediaSubtitleCounts {
  job_id: string;
  preview_block: number | null;
  preview: MediaCue[];
  committed: MediaCue[];
}

export interface MediaOpenArgs {
  mediaId: string;
  track: number;
  jobId?: string;
  layout?: MediaLayout;
  viewport?: MediaViewport | null;
}

export const ipc = {
  appPing: () => invoke<AppHealthInfo>("app_ping"),
  configGet: () => invoke<AppConfig>("config_get"),
  configUpdate: (config: AppConfig) =>
    invoke<AppConfig>("config_update", { config }),
  configPatch: (patch: ConfigPatch) =>
    invoke<AppConfig>("config_patch", { patch }),
  configSetTheme: (theme: ThemeMode) =>
    invoke<AppConfig>("config_set_theme", { theme }),
  translationUpsertProvider: (endpoint: LlmProviderEndpoint) =>
    invoke<AppConfig>("translation_upsert_provider", { endpoint }),
  translationDeleteProvider: (id: string) =>
    invoke<AppConfig>("translation_delete_provider", { id }),
  onboardingComplete: (
    scenePresetId: string | null,
    forceOriginalOnly: boolean,
  ) =>
    invoke<AppConfig>("onboarding_complete", {
      scenePresetId,
      forceOriginalOnly,
    }),
  shortcutsUpdate: (shortcuts: ShortcutSettings) =>
    invoke<ShortcutUpdateResult>("shortcuts_update", { shortcuts }),
  scenePresetUpsert: (preset: ScenePreset, activate: boolean) =>
    invoke<AppConfig>("scene_preset_upsert", { preset, activate }),
  scenePresetDelete: (id: string) =>
    invoke<AppConfig>("scene_preset_delete", { id }),
  onConfigUpdated: (handler: (config: AppConfig) => void): Promise<UnlistenFn> =>
    listen<AppConfig>("config:updated", (e) => handler(e.payload)),

  glossaryListProfiles: () =>
    invoke<GlossaryProfile[]>("glossary_list_profiles"),
  glossaryCreateProfile: (input: CreateGlossaryProfileInput) =>
    invoke<GlossaryProfile>("glossary_create_profile", { input }),
  glossaryUpdateProfile: (input: UpdateGlossaryProfileInput) =>
    invoke<GlossaryProfile>("glossary_update_profile", { input }),
  glossaryDeleteProfile: (id: string) =>
    invoke<void>("glossary_delete_profile", { id }),
  glossarySetActiveProfile: (profileId: string | null) =>
    invoke<void>("glossary_set_active_profile", { profileId }),

  glossaryListEntries: (profileId: string) =>
    invoke<GlossaryEntry[]>("glossary_list_entries", { profileId }),
  glossaryUpsertEntry: (input: UpsertGlossaryEntryInput) =>
    invoke<GlossaryEntry>("glossary_upsert_entry", { input }),
  glossaryDeleteEntry: (id: string) =>
    invoke<void>("glossary_delete_entry", { id }),

  glossaryExport: (profileId: string, format: GlossaryFormat) =>
    invoke<string>("glossary_export", { profileId, format }),
  glossaryImport: (
    payload: string,
    format: GlossaryFormat,
    profileId?: string | null,
  ) =>
    invoke<GlossaryImportResult>("glossary_import", {
      payload,
      format,
      profileId: profileId ?? null,
    }),

  overlayPatchSettings: (patch: OverlaySettingsPatch) =>
    invoke<AppConfig>("overlay_patch_settings", { patch }),
  overlayToggleVisibility: (visible: boolean) =>
    invoke<boolean>("overlay_toggle_visibility", { visible }),
  overlaySetInteractiveRects: (rects: LogicalRect[]) =>
    invoke<void>("overlay_set_interactive_rects", { rects }),
  overlaySetLocked: (locked: boolean) =>
    invoke<boolean>("overlay_set_locked", { locked }),
  overlayGetState: () => invoke<OverlayRuntimeState>("overlay_get_state"),
  overlaySaveBounds: (
    bounds: OverlayBounds,
    manualWidthResize = false,
    expectedAnchorGen?: number | null,
  ) =>
    invoke<OverlayBounds>("overlay_save_bounds", {
      bounds,
      manualWidthResize,
      expectedAnchorGen: expectedAnchorGen ?? null,
    }),
  overlaySetGeometry: (
    x: number,
    y: number,
    width: number,
    height: number,
    expectedAnchorGen?: number | null,
    manualWidthResize = false,
  ) =>
    invoke<OverlayBounds>("overlay_set_geometry", {
      x,
      y,
      width,
      height,
      manualWidthResize,
      expectedAnchorGen: expectedAnchorGen ?? null,
    }),
  overlaySetLookupExpanded: (
    expanded: boolean,
    restoreHeight?: number | null,
    expectedAnchorGen?: number | null,
  ) =>
    invoke<OverlayBounds>("overlay_set_lookup_expanded", {
      expanded,
      restoreHeight: restoreHeight ?? null,
      expectedAnchorGen: expectedAnchorGen ?? null,
    }),
  overlayListAnchorWindows: () =>
    invoke<OverlayAnchorCandidate[]>("overlay_list_anchor_windows"),
  overlayGetAnchorState: () =>
    invoke<OverlayAnchorState>("overlay_get_anchor_state"),
  overlaySetAnchor: (request: OverlayAnchorRequest | null) =>
    invoke<OverlayAnchorState>("overlay_set_anchor", { request }),
  overlayUpdateAnchorOptions: (patch: OverlayAnchorOptionsPatch) =>
    invoke<OverlayAnchorState>("overlay_update_anchor_options", { patch }),
  onOverlayAnchorState: (
    handler: (state: OverlayAnchorState) => void,
  ): Promise<UnlistenFn> =>
    listen<OverlayAnchorState>("overlay:anchor-state", (e) => handler(e.payload)),
  onOverlayVisibility: (
    handler: (visible: boolean) => void,
  ): Promise<UnlistenFn> =>
    listen<boolean>("overlay:visibility", (e) => handler(e.payload)),
  onOverlayHoverState: (
    handler: (event: OverlayHoverEvent) => void,
  ): Promise<UnlistenFn> =>
    listen<OverlayHoverEvent>("overlay:hover-state", (e) => handler(e.payload)),
  onOverlayLockState: (
    handler: (event: OverlayLockEvent) => void,
  ): Promise<UnlistenFn> =>
    listen<OverlayLockEvent>("overlay:lock-state", (e) => handler(e.payload)),
  onOverlayShortcutError: (
    handler: (failures: ShortcutSyncFailure[]) => void,
  ): Promise<UnlistenFn> =>
    listen<ShortcutSyncFailure[]>("overlay:shortcut-error", (e) =>
      handler(e.payload),
    ),
  onSubtitleUpdate: (
    handler: (event: SubtitleEvent) => void,
  ): Promise<UnlistenFn> =>
    listen<SubtitleEvent>("subtitle:update", (e) => handler(e.payload)),
  onSubtitleTranslation: (
    handler: (event: TranslationDeltaEvent | SubtitleEvent) => void,
  ): Promise<UnlistenFn> =>
    listen<TranslationDeltaEvent | SubtitleEvent>("subtitle:translation", (e) =>
      handler(e.payload),
    ),
  onSubtitleCleared: (
    handler: (event: SubtitleClearEvent) => void,
  ): Promise<UnlistenFn> =>
    listen<SubtitleClearEvent>("subtitle:cleared", (e) => handler(e.payload)),
  subtitleGetLiveSnapshot: () =>
    invoke<LiveSubtitleSnapshot>("subtitle_get_live_snapshot"),
  subtitleClearLive: () => invoke<SubtitleClearEvent>("subtitle_clear_live"),
  subtitleSetTranslationMode: (displayMode: SubtitleDisplayMode) =>
    invoke<AppConfig>("subtitle_set_translation_mode", { displayMode }),
  mainOpenSettingsSection: (section: string) =>
    invoke<void>("main_open_settings_section", { section }),
  onMainOpenSettingsSection: (
    handler: (section: string) => void,
  ): Promise<UnlistenFn> =>
    listen<string>("main:open-settings-section", (e) => handler(e.payload)),
  onShortcutToggleCapture: (handler: () => void): Promise<UnlistenFn> =>
    listen<void>("shortcut:toggle-capture", () => handler()),

  audioGetCapabilities: () =>
    invoke<AudioCaptureCapabilities>("audio_get_capabilities"),
  audioListDevices: () => invoke<AudioOutputDevice[]>("audio_list_devices"),
  audioListInputDevices: () =>
    invoke<AudioInputDevice[]>("audio_list_input_devices"),
  audioListProcesses: () =>
    invoke<AudioProcessSession[]>("audio_list_processes"),
  audioStartCapture: (
    source: AudioSourceMode,
    degradedFromProcess = false,
  ) =>
    invoke<AudioRuntimeStatus>("audio_start_capture", {
      source,
      degradedFromProcess,
    }),
  audioStopCapture: () => invoke<AudioRuntimeStatus>("audio_stop_capture"),
  audioGetStatus: () => invoke<AudioRuntimeStatus>("audio_get_status"),
  previewCaptureWindow: async (
    pid: number,
    maxWidth = 480,
    windowHwnd?: number | null,
  ): Promise<WindowPreviewFrame> => {
    const raw = await invoke<ArrayBuffer>("preview_capture_window", {
      pid,
      windowHwnd: windowHwnd ?? null,
      maxWidth,
    });
    return parseWindowPreviewPacket(raw);
  },
  onAudioLevel: (handler: (event: AudioLevelEvent) => void): Promise<UnlistenFn> =>
    listen<AudioLevelEvent>("audio:level", (e) => handler(e.payload)),
  onAudioStatus: (
    handler: (status: AudioRuntimeStatus) => void,
  ): Promise<UnlistenFn> =>
    listen<AudioRuntimeStatus>("audio:status", (e) => handler(e.payload)),

  asrListLocalModels: () => invoke<LocalModelInfo[]>("asr_list_local_models"),
  asrDownloadModel: (modelId: string) =>
    invoke<LocalModelInfo>("asr_download_model", { modelId }),
  asrCancelDownload: (modelId: string, keepPartial = false) =>
    invoke<boolean>("asr_cancel_download", { modelId, keepPartial }),
  asrDeleteModel: (modelId: string) =>
    invoke<void>("asr_delete_model", { modelId }),
  asrImportLocalModel: (path: string, name: string) =>
    invoke<LocalModelInfo>("asr_import_local_model", { path, name }),
  componentStatus: () => invoke<ComponentStatus>("component_status"),
  githubTest: (network: GithubNetwork) => invoke<void>("github_test", { network }),
  /** 预留给后端实现：测试 GitHub / CUDA / 软件更新下载源的延迟与下载速度 */
  githubSpeedTest: (network: GithubNetwork) =>
    invoke<SpeedTestResult>("github_speed_test", { network }),
  /** 预留给后端实现：测试 Whisper 模型下载源（官方 / HF-Mirror / 自定义 + 代理）的延迟与下载速度 */
  modelSourceSpeedTest: (input: ModelSourceSpeedTestInput) =>
    invoke<SpeedTestResult>("asr_model_source_speed_test", { input }),
  exportLogs: () => invoke<boolean>("export_logs"),
  openIssue: () => invoke<void>("open_issue"),
  onCudaStage: (handler: (stage: string) => void) =>
    listen<string>("cuda:stage", (e) => handler(e.payload)),
  componentAction: (action: string, path?: string) =>
    invoke<string>("component_action", { action, path }),
  onGithubProgress: (handler: (event: ModelDownloadProgressEvent) => void) =>
    listen<ModelDownloadProgressEvent>("github:progress", (e) => handler(e.payload)),

  updateStatus: () => invoke<UpdateStatus>("update_status"),
  updateConfigure: (channel: UpdateChannel, automatic: boolean) =>
    invoke<void>("update_configure", { channel, automatic }),
  updateCheck: () => invoke<void>("update_check"),
  updateDownload: (options?: {
    components?: string[];
    allowDowngrade?: boolean;
  }) =>
    invoke<void>("update_download", {
      ...(options?.components !== undefined
        ? { components: options.components }
        : {}),
      ...(options?.allowDowngrade !== undefined
        ? { allowDowngrade: options.allowDowngrade }
        : {}),
    }),
  updateDefer: () => invoke<void>("update_defer"),
  updateRestart: () => invoke<void>("update_restart"),
  updateDiscard: () => invoke<void>("update_discard"),
  onUpdateState: (
    handler: (status: UpdateStatus) => void,
  ): Promise<UnlistenFn> =>
    listen<UpdateStatus>("update:state", (e) => handler(e.payload)),
  asrGetBackendInfo: () => invoke<ActiveBackendInfo>("asr_get_backend_info"),
  asrSelectBackend: (preference: LocalComputeBackend) =>
    invoke<ActiveBackendInfo>("asr_select_backend", { preference }),
  asrStartLocal: (modelId?: string | null) =>
    invoke<ActiveBackendInfo>("asr_start_local", { modelId: modelId ?? null }),
  asrStopLocal: () => invoke<void>("asr_stop_local"),
  asrStart: (
    provider?: AsrProviderKind | "openai_compatible" | null,
    modelId?: string | null,
  ) =>
    invoke<AsrProviderKind>("asr_start", {
      provider: provider ?? null,
      modelId: modelId ?? null,
    }),
  asrStop: () => invoke<void>("asr_stop"),
  asrSwitchProvider: (provider: AsrProviderKind | "openai_compatible") =>
    invoke<AsrProviderKind>("asr_switch_provider", { provider }),
  asrTestCloudConnection: (provider: "deepgram" | "openai_compatible" | "openai_compat") =>
    invoke<ConnectionTestResult>("asr_test_cloud_connection", { provider }),
  onAsrModelDownloadProgress: (
    handler: (event: ModelDownloadProgressEvent) => void,
  ): Promise<UnlistenFn> =>
    listen<ModelDownloadProgressEvent>("asr:model-download-progress", (e) =>
      handler(e.payload),
    ),
  onAsrBackendStatus: (
    handler: (info: ActiveBackendInfo) => void,
  ): Promise<UnlistenFn> =>
    listen<ActiveBackendInfo>("asr:backend-status", (e) => handler(e.payload)),
  onAsrConnectionStatus: (
    handler: (status: AsrConnectionStatusEvent) => void,
  ): Promise<UnlistenFn> =>
    listen<AsrConnectionStatusEvent>("asr:connection-status", (e) =>
      handler(e.payload),
    ),
  onAsrOutput: (
    handler: (output: AsrOutputEvent) => void,
  ): Promise<UnlistenFn> =>
    listen<AsrOutputEvent>("asr:output", (e) => handler(e.payload)),

  nlpAnalyzeJapanese: (text: string) =>
    invoke<SubtitleToken[]>("nlp_analyze_japanese", { text }),

  translateTestProfile: (role: TranslationRole) =>
    invoke<ConnectionTestResult>("translate_test_profile", { role }),
  translateTestEndpoint: (endpoint: LlmProviderEndpoint) =>
    invoke<ConnectionTestResult>("translate_test_endpoint", { endpoint }),
  translateListPresets: () => invoke<LlmPreset[]>("translate_list_presets"),
  translateSentenceManual: (utteranceId: string, textJa: string) =>
    invoke<string>("translate_sentence_manual", { utteranceId, textJa }),

  dictLookup: (surface: string, lemma: string, reading?: string | null) =>
    invoke<DictLookupResult>("dict_lookup", {
      surface,
      lemma,
      reading: reading ?? null,
    }),
  dictList: () => invoke<DictionaryInfo[]>("dict_list"),
  dictImportYomitan: (zipPath: string) =>
    invoke<DictionaryInfo>("dict_import_yomitan", { zipPath }),
  dictSetEnabled: (dictId: string, enabled: boolean) =>
    invoke<void>("dict_set_enabled", { dictId, enabled }),
  dictReorder: (orderedIds: string[]) =>
    invoke<void>("dict_reorder", { orderedIds }),
  dictDelete: (dictId: string) => invoke<void>("dict_delete", { dictId }),
  dictAiExplainStream: (req: AiExplainRequest) =>
    invoke<void>("dict_ai_explain_stream", { req }),
  dictAiExplainCancel: (requestId: string) =>
    invoke<void>("dict_ai_explain_cancel", { requestId }),
  onDictImportProgress: (
    handler: (event: DictImportProgressEvent) => void,
  ): Promise<UnlistenFn> =>
    listen<DictImportProgressEvent>("dict:import-progress", (e) =>
      handler(e.payload),
    ),
  onDictAiExplainDelta: (
    handler: (event: AiExplainDeltaEvent) => void,
  ): Promise<UnlistenFn> =>
    listen<AiExplainDeltaEvent>("dict:ai-explain-delta", (e) =>
      handler(e.payload),
    ),

  historyListSessions: (limit = 50, offset = 0) =>
    invoke<SessionSummary[]>("history_list_sessions", { limit, offset }),
  historyGetSession: (sessionId: string) =>
    invoke<SessionSummary | null>("history_get_session", { sessionId }),
  historyGetSessionUtterances: (sessionId: string, limit = 200, offset = 0) =>
    invoke<UtteranceRecord[]>("history_get_session_utterances", {
      sessionId,
      limit,
      offset,
    }),
  historySearch: (query: string, sessionId?: string | null, limit = 50) =>
    invoke<UtteranceSearchHit[]>("history_search", {
      query,
      sessionId: sessionId ?? null,
      limit,
    }),
  historyRenameSession: (sessionId: string, title: string) =>
    invoke<SessionSummary>("history_rename_session", { sessionId, title }),
  historyDeleteSession: (sessionId: string) =>
    invoke<void>("history_delete_session", { sessionId }),
  historyPlayAudioClip: (utteranceId: string) =>
    invoke<void>("history_play_audio_clip", { utteranceId }),
  historyStopAudioClip: () => invoke<void>("history_stop_audio_clip"),
  historyReadAudioClip: (utteranceId: string) =>
    invoke<AudioClipData>("history_read_audio_clip", { utteranceId }),
  historyExportSession: (
    sessionId: string,
    format: ExportFormat,
    includeTranslation: boolean,
    outputPath: string,
    contentMode?: SubtitleDisplayMode | null,
  ) =>
    invoke<ExportSessionResult>("history_export_session", {
      sessionId,
      format,
      includeTranslation,
      outputPath,
      contentMode: contentMode ?? null,
    }),
  audioCacheGetStats: () =>
    invoke<AudioCacheStats>("audio_cache_get_stats"),
  audioCacheClearAll: () => invoke<number>("audio_cache_clear_all"),

  vocabAdd: (input: CreateVocabInput) =>
    invoke<VocabItem>("vocab_add", { input }),
  vocabList: (filter?: VocabListFilter | null) =>
    invoke<VocabItem[]>("vocab_list", { filter: filter ?? null }),
  vocabListIds: (filter?: VocabListFilter | null) =>
    invoke<string[]>("vocab_list_ids", { filter: filter ?? null }),
  vocabListTags: () => invoke<string[]>("vocab_list_tags"),
  vocabUpdate: (id: string, patch: UpdateVocabInput) =>
    invoke<VocabItem>("vocab_update", { id, patch }),
  vocabDelete: (id: string) => invoke<void>("vocab_delete", { id }),
  vocabExists: (lemma: string) =>
    invoke<VocabItem | null>("vocab_exists", { lemma }),
  vocabGetReviewQueue: (limit = 50) =>
    invoke<ReviewQueueResponse>("vocab_get_review_queue", { limit }),
  vocabSubmitReview: (vocabId: string, rating: ReviewRating) =>
    invoke<VocabItem>("vocab_submit_review", { vocabId, rating }),
  vocabGetStats: () => invoke<VocabStats>("vocab_get_stats"),
  vocabPlayAudio: (vocabId: string) =>
    invoke<void>("vocab_play_audio", { vocabId }),
  vocabStopAudio: () => invoke<void>("vocab_stop_audio"),
  vocabReadAudio: (vocabId: string) =>
    invoke<AudioClipData>("vocab_read_audio", { vocabId }),
  ankiTestConnection: (endpoint?: string | null) =>
    invoke<AnkiConnectInfo>("anki_test_connection", {
      endpoint: endpoint ?? null,
    }),
  ankiGetModelFields: (modelName: string, endpoint?: string | null) =>
    invoke<string[]>("anki_get_model_fields", {
      endpoint: endpoint ?? null,
      modelName,
    }),
  ankiPushVocab: (vocabIds: string[], mapping: AnkiPushOptions) =>
    invoke<AnkiPushResult>("anki_push_vocab", { vocabIds, mapping }),
  vocabExportTsv: (outputPath: string, filter?: VocabListFilter | null) =>
    invoke<ExportTsvResult>("vocab_export_tsv", {
      outputPath,
      filter: filter ?? null,
    }),

  systemOpenDataDir: () => invoke<void>("system_open_data_dir"),
  onTrayStartCapture: (handler: () => void): Promise<UnlistenFn> =>
    listen<void>("tray:start-capture", () => handler()),
  onTrayScenePresetApplied: (
    handler: (presetId: string) => void,
  ): Promise<UnlistenFn> =>
    listen<string>("tray:scene-preset-applied", (e) => handler(e.payload)),
  dialogPickOpenFile: (title?: string | null, extensions?: string[]) =>
    invoke<string | null>("dialog_pick_open_file", {
      title: title ?? null,
      extensions: extensions ?? null,
    }),
  dialogPickSaveFile: (defaultName?: string | null, extension?: string | null) =>
    invoke<string | null>("dialog_pick_save_file", {
      defaultName: defaultName ?? null,
      extension: extension ?? null,
    }),

  // ---- Local Media (docs/LOCAL_MEDIA.md) ----
  mediaComponentStatus: () => invoke<MediaComponentStatus>("media_component_status"),
  mediaComponentAction: (action: MediaComponentAction) =>
    invoke<void>("media_component_action", { action }),
  onMediaComponent: (handler: (status: MediaComponentStatus) => void) =>
    listen<MediaComponentStatus>("media:component", (event) => handler(event.payload)),

  mediaCapabilities: () => invoke<MediaCapabilities>("media_capabilities"),
  mediaImport: (path: string) => invoke<MediaInfo>("media_import", { path }),
  mediaInfo: (mediaId: string) => invoke<MediaInfo>("media_info", { mediaId }),
  mediaOpen: (args: MediaOpenArgs) =>
    invoke<MediaPlayback>("media_open", {
      mediaId: args.mediaId,
      track: args.track,
      ...(args.jobId !== undefined ? { jobId: args.jobId } : {}),
      ...(args.layout !== undefined ? { layout: args.layout } : {}),
      ...(args.viewport !== undefined && args.viewport !== null
        ? { viewport: args.viewport }
        : {}),
    }),
  mediaControl: (action: MediaControlAction, sessionId?: number) =>
    invoke<MediaPlayback | null>("media_control", {
      action,
      ...(sessionId !== undefined ? { sessionId } : {}),
    }),
  mediaViewport: (sessionId: number, rect: MediaViewport | null) =>
    invoke<void>("media_viewport", { sessionId, rect }),
  mediaAudioClip: (
    mediaId: string,
    track: number,
    startMs: number,
    endMs: number,
  ) =>
    invoke<ArrayBuffer>("media_audio_clip", {
      mediaId,
      track,
      startMs,
      endMs,
    }),
  mediaStart: (args: {
    mediaId: string;
    track: number;
    translate: boolean;
    mode: MediaJobMode;
  }) => invoke<MediaJob>("media_start", args),
  mediaJobs: () => invoke<MediaJob[]>("media_jobs"),
  mediaJobControl: (jobId: string, action: MediaJobAction) =>
    invoke<MediaJob>("media_job_control", { jobId, action }),
  mediaSubtitles: (jobId: string, startMs?: number, endMs?: number) =>
    invoke<MediaCue[]>("media_subtitles", {
      jobId,
      ...(startMs !== undefined ? { startMs } : {}),
      ...(endMs !== undefined ? { endMs } : {}),
    }),
  mediaSubtitleSnapshot: (jobId: string) =>
    invoke<MediaSubtitleSnapshot>("media_subtitle_snapshot", { jobId }),
  mediaExport: (jobId: string, path: string) =>
    invoke<number>("media_export", { jobId, path }),
  onMediaPlayback: (
    handler: (playback: MediaPlayback | null) => void,
  ): Promise<UnlistenFn> =>
    listen<MediaPlayback | null>("media:playback", (e) => handler(e.payload)),
  onMediaPosition: (
    handler: (position: MediaPosition) => void,
  ): Promise<UnlistenFn> =>
    listen<MediaPosition>("media:position", (e) => handler(e.payload)),
  onMediaJob: (handler: (job: MediaJob) => void): Promise<UnlistenFn> =>
    listen<MediaJob>("media:job", (e) => handler(e.payload)),
  onMediaPreview: (
    handler: (event: MediaCueEvent) => void,
  ): Promise<UnlistenFn> =>
    listen<MediaCueEvent>("media:preview", (e) => handler(e.payload)),
  onMediaSubtitles: (
    handler: (event: MediaCueEvent) => void,
  ): Promise<UnlistenFn> =>
    listen<MediaCueEvent>("media:subtitles", (e) => handler(e.payload)),
  onMediaCompleted: (handler: (job: MediaJob) => void): Promise<UnlistenFn> =>
    listen<MediaJob>("media:completed", (e) => handler(e.payload)),
};
