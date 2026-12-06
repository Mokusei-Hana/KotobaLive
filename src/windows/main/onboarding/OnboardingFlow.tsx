import { useCallback, useEffect, useMemo, useState } from "react";
import {
  ArrowLeft,
  ArrowRight,
  AudioLines,
  Check,
  CheckCircle2,
  Cloud,
  Cpu,
  Eye,
  EyeOff,
  Languages,
  Palette,
  PlugZap,
  Sparkles,
  XCircle,
} from "lucide-react";
import {
  Badge,
  Button,
  Input,
  type ResolvedThemeMode,
  ScrollArea,
  SegmentedTabs,
} from "@/design-system";
import {
  type AppConfig,
  type ConnectionTestResult,
  type LlmPreset,
  type OverlaySettings,
  type ScenePreset,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { getScenePresetIcon, isTauriRuntime } from "../layout";
import {
  AccentPalettePicker,
  LlmPresetQuickFill,
  LocalWhisperModelManager,
  OverlayLivePreview,
} from "../settings/shared";

export interface OnboardingFlowProps {
  open: boolean;
  config: AppConfig;
  resolvedThemeMode: ResolvedThemeMode;
  overlayVisible: boolean;
  onSaveConfig: (next: AppConfig) => Promise<void>;
  onApplyPreset: (preset: ScenePreset, configBase?: AppConfig) => Promise<void>;
  onToggleOverlayVisible: () => void;
  onClose: () => void;
  onNotice: (status: string | null, error?: string | null) => void;
  onPickOpenFile?: (opts: {
    title: string;
    extensions: string[];
  }) => Promise<string | null>;
}

type OnboardingStep = 1 | 2 | 3;
type AsrSetupMode = "local" | "cloud";
type CloudAsrChoice = "deepgram" | "openai_compat";

const STEP_META: readonly {
  step: OnboardingStep;
  title: string;
  short: string;
  icon: typeof AudioLines;
}[] = [
  { step: 1, title: "语音识别就绪", short: "语音识别", icon: AudioLines },
  { step: 2, title: "翻译服务就绪", short: "翻译服务", icon: Languages },
  { step: 3, title: "挑个常用场景与推色", short: "场景与推色", icon: Palette },
];

export function OnboardingFlow({
  open,
  config,
  resolvedThemeMode,
  overlayVisible,
  onSaveConfig,
  onApplyPreset,
  onToggleOverlayVisible,
  onClose,
  onNotice,
  onPickOpenFile,
}: OnboardingFlowProps) {
  const [step, setStep] = useState<OnboardingStep>(1);
  const [busy, setBusy] = useState(false);

  // Step 1 state (Cloud ASR branch; Local branch uses shared LocalWhisperModelManager)
  const [asrMode, setAsrMode] = useState<AsrSetupMode>(
    config.asr.provider === "local_whisper" ? "local" : "cloud",
  );
  const [cloudChoice, setCloudChoice] = useState<CloudAsrChoice>(
    config.asr.provider === "openai_compat" ? "openai_compat" : "deepgram",
  );
  const [dgKey, setDgKey] = useState(config.asr.deepgram.api_key);
  const [dgModel, setDgModel] = useState(config.asr.deepgram.model || "nova-3");
  const [oaBaseUrl, setOaBaseUrl] = useState(
    config.asr.openai_compat.base_url || "https://api.openai.com/v1",
  );
  const [oaKey, setOaKey] = useState(config.asr.openai_compat.api_key);
  const [oaModel, setOaModel] = useState(
    config.asr.openai_compat.model || "whisper-1",
  );
  const [showAsrKey, setShowAsrKey] = useState(false);
  const [asrTesting, setAsrTesting] = useState(false);
  const [asrTestResult, setAsrTestResult] =
    useState<ConnectionTestResult | null>(null);

  // Step 2 state (Translation quick form reusing LlmPresetQuickFill)
  const [selectedPresetId, setSelectedPresetId] = useState<string | null>(null);
  const [llmBaseUrl, setLlmBaseUrl] = useState(
    config.translation.realtime_model.base_url,
  );
  const [llmApiKey, setLlmApiKey] = useState(
    config.translation.realtime_model.api_key,
  );
  const [llmModel, setLlmModel] = useState(
    config.translation.realtime_model.model,
  );
  const [llmTemp, setLlmTemp] = useState(
    config.translation.realtime_model.temperature,
  );
  const [showLlmKey, setShowLlmKey] = useState(false);
  const [llmTesting, setLlmTesting] = useState(false);
  const [llmTestResult, setLlmTestResult] =
    useState<ConnectionTestResult | null>(null);

  // Step 3 state (Scene preset pre-selected to idol_live)
  const [chosenSceneId, setChosenSceneId] = useState<string>("idol_live");

  // Reset cleanly whenever opened
  useEffect(() => {
    if (!open) return;
    setStep(1);
    setAsrMode(config.asr.provider === "local_whisper" ? "local" : "cloud");
    setCloudChoice(
      config.asr.provider === "openai_compat" ? "openai_compat" : "deepgram",
    );
    setDgKey(config.asr.deepgram.api_key);
    setDgModel(config.asr.deepgram.model || "nova-3");
    setOaBaseUrl(
      config.asr.openai_compat.base_url || "https://api.openai.com/v1",
    );
    setOaKey(config.asr.openai_compat.api_key);
    setOaModel(config.asr.openai_compat.model || "whisper-1");
    setAsrTestResult(null);

    setSelectedPresetId(null);
    setLlmBaseUrl(config.translation.realtime_model.base_url);
    setLlmApiKey(config.translation.realtime_model.api_key);
    setLlmModel(config.translation.realtime_model.model);
    setLlmTemp(config.translation.realtime_model.temperature);
    setLlmTestResult(null);

    const hasIdolLive = config.scene_presets.some((p) => p.id === "idol_live");
    setChosenSceneId(
      hasIdolLive
        ? "idol_live"
        : config.active_scene_preset_id || config.scene_presets[0]?.id || "idol_live",
    );
    // Only reset on modal open transition, not on every config mutation during onboarding.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  const handleSkip = useCallback(async () => {
    setBusy(true);
    try {
      await onSaveConfig({
        ...config,
        appearance: {
          ...config.appearance,
          onboarding_completed: true,
        },
      });
      onClose();
    } catch (err) {
      onNotice(null, `保存引导状态失败：${parseAppError(err).message}`);
    } finally {
      setBusy(false);
    }
  }, [config, onClose, onNotice, onSaveConfig]);

  // Allow Escape to skip gently
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && !busy) {
        void handleSkip();
      }
    };
    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [busy, handleSkip, open]);

  const buildStep1Config = (): AppConfig => {
    if (asrMode === "local") {
      return {
        ...config,
        asr: {
          ...config.asr,
          provider: "local_whisper",
        },
      };
    }
    return {
      ...config,
      asr: {
        ...config.asr,
        provider: cloudChoice,
        deepgram: {
          ...config.asr.deepgram,
          api_key: dgKey.trim(),
          model: dgModel.trim() || "nova-3",
        },
        openai_compat: {
          ...config.asr.openai_compat,
          base_url: oaBaseUrl.trim() || "https://api.openai.com/v1",
          api_key: oaKey.trim(),
          model: oaModel.trim() || "whisper-1",
        },
      },
    };
  };

  const handleTestCloudAsr = async () => {
    const nextCfg = buildStep1Config();
    await onSaveConfig(nextCfg);
    if (!isTauriRuntime()) {
      setAsrTestResult({
        ok: true,
        provider: cloudChoice,
        latency_ms: 110,
        message: "浏览器预览模式：已模拟连接测试通过",
      });
      return;
    }
    setAsrTesting(true);
    try {
      const res = await ipc.asrTestCloudConnection(cloudChoice);
      setAsrTestResult(res);
      if (res.ok) {
        onNotice(`云端 ASR 连接正常（${res.latency_ms}ms）`);
      } else {
        onNotice(null, `云端 ASR 测试未通过：${res.message}`);
      }
    } catch (err) {
      const msg = parseAppError(err).message;
      setAsrTestResult({
        ok: false,
        provider: cloudChoice,
        latency_ms: 0,
        message: msg,
      });
      onNotice(null, `连接测试失败：${msg}`);
    } finally {
      setAsrTesting(false);
    }
  };

  const handleNextFromStep1 = async () => {
    setBusy(true);
    try {
      await onSaveConfig(buildStep1Config());
      setStep(2);
    } catch (err) {
      onNotice(null, `保存识别引擎设置失败：${parseAppError(err).message}`);
    } finally {
      setBusy(false);
    }
  };

  const buildStep2Config = (translationEnabled: boolean): AppConfig => ({
    ...config,
    translation: {
      ...config.translation,
      enabled: translationEnabled,
      explain_follows_realtime: true,
      realtime_model: {
        ...config.translation.realtime_model,
        base_url: llmBaseUrl.trim() || config.translation.realtime_model.base_url,
        api_key: llmApiKey.trim(),
        model: llmModel.trim() || config.translation.realtime_model.model,
        temperature: llmTemp,
      },
    },
  });

  const handleSelectLlmPreset = (preset: LlmPreset) => {
    setSelectedPresetId(preset.id);
    setLlmBaseUrl(preset.base_url);
    setLlmModel(preset.default_model);
    setLlmTemp(preset.recommended_temperature);
    setLlmTestResult(null);
  };

  const handleTestLlm = async () => {
    await onSaveConfig(buildStep2Config(true));
    if (!isTauriRuntime()) {
      setLlmTestResult({
        ok: true,
        provider: "realtime",
        latency_ms: 175,
        message: "浏览器预览模式：已模拟翻译接口连接通过",
      });
      return;
    }
    setLlmTesting(true);
    try {
      const res = await ipc.translateTestProfile("realtime");
      setLlmTestResult(res);
      if (res.ok) {
        onNotice(`翻译服务连接正常（${res.latency_ms}ms）`);
      } else {
        onNotice(null, `翻译连接测试未通过：${res.message}`);
      }
    } catch (err) {
      const msg = parseAppError(err).message;
      setLlmTestResult({
        ok: false,
        provider: "realtime",
        latency_ms: 0,
        message: msg,
      });
      onNotice(null, `测试翻译连接失败：${msg}`);
    } finally {
      setLlmTesting(false);
    }
  };

  const handleNextFromStep2 = async (translationEnabled: boolean) => {
    setBusy(true);
    try {
      await onSaveConfig(buildStep2Config(translationEnabled));
      setStep(3);
    } catch (err) {
      onNotice(null, `保存翻译设置失败：${parseAppError(err).message}`);
    } finally {
      setBusy(false);
    }
  };

  const selectedScenePreset = useMemo(
    () =>
      config.scene_presets.find((p) => p.id === chosenSceneId) ??
      config.scene_presets[0] ??
      null,
    [chosenSceneId, config.scene_presets],
  );

  const previewOverlay: OverlaySettings = useMemo(() => {
    if (!selectedScenePreset) return config.overlay;
    return {
      ...config.overlay,
      display_mode: config.translation.enabled
        ? selectedScenePreset.display_mode
        : "original_only",
      show_furigana: selectedScenePreset.show_furigana,
      opacity: selectedScenePreset.overlay_opacity,
      max_lines: selectedScenePreset.overlay_max_lines,
      font_size: selectedScenePreset.overlay_font_size,
    };
  }, [config.overlay, config.translation.enabled, selectedScenePreset]);

  const handleAccentChange = (next: {
    accent_preset: string;
    accent_custom_hex: string;
  }) => {
    void onSaveConfig({
      ...config,
      appearance: {
        ...config.appearance,
        accent_preset: next.accent_preset,
        accent_custom_hex: next.accent_custom_hex,
      },
    });
  };

  const handleFinish = async () => {
    setBusy(true);
    try {
      const completedConfig: AppConfig = {
        ...config,
        appearance: {
          ...config.appearance,
          onboarding_completed: true,
        },
      };
      if (selectedScenePreset) {
        const presetToApply: ScenePreset = config.translation.enabled
          ? selectedScenePreset
          : {
              ...selectedScenePreset,
              translation_enabled: false,
              display_mode: "original_only",
            };
        await onApplyPreset(presetToApply, completedConfig);
      } else {
        await onSaveConfig(completedConfig);
      }
      onNotice("开箱配置已完成，祝你观看与学习愉快");
      onClose();
    } catch (err) {
      onNotice(null, `完成开箱引导失败：${parseAppError(err).message}`);
    } finally {
      setBusy(false);
    }
  };

  if (!open) return null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/45 p-4 backdrop-blur-[2px]"
      role="dialog"
      aria-modal="true"
      aria-label="KotobaLive 首次开箱引导"
    >
      <div className="kl-pop-in flex max-h-[88vh] w-full max-w-2xl flex-col overflow-hidden rounded-[var(--radius-window)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] shadow-[var(--shadow-popover)]">
        {/* Top Calm Header + 3-Step Indicator + Always-Available Skip */}
        <div className="flex flex-col gap-3 border-b border-[var(--border-subtle)] bg-[var(--bg-surface)] px-5 py-4">
          <div className="flex items-center justify-between gap-3">
            <div className="flex items-center gap-2">
              <span className="flex h-6 w-6 items-center justify-center rounded-[7px] bg-[var(--accent-solid)] text-[var(--accent-on-solid)]">
                <Sparkles className="h-3.5 w-3.5" strokeWidth={1.7} />
              </span>
              <div>
                <h1 className="text-sm font-semibold text-[var(--text-primary)]">
                  欢迎使用 KotobaLive
                </h1>
                <p className="text-[11.5px] text-[var(--text-muted)]">
                  三步轻配置，随时可跳过并在「设置」中修改
                </p>
              </div>
            </div>

            <Button
              size="sm"
              variant="ghost"
              disabled={busy}
              onClick={() => void handleSkip()}
            >
              跳过引导
            </Button>
          </div>

          {/* Stepper Pills */}
          <div className="grid grid-cols-3 gap-2">
            {STEP_META.map((item) => {
              const isActive = step === item.step;
              const isDone = step > item.step;
              const Icon = item.icon;
              return (
                <button
                  key={item.step}
                  type="button"
                  onClick={() => setStep(item.step)}
                  className={`flex items-center gap-2 rounded-[var(--radius-control)] border px-2.5 py-1.5 text-left text-xs transition-colors duration-[130ms] cursor-pointer ${
                    isActive
                      ? "border-[var(--accent-border)] bg-[var(--accent-soft)] text-[var(--accent-text)] font-medium"
                      : isDone
                        ? "border-[var(--border-subtle)] bg-[var(--bg-subtle)] text-[var(--text-primary)]"
                        : "border-transparent bg-transparent text-[var(--text-muted)] hover:bg-[var(--bg-subtle)]"
                  }`}
                >
                  <span
                    className={`kl-tabular flex h-5 w-5 shrink-0 items-center justify-center rounded-full text-[11px] font-semibold ${
                      isActive
                        ? "bg-[var(--accent-solid)] text-[var(--accent-on-solid)]"
                        : isDone
                          ? "bg-[color-mix(in_srgb,var(--status-live)_18%,transparent)] text-[var(--status-live)]"
                          : "bg-[var(--bg-subtle)] text-[var(--text-muted)]"
                    }`}
                  >
                    {isDone ? (
                      <Check className="h-3 w-3" strokeWidth={2} />
                    ) : (
                      item.step
                    )}
                  </span>
                  <span className="inline-flex min-w-0 items-center gap-1 truncate">
                    <Icon className="h-3 w-3 shrink-0" strokeWidth={1.5} />
                    <span className="truncate">{item.short}</span>
                  </span>
                </button>
              );
            })}
          </div>
        </div>

        {/* Scrollable Step Body */}
        <ScrollArea className="min-h-0 flex-1 px-5 py-4">
          {step === 1 && (
            <div className="flex flex-col gap-4">
              <div className="flex flex-wrap items-center justify-between gap-2">
                <div>
                  <h2 className="text-sm font-semibold text-[var(--text-primary)]">
                    第 1 步 · 语音识别就绪
                  </h2>
                  <p className="mt-0.5 text-xs text-[var(--text-secondary)]">
                    优先推荐离线本地 Whisper，也可直接使用云端流式识别（本地零算力占用）。
                  </p>
                </div>

                <SegmentedTabs<AsrSetupMode>
                  aria-label="选择本地或云端语音识别"
                  variant="control"
                  value={asrMode}
                  onChange={setAsrMode}
                  items={[
                    {
                      value: "local",
                      label: "本地 Whisper",
                      icon: <Cpu className="h-3.5 w-3.5" strokeWidth={1.5} />,
                    },
                    {
                      value: "cloud",
                      label: "云端 API",
                      icon: <Cloud className="h-3.5 w-3.5" strokeWidth={1.5} />,
                    },
                  ]}
                />
              </div>

              {asrMode === "local" ? (
                <LocalWhisperModelManager
                  compact
                  config={config}
                  onSaveConfig={onSaveConfig}
                  onNotice={onNotice}
                  onPickOpenFile={onPickOpenFile}
                />
              ) : (
                <div className="flex flex-col gap-3 rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-4">
                  <SegmentedTabs<CloudAsrChoice>
                    aria-label="选择云端 ASR 服务商"
                    variant="control"
                    value={cloudChoice}
                    onChange={(v) => {
                      setCloudChoice(v);
                      setAsrTestResult(null);
                    }}
                    items={[
                      { value: "deepgram", label: "Deepgram Nova-3（流式低延迟）" },
                      { value: "openai_compat", label: "OpenAI 兼容转录接口" },
                    ]}
                  />

                  {cloudChoice === "deepgram" ? (
                    <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                      <Input
                        label="Deepgram API Key"
                        type={showAsrKey ? "text" : "password"}
                        value={dgKey}
                        onChange={(e) => setDgKey(e.target.value)}
                        placeholder="输入 Deepgram API Key"
                        trailing={
                          <button
                            type="button"
                            onClick={() => setShowAsrKey((v) => !v)}
                            className="text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                            aria-label="切换密钥可见性"
                          >
                            {showAsrKey ? (
                              <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
                            ) : (
                              <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
                            )}
                          </button>
                        }
                      />
                      <Input
                        label="模型名称"
                        value={dgModel}
                        onChange={(e) => setDgModel(e.target.value)}
                        placeholder="nova-3"
                      />
                    </div>
                  ) : (
                    <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                      <Input
                        label="Base URL"
                        value={oaBaseUrl}
                        onChange={(e) => setOaBaseUrl(e.target.value)}
                        placeholder="https://api.openai.com/v1"
                      />
                      <Input
                        label="API Key"
                        type={showAsrKey ? "text" : "password"}
                        value={oaKey}
                        onChange={(e) => setOaKey(e.target.value)}
                        placeholder="sk-..."
                        trailing={
                          <button
                            type="button"
                            onClick={() => setShowAsrKey((v) => !v)}
                            className="text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                            aria-label="切换密钥可见性"
                          >
                            {showAsrKey ? (
                              <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
                            ) : (
                              <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
                            )}
                          </button>
                        }
                      />
                      <Input
                        label="转录模型"
                        value={oaModel}
                        onChange={(e) => setOaModel(e.target.value)}
                        placeholder="whisper-1"
                      />
                    </div>
                  )}

                  <div className="flex flex-wrap items-center justify-between gap-2 pt-1">
                    <Button
                      size="sm"
                      variant="secondary"
                      loading={asrTesting}
                      leftIcon={<PlugZap className="h-3.5 w-3.5" strokeWidth={1.5} />}
                      onClick={() => void handleTestCloudAsr()}
                    >
                      测试云端连接
                    </Button>
                    {asrTestResult && (
                      <Badge
                        tone={asrTestResult.ok ? "live" : "danger"}
                        icon={
                          asrTestResult.ok ? (
                            <CheckCircle2 className="h-3 w-3" strokeWidth={1.6} />
                          ) : (
                            <XCircle className="h-3 w-3" strokeWidth={1.6} />
                          )
                        }
                      >
                        {asrTestResult.ok
                          ? `连通 · ${asrTestResult.latency_ms}ms`
                          : asrTestResult.message}
                      </Badge>
                    )}
                  </div>
                </div>
              )}
            </div>
          )}

          {step === 2 && (
            <div className="flex flex-col gap-4">
              <div>
                <h2 className="text-sm font-semibold text-[var(--text-primary)]">
                  第 2 步 · 翻译服务就绪
                </h2>
                <p className="mt-0.5 text-xs text-[var(--text-secondary)]">
                  统一基于 OpenAI 兼容协议，支持 DeepSeek、OpenAI 及本地 Ollama / LM Studio / SakuraLLM。
                </p>
              </div>

              <div className="flex flex-col gap-3.5 rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-4">
                <LlmPresetQuickFill
                  compact
                  selectedPresetId={selectedPresetId}
                  onSelectPreset={handleSelectLlmPreset}
                />

                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <Input
                    label="API Base URL"
                    value={llmBaseUrl}
                    onChange={(e) => setLlmBaseUrl(e.target.value)}
                    placeholder="https://api.deepseek.com/v1"
                  />
                  <Input
                    label="模型名称"
                    value={llmModel}
                    onChange={(e) => setLlmModel(e.target.value)}
                    placeholder="deepseek-chat / qwen2.5:7b"
                  />
                </div>

                <Input
                  label="API Key（连接本地 Ollama / LM Studio / SakuraLLM 可留空）"
                  type={showLlmKey ? "text" : "password"}
                  value={llmApiKey}
                  onChange={(e) => setLlmApiKey(e.target.value)}
                  placeholder="sk-..."
                  trailing={
                    <button
                      type="button"
                      onClick={() => setShowLlmKey((v) => !v)}
                      className="text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                      aria-label="切换密钥可见性"
                    >
                      {showLlmKey ? (
                        <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
                      ) : (
                        <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
                      )}
                    </button>
                  }
                />

                <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-subtle)] pt-3">
                  <Button
                    size="sm"
                    variant="secondary"
                    loading={llmTesting}
                    leftIcon={<PlugZap className="h-3.5 w-3.5" strokeWidth={1.5} />}
                    onClick={() => void handleTestLlm()}
                  >
                    测试翻译连接
                  </Button>

                  {llmTestResult && (
                    <Badge
                      tone={llmTestResult.ok ? "live" : "danger"}
                      icon={
                        llmTestResult.ok ? (
                          <CheckCircle2 className="h-3 w-3" strokeWidth={1.6} />
                        ) : (
                          <XCircle className="h-3 w-3" strokeWidth={1.6} />
                        )
                      }
                    >
                      {llmTestResult.ok
                        ? `连通 · ${llmTestResult.latency_ms}ms`
                        : llmTestResult.message}
                    </Badge>
                  )}
                </div>
              </div>

              <div className="flex items-center justify-between gap-3 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-3.5 py-2.5 text-xs">
                <span className="text-[var(--text-secondary)]">
                  暂时不想配置 API Key？也可以先只看日文原文与假名标注，后续随时开启翻译。
                </span>
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={busy}
                  onClick={() => void handleNextFromStep2(false)}
                >
                  暂仅使用日文字幕
                </Button>
              </div>
            </div>
          )}

          {step === 3 && (
            <div className="flex flex-col gap-4">
              <div>
                <h2 className="text-sm font-semibold text-[var(--text-primary)]">
                  第 3 步 · 挑个常用场景与推色
                </h2>
                <p className="mt-0.5 text-xs text-[var(--text-secondary)]">
                  默认预选「偶像直播」，挑选你喜欢的推色并试看真实桌面悬浮窗观感。
                </p>
              </div>

              {/* Scene Preset Picker */}
              <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
                {config.scene_presets.map((preset) => {
                  const Icon = getScenePresetIcon(preset.icon);
                  const active = selectedScenePreset?.id === preset.id;
                  return (
                    <button
                      key={preset.id}
                      type="button"
                      aria-pressed={active}
                      onClick={() => setChosenSceneId(preset.id)}
                      className={`flex flex-col items-start gap-1.5 rounded-[var(--radius-control)] border px-3 py-2.5 text-left transition-[background-color,border-color] duration-[130ms] cursor-pointer ${
                        active
                          ? "border-[var(--accent-border)] bg-[var(--accent-soft)]"
                          : "border-[var(--border-subtle)] bg-[var(--bg-surface)] hover:border-[var(--border-strong)] hover:bg-[var(--bg-subtle)]"
                      }`}
                    >
                      <span
                        className={`flex h-6 w-6 items-center justify-center rounded-[7px] ${
                          active
                            ? "bg-[var(--accent-solid)] text-[var(--accent-on-solid)]"
                            : "bg-[var(--bg-subtle)] text-[var(--text-secondary)]"
                        }`}
                      >
                        <Icon className="h-3.5 w-3.5" strokeWidth={1.5} />
                      </span>
                      <span
                        className={`truncate text-xs font-medium ${
                          active
                            ? "text-[var(--accent-text)]"
                            : "text-[var(--text-primary)]"
                        }`}
                      >
                        {preset.name}
                      </span>
                    </button>
                  );
                })}
              </div>

              {/* Shared Accent Palette Picker */}
              <AccentPalettePicker
                compact
                accentPreset={config.appearance.accent_preset}
                accentCustomHex={config.appearance.accent_custom_hex}
                resolvedThemeMode={resolvedThemeMode}
                onChange={handleAccentChange}
              />

              {/* Shared Live Overlay Mini Preview */}
              <OverlayLivePreview compact overlay={previewOverlay} />
            </div>
          )}
        </ScrollArea>

        {/* Bottom Navigation Bar */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-subtle)] bg-[var(--bg-surface)] px-5 py-3">
          <div>
            {step > 1 ? (
              <Button
                size="sm"
                variant="secondary"
                disabled={busy}
                leftIcon={<ArrowLeft className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() => setStep((s) => (s === 3 ? 2 : 1))}
              >
                上一步
              </Button>
            ) : (
              <span className="kl-tabular text-xs text-[var(--text-muted)]">
                步骤 1 / 3
              </span>
            )}
          </div>

          <div className="flex items-center gap-2">
            {step === 1 && (
              <Button
                size="md"
                variant="primary"
                loading={busy}
                onClick={() => void handleNextFromStep1()}
              >
                <span>下一步：翻译服务</span>
                <ArrowRight className="h-3.5 w-3.5" strokeWidth={1.6} />
              </Button>
            )}

            {step === 2 && (
              <Button
                size="md"
                variant="primary"
                loading={busy}
                onClick={() => void handleNextFromStep2(true)}
              >
                <span>下一步：场景与推色</span>
                <ArrowRight className="h-3.5 w-3.5" strokeWidth={1.6} />
              </Button>
            )}

            {step === 3 && (
              <>
                <Button
                  size="md"
                  variant="secondary"
                  active={overlayVisible}
                  leftIcon={
                    overlayVisible ? (
                      <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
                    ) : (
                      <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
                    )
                  }
                  onClick={onToggleOverlayVisible}
                >
                  {overlayVisible ? "隐藏试看悬浮窗" : "试看悬浮窗"}
                </Button>
                <Button
                  size="md"
                  variant="primary"
                  loading={busy}
                  leftIcon={<Check className="h-3.5 w-3.5" strokeWidth={1.8} />}
                  onClick={() => void handleFinish()}
                >
                  完成并进入实时台
                </Button>
              </>
            )}
          </div>
        </div>
      </div>
    </div>
  );
}
