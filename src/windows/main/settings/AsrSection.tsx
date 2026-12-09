import { useEffect, useMemo, useRef, useState } from "react";
import {
  CheckCircle2,
  Cloud,
  Cpu,
  Eye,
  EyeOff,
  PlugZap,
  RotateCcw,
  Save,
  XCircle,
} from "lucide-react";
import {
  Badge,
  Button,
  Collapsible,
  Input,
  SegmentedTabs,
  Select,
  Switch,
} from "@/design-system";
import {
  type AppConfig,
  type AsrProviderKind,
  type ConfigPatch,
  type ConnectionTestResult,
  type DeepgramAsrConfig,
  type OpenAiAsrConfig,
  type VadSettings,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { isTauriRuntime } from "../layout";
import { LocalWhisperModelManager } from "./shared";
import { DEFAULT_VAD_SETTINGS, SOURCE_LANGUAGE_OPTIONS } from "./types";

export interface AsrSectionProps {
  config: AppConfig;
  onPatchConfig: (patch: ConfigPatch) => Promise<AppConfig>;
  onNotice: (status: string | null, error?: string | null) => void;
  onPickOpenFile?: (opts: {
    title: string;
    extensions: string[];
  }) => Promise<string | null>;
}

export function AsrSection({
  config,
  onPatchConfig,
  onNotice,
  onPickOpenFile,
}: AsrSectionProps) {
  const [deepgramDraft, setDeepgramDraft] = useState<DeepgramAsrConfig>(
    config.asr.deepgram,
  );
  const [openaiDraft, setOpenaiDraft] = useState<OpenAiAsrConfig>(
    config.asr.openai_compat,
  );
  const [vadDraft, setVadDraft] = useState<VadSettings>(config.asr.vad);
  const [showDgKey, setShowDgKey] = useState(false);
  const [showOpenaiKey, setShowOpenaiKey] = useState(false);
  const [saving, setSaving] = useState(false);
  const [switchingProvider, setSwitchingProvider] = useState(false);
  const [testingProvider, setTestingProvider] = useState<
    "deepgram" | "openai_compat" | null
  >(null);
  const [testResults, setTestResults] = useState<
    Partial<Record<"deepgram" | "openai_compat", ConnectionTestResult>>
  >({});

  const deepgramDraftRef = useRef(deepgramDraft);
  deepgramDraftRef.current = deepgramDraft;
  const openaiDraftRef = useRef(openaiDraft);
  openaiDraftRef.current = openaiDraft;
  const vadDraftRef = useRef(vadDraft);
  vadDraftRef.current = vadDraft;

  const syncedDgKeyRef = useRef<string>(JSON.stringify(config.asr.deepgram));
  const syncedOaKeyRef = useRef<string>(
    JSON.stringify(config.asr.openai_compat),
  );
  const syncedVadKeyRef = useRef<string>(JSON.stringify(config.asr.vad));
  const testSeqRef = useRef<Record<"deepgram" | "openai_compat", number>>({
    deepgram: 0,
    openai_compat: 0,
  });

  // Sync each sub-form from external `config:updated` ONLY when its persisted slice changed
  // AND the local draft is currently clean (prevents unrelated config updates from wiping edits).
  const dgKey = JSON.stringify(config.asr.deepgram);
  useEffect(() => {
    if (dgKey === syncedDgKeyRef.current) return;
    const wasClean =
      JSON.stringify(deepgramDraftRef.current) === syncedDgKeyRef.current;
    syncedDgKeyRef.current = dgKey;
    if (wasClean) {
      setDeepgramDraft(config.asr.deepgram);
    }
  }, [config.asr.deepgram, dgKey]);

  const oaKey = JSON.stringify(config.asr.openai_compat);
  useEffect(() => {
    if (oaKey === syncedOaKeyRef.current) return;
    const wasClean =
      JSON.stringify(openaiDraftRef.current) === syncedOaKeyRef.current;
    syncedOaKeyRef.current = oaKey;
    if (wasClean) {
      setOpenaiDraft(config.asr.openai_compat);
    }
  }, [config.asr.openai_compat, oaKey]);

  const vadKey = JSON.stringify(config.asr.vad);
  useEffect(() => {
    if (vadKey === syncedVadKeyRef.current) return;
    const wasClean =
      JSON.stringify(vadDraftRef.current) === syncedVadKeyRef.current;
    syncedVadKeyRef.current = vadKey;
    if (wasClean) {
      setVadDraft(config.asr.vad);
    }
  }, [config.asr.vad, vadKey]);

  const isDgDirty = useMemo(
    () => JSON.stringify(deepgramDraft) !== dgKey,
    [deepgramDraft, dgKey],
  );
  const isOaDirty = useMemo(
    () => JSON.stringify(openaiDraft) !== oaKey,
    [oaKey, openaiDraft],
  );
  const isVadDirty = useMemo(
    () => JSON.stringify(vadDraft) !== vadKey,
    [vadDraft, vadKey],
  );

  const handleProviderChange = async (provider: AsrProviderKind) => {
    if (provider === config.asr.provider || switchingProvider) return;
    setSwitchingProvider(true);
    try {
      if (isTauriRuntime()) {
        // Sole submit entry: `asr_switch_provider` handles live hot-switch rollback and atomic config commit.
        await ipc.asrSwitchProvider(provider);
      } else {
        await onPatchConfig({ asr: { provider } });
      }
    } catch (err) {
      onNotice(null, `切换语音识别引擎失败：${parseAppError(err).message}`);
    } finally {
      setSwitchingProvider(false);
    }
  };

  const handleLanguageChange = (language: string) => {
    void onPatchConfig({ asr: { language } }).catch((err) => {
      onNotice(null, `保存源语言失败：${parseAppError(err).message}`);
    });
  };

  const saveCloudProviderDraft = async (
    provider: "deepgram" | "openai_compat",
  ): Promise<void> => {
    setSaving(true);
    try {
      if (provider === "deepgram") {
        const sanitized: DeepgramAsrConfig = {
          ...deepgramDraft,
          base_url: deepgramDraft.base_url.trim(),
          api_key: deepgramDraft.api_key.trim(),
          model: deepgramDraft.model.trim() || "nova-3",
        };
        const saved = await onPatchConfig({ asr: { deepgram: sanitized } });
        syncedDgKeyRef.current = JSON.stringify(saved.asr.deepgram);
        setDeepgramDraft(saved.asr.deepgram);
      } else {
        const sanitized: OpenAiAsrConfig = {
          ...openaiDraft,
          base_url: openaiDraft.base_url.trim(),
          api_key: openaiDraft.api_key.trim(),
          model: openaiDraft.model.trim() || "whisper-1",
        };
        const saved = await onPatchConfig({
          asr: { openai_compat: sanitized },
        });
        syncedOaKeyRef.current = JSON.stringify(saved.asr.openai_compat);
        setOpenaiDraft(saved.asr.openai_compat);
      }
    } finally {
      setSaving(false);
    }
  };

  const handleSaveCloud = async (provider: "deepgram" | "openai_compat") => {
    try {
      await saveCloudProviderDraft(provider);
      onNotice(
        provider === "deepgram"
          ? "已保存 Deepgram 连接配置"
          : "已保存 OpenAI 兼容 ASR 配置",
      );
    } catch (err) {
      onNotice(null, `保存云端 ASR 配置失败：${parseAppError(err).message}`);
    }
  };

  const handleTestCloud = async (provider: "deepgram" | "openai_compat") => {
    const providerDirty = provider === "deepgram" ? isDgDirty : isOaDirty;
    if (providerDirty) {
      try {
        await saveCloudProviderDraft(provider);
      } catch (err) {
        onNotice(null, `测试前保存配置失败：${parseAppError(err).message}`);
        return;
      }
    }

    const seq = ++testSeqRef.current[provider];

    if (!isTauriRuntime()) {
      setTestResults((prev) => ({
        ...prev,
        [provider]: {
          ok: true,
          provider,
          latency_ms: 120,
          message: "浏览器预览模式：已模拟连接测试通过",
        },
      }));
      return;
    }

    setTestingProvider(provider);
    try {
      const res = await ipc.asrTestCloudConnection(provider);
      if (seq !== testSeqRef.current[provider]) return;
      setTestResults((prev) => ({ ...prev, [provider]: res }));
      if (res.ok) {
        onNotice(`连接成功（${res.latency_ms}ms）：${res.message}`);
      } else {
        onNotice(null, `连接测试未通过：${res.message}`);
      }
    } catch (err) {
      if (seq !== testSeqRef.current[provider]) return;
      const msg = parseAppError(err).message;
      setTestResults((prev) => ({
        ...prev,
        [provider]: {
          ok: false,
          provider,
          latency_ms: 0,
          message: msg,
        },
      }));
      onNotice(null, `连接测试失败：${msg}`);
    } finally {
      if (seq === testSeqRef.current[provider]) {
        setTestingProvider((cur) => (cur === provider ? null : cur));
      }
    }
  };

  const handleSaveVad = async () => {
    setSaving(true);
    try {
      const saved = await onPatchConfig({ asr: { vad: vadDraft } });
      syncedVadKeyRef.current = JSON.stringify(saved.asr.vad);
      setVadDraft(saved.asr.vad);
      onNotice("已保存 Silero VAD 高级语音端点参数");
    } catch (err) {
      onNotice(null, `保存 VAD 参数失败：${parseAppError(err).message}`);
    } finally {
      setSaving(false);
    }
  };

  const activeTestResult =
    config.asr.provider === "deepgram"
      ? testResults.deepgram
      : config.asr.provider === "openai_compat"
        ? testResults.openai_compat
        : undefined;

  return (
    <div className="flex flex-col gap-5">
      {/* Engine & Source Language Header Panel */}
      <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="border-b border-[var(--border-subtle)] px-4 py-3">
          <h2 className="text-sm font-semibold text-[var(--text-primary)]">
            语音识别引擎（ASR）
          </h2>
          <p className="mt-0.5 text-xs text-[var(--text-muted)]">
            本地 Whisper 离线零费用、适合隐私与稳定长时直播；云端流式识别占用本机零 GPU 算力。
          </p>
        </div>

        <div className="flex flex-col gap-4 px-4 py-4">
          <div className="flex flex-wrap items-end justify-between gap-3">
            <div className="flex flex-col gap-1.5">
              <span className="text-xs font-medium text-[var(--text-secondary)]">
                全局默认识别引擎
              </span>
              <SegmentedTabs<AsrProviderKind>
                aria-label="全局语音识别引擎"
                variant="control"
                value={config.asr.provider}
                disabled={switchingProvider}
                onChange={(provider) => void handleProviderChange(provider)}
                items={[
                  {
                    value: "local_whisper",
                    label: "本地 Whisper",
                    icon: <Cpu className="h-3.5 w-3.5" strokeWidth={1.5} />,
                  },
                  {
                    value: "deepgram",
                    label: "Deepgram Nova-3",
                    icon: <Cloud className="h-3.5 w-3.5" strokeWidth={1.5} />,
                  },
                  {
                    value: "openai_compat",
                    label: "OpenAI 兼容",
                    icon: <Cloud className="h-3.5 w-3.5" strokeWidth={1.5} />,
                  },
                ]}
              />
            </div>

            <div className="w-[180px]">
              <Select
                label="默认源语言"
                value={config.asr.language}
                onChange={(e) => handleLanguageChange(e.target.value)}
                options={[...SOURCE_LANGUAGE_OPTIONS]}
              />
            </div>
          </div>

          {/* Engine-Specific Content */}
          <div className="border-t border-[var(--border-subtle)] pt-4">
            {config.asr.provider === "local_whisper" && (
              <LocalWhisperModelManager
                config={config}
                onPatchConfig={onPatchConfig}
                onNotice={onNotice}
                onPickOpenFile={onPickOpenFile}
              />
            )}

            {config.asr.provider === "deepgram" && (
              <div className="flex flex-col gap-4">
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <Input
                    label="WebSocket 端点（Base URL）"
                    value={deepgramDraft.base_url}
                    onChange={(e) =>
                      setDeepgramDraft((prev) => ({
                        ...prev,
                        base_url: e.target.value,
                      }))
                    }
                    placeholder="wss://api.deepgram.com/v1/listen"
                  />
                  <Input
                    label="API Key"
                    type={showDgKey ? "text" : "password"}
                    value={deepgramDraft.api_key}
                    onChange={(e) =>
                      setDeepgramDraft((prev) => ({
                        ...prev,
                        api_key: e.target.value,
                      }))
                    }
                    placeholder="输入 Deepgram API Key"
                    trailing={
                      <button
                        type="button"
                        aria-label={showDgKey ? "隐藏 API Key" : "显示 API Key"}
                        onClick={() => setShowDgKey((v) => !v)}
                        className="text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                      >
                        {showDgKey ? (
                          <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
                        ) : (
                          <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
                        )}
                      </button>
                    }
                  />
                  <Input
                    label="识别模型"
                    value={deepgramDraft.model}
                    onChange={(e) =>
                      setDeepgramDraft((prev) => ({
                        ...prev,
                        model: e.target.value,
                      }))
                    }
                    placeholder="nova-3"
                  />
                  <Input
                    label="断句静默阈值 endpointing (ms)"
                    type="number"
                    min={100}
                    max={3000}
                    step={50}
                    value={deepgramDraft.endpointing_ms}
                    onChange={(e) =>
                      setDeepgramDraft((prev) => ({
                        ...prev,
                        endpointing_ms: Math.max(
                          100,
                          Number(e.target.value) || 300,
                        ),
                      }))
                    }
                  />
                </div>

                <Switch
                  checked={deepgramDraft.enable_keyterms}
                  onChange={(enable_keyterms) =>
                    setDeepgramDraft((prev) => ({ ...prev, enable_keyterms }))
                  }
                  label="启用活跃术语表 Keyterm 增强"
                  description="将当前场景关联的偶像成员名与专有名词注入 Deepgram（不支持的语言组合将自动跳过）"
                />

                <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-subtle)] pt-3">
                  <div className="flex items-center gap-2">
                    <Button
                      size="sm"
                      variant="primary"
                      disabled={!isDgDirty}
                      loading={saving}
                      leftIcon={<Save className="h-3.5 w-3.5" strokeWidth={1.5} />}
                      onClick={() => void handleSaveCloud("deepgram")}
                    >
                      保存 Deepgram 配置
                    </Button>
                    <Button
                      size="sm"
                      variant="secondary"
                      loading={testingProvider === "deepgram"}
                      leftIcon={
                        <PlugZap className="h-3.5 w-3.5" strokeWidth={1.5} />
                      }
                      onClick={() => void handleTestCloud("deepgram")}
                    >
                      测试连接
                    </Button>
                  </div>

                  {activeTestResult && (
                    <Badge
                      tone={activeTestResult.ok ? "live" : "danger"}
                      icon={
                        activeTestResult.ok ? (
                          <CheckCircle2 className="h-3 w-3" strokeWidth={1.6} />
                        ) : (
                          <XCircle className="h-3 w-3" strokeWidth={1.6} />
                        )
                      }
                    >
                      {activeTestResult.ok
                        ? `连通 · ${activeTestResult.latency_ms}ms`
                        : activeTestResult.message}
                    </Badge>
                  )}
                </div>
              </div>
            )}

            {config.asr.provider === "openai_compat" && (
              <div className="flex flex-col gap-4">
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <Input
                    label="API Base URL"
                    value={openaiDraft.base_url}
                    onChange={(e) =>
                      setOpenaiDraft((prev) => ({
                        ...prev,
                        base_url: e.target.value,
                      }))
                    }
                    placeholder="https://api.openai.com/v1 或 Groq / SiliconFlow 端点"
                  />
                  <Input
                    label="API Key"
                    type={showOpenaiKey ? "text" : "password"}
                    value={openaiDraft.api_key}
                    onChange={(e) =>
                      setOpenaiDraft((prev) => ({
                        ...prev,
                        api_key: e.target.value,
                      }))
                    }
                    placeholder="sk-..."
                    trailing={
                      <button
                        type="button"
                        aria-label={
                          showOpenaiKey ? "隐藏 API Key" : "显示 API Key"
                        }
                        onClick={() => setShowOpenaiKey((v) => !v)}
                        className="text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                      >
                        {showOpenaiKey ? (
                          <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
                        ) : (
                          <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
                        )}
                      </button>
                    }
                  />
                  <Input
                    label="转录模型名称"
                    value={openaiDraft.model}
                    onChange={(e) =>
                      setOpenaiDraft((prev) => ({
                        ...prev,
                        model: e.target.value,
                      }))
                    }
                    placeholder="whisper-1 / whisper-large-v3-turbo"
                  />
                  <Input
                    label="请求超时 timeout (ms)"
                    type="number"
                    min={3000}
                    max={60000}
                    step={1000}
                    value={openaiDraft.timeout_ms}
                    onChange={(e) =>
                      setOpenaiDraft((prev) => ({
                        ...prev,
                        timeout_ms: Math.max(
                          3000,
                          Number(e.target.value) || 20000,
                        ),
                      }))
                    }
                  />
                </div>

                <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-subtle)] pt-3">
                  <div className="flex items-center gap-2">
                    <Button
                      size="sm"
                      variant="primary"
                      disabled={!isOaDirty}
                      loading={saving}
                      leftIcon={<Save className="h-3.5 w-3.5" strokeWidth={1.5} />}
                      onClick={() => void handleSaveCloud("openai_compat")}
                    >
                      保存 OpenAI 兼容配置
                    </Button>
                    <Button
                      size="sm"
                      variant="secondary"
                      loading={testingProvider === "openai_compat"}
                      leftIcon={
                        <PlugZap className="h-3.5 w-3.5" strokeWidth={1.5} />
                      }
                      onClick={() => void handleTestCloud("openai_compat")}
                    >
                      测试连接
                    </Button>
                  </div>

                  {activeTestResult && (
                    <Badge
                      tone={activeTestResult.ok ? "live" : "danger"}
                      icon={
                        activeTestResult.ok ? (
                          <CheckCircle2 className="h-3 w-3" strokeWidth={1.6} />
                        ) : (
                          <XCircle className="h-3 w-3" strokeWidth={1.6} />
                        )
                      }
                    >
                      {activeTestResult.ok
                        ? `连通 · ${activeTestResult.latency_ms}ms`
                        : activeTestResult.message}
                    </Badge>
                  )}
                </div>
              </div>
            )}
          </div>
        </div>
      </section>

      {/* Collapsible Advanced VAD Parameters (Default Collapsed) */}
      <Collapsible
        title="高级 VAD 语音端点参数（Silero VAD V5）"
        subtitle="通常保持默认即可，直播背景音乐偏大时可适当提高灵敏度阈值"
        badge={
          <Badge tone={isVadDirty ? "warn" : "neutral"}>
            阈值 {vadDraft.threshold.toFixed(2)}
          </Badge>
        }
        defaultOpen={false}
      >
        <div className="flex flex-col gap-4">
          <div className="grid grid-cols-1 gap-4 sm:grid-cols-2">
            <label className="flex flex-col gap-1.5 text-xs">
              <span className="kl-tabular flex items-center justify-between text-[var(--text-secondary)]">
                <span>语音触发阈值（threshold）</span>
                <span className="kl-font-mono text-[var(--text-primary)]">
                  {vadDraft.threshold.toFixed(2)}
                </span>
              </span>
              <input
                type="range"
                min={0.1}
                max={0.95}
                step={0.05}
                value={vadDraft.threshold}
                onChange={(e) =>
                  setVadDraft((prev) => ({
                    ...prev,
                    threshold: Number(e.target.value),
                  }))
                }
                className="accent-[var(--accent-solid)]"
              />
              <span className="text-[11px] text-[var(--text-muted)]">
                值越高越抗背景音乐误触发，值越低越易捕获轻声细语（推荐 0.38–0.50）
              </span>
            </label>

            <Input
              label="最短有效语音 min_speech_ms (ms)"
              type="number"
              min={80}
              max={2000}
              step={50}
              value={vadDraft.min_speech_ms}
              onChange={(e) =>
                setVadDraft((prev) => ({
                  ...prev,
                  min_speech_ms: Math.max(80, Number(e.target.value) || 250),
                }))
              }
            />

            <Input
              label="句末静默切分 min_silence_ms (ms)"
              type="number"
              min={150}
              max={2500}
              step={50}
              value={vadDraft.min_silence_ms}
              onChange={(e) =>
                setVadDraft((prev) => ({
                  ...prev,
                  min_silence_ms: Math.max(150, Number(e.target.value) || 450),
                }))
              }
            />

            <Input
              label="单句最长切分上限 max_speech_ms (ms)"
              type="number"
              min={4000}
              max={30000}
              step={1000}
              value={vadDraft.max_speech_ms}
              onChange={(e) =>
                setVadDraft((prev) => ({
                  ...prev,
                  max_speech_ms: Math.max(4000, Number(e.target.value) || 15000),
                }))
              }
            />
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-subtle)] pt-3">
            <Button
              size="sm"
              variant="ghost"
              leftIcon={<RotateCcw className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={() => setVadDraft({ ...DEFAULT_VAD_SETTINGS })}
            >
              恢复推荐默认值
            </Button>
            <Button
              size="sm"
              variant="primary"
              disabled={!isVadDirty}
              loading={saving}
              leftIcon={<Save className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={() => void handleSaveVad()}
            >
              保存 VAD 参数
            </Button>
          </div>
        </div>
      </Collapsible>
    </div>
  );
}
