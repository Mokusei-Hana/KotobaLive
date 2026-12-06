import { useEffect, useMemo, useState } from "react";
import {
  CheckCircle2,
  Eye,
  EyeOff,
  Pencil,
  PlugZap,
  Plus,
  Save,
  Server,
  Trash2,
  X,
  XCircle,
} from "lucide-react";
import {
  Badge,
  Button,
  Collapsible,
  Dialog,
  EmptyState,
  IconButton,
  Input,
  SegmentedTabs,
  Select,
  Switch,
} from "@/design-system";
import {
  type AppConfig,
  type ConnectionTestResult,
  type LlmPreset,
  type LlmProfileConfig,
  type LlmProviderEndpoint,
  type TranslationRole,
  type TranslationSettings,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { isTauriRuntime } from "../layout";
import { LlmPresetQuickFill } from "./shared";
import { TARGET_LANGUAGE_OPTIONS } from "./types";

export interface TranslationSectionProps {
  config: AppConfig;
  onSaveConfig: (next: AppConfig) => Promise<void>;
  onNotice: (status: string | null, error?: string | null) => void;
  onTestProviderEndpoint?: (
    endpoint: LlmProviderEndpoint,
  ) => Promise<ConnectionTestResult>;
}

const PROMPT_PLACEHOLDERS = [
  { token: "{{target_lang}}", desc: "目标语言" },
  { token: "{{glossary}}", desc: "活跃术语表" },
  { token: "{{context}}", desc: "前文语境" },
] as const;

function slugifyProviderId(name: string): string {
  const cleaned = name
    .toLowerCase()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "");
  return cleaned ? `${cleaned}-${Date.now().toString(36).slice(-4)}` : `provider-${Date.now().toString(36)}`;
}

export function TranslationSection({
  config,
  onSaveConfig,
  onNotice,
  onTestProviderEndpoint,
}: TranslationSectionProps) {
  const [draft, setDraft] = useState<TranslationSettings>(config.translation);
  const [saving, setSaving] = useState(false);

  const [showRealtimeKey, setShowRealtimeKey] = useState(false);
  const [showExplainKey, setShowExplainKey] = useState(false);
  const [showPoolKey, setShowPoolKey] = useState(false);

  const [testingRole, setTestingRole] = useState<TranslationRole | null>(null);
  const [roleTestResults, setRoleTestResults] = useState<
    Partial<Record<TranslationRole, ConnectionTestResult>>
  >({});

  // Provider Pool Editor state
  const [editingProviderId, setEditingProviderId] = useState<
    string | "__new__" | null
  >(null);
  const [providerForm, setProviderForm] = useState<LlmProviderEndpoint>({
    id: "",
    name: "",
    base_url: "",
    api_key: "",
    default_model: "",
  });
  const [testingProviderId, setTestingProviderId] = useState<string | null>(
    null,
  );
  const [providerTestResults, setProviderTestResults] = useState<
    Record<string, ConnectionTestResult>
  >({});
  const [deleteProviderTarget, setDeleteProviderTarget] =
    useState<LlmProviderEndpoint | null>(null);

  const [advancedRoleTab, setAdvancedRoleTab] =
    useState<TranslationRole>("realtime");

  useEffect(() => {
    setDraft(config.translation);
  }, [config.translation]);

  const isDirty = useMemo(
    () => JSON.stringify(draft) !== JSON.stringify(config.translation),
    [config.translation, draft],
  );

  const persistTranslation = async (
    nextTranslation: TranslationSettings,
    successMsg?: string,
  ) => {
    setSaving(true);
    try {
      await onSaveConfig({
        ...config,
        translation: nextTranslation,
      });
      if (successMsg) onNotice(successMsg);
    } catch (err) {
      onNotice(null, `保存翻译配置失败：${parseAppError(err).message}`);
      throw err;
    } finally {
      setSaving(false);
    }
  };

  const patchRealtime = (patch: Partial<LlmProfileConfig>) => {
    setDraft((prev) => ({
      ...prev,
      realtime_model: { ...prev.realtime_model, ...patch },
    }));
  };

  const patchExplain = (patch: Partial<LlmProfileConfig>) => {
    setDraft((prev) => ({
      ...prev,
      explain_model: { ...prev.explain_model, ...patch },
    }));
  };

  const handleToggleEnabled = (enabled: boolean) => {
    const next = { ...draft, enabled };
    setDraft(next);
    void persistTranslation(next);
  };

  const handleTargetLangChange = (target_language: string) => {
    const next = { ...draft, target_language };
    setDraft(next);
    void persistTranslation(next);
  };

  const handleToggleExplainFollows = (explain_follows_realtime: boolean) => {
    const next = { ...draft, explain_follows_realtime };
    setDraft(next);
    void persistTranslation(next);
  };

  const applyPresetToRole = (role: TranslationRole, preset: LlmPreset) => {
    if (role === "realtime") {
      patchRealtime({
        name: `${preset.name} 实时翻译`,
        base_url: preset.base_url,
        model: preset.default_model,
        temperature: preset.recommended_temperature,
      });
    } else {
      patchExplain({
        name: `${preset.name} 语境解析`,
        base_url: preset.base_url,
        model: preset.default_model,
        temperature: Math.max(0.2, preset.recommended_temperature),
      });
    }
    onNotice(`已填充「${preset.name}」默认端点与模型，请填写 API Key（本地模型可留空）并保存`);
  };

  const applyPoolEndpointToRole = (
    role: TranslationRole,
    endpoint: LlmProviderEndpoint,
  ) => {
    if (role === "realtime") {
      patchRealtime({
        name: endpoint.name,
        base_url: endpoint.base_url,
        api_key: endpoint.api_key,
        model: endpoint.default_model,
      });
      onNotice(`已将端点「${endpoint.name}」填入全局实时翻译`);
    } else {
      setDraft((prev) => ({
        ...prev,
        explain_follows_realtime: false,
        explain_model: {
          ...prev.explain_model,
          name: endpoint.name,
          base_url: endpoint.base_url,
          api_key: endpoint.api_key,
          model: endpoint.default_model,
        },
      }));
      onNotice(`已将端点「${endpoint.name}」填入点词 AI 语境解析`);
    }
  };

  const handleTestRole = async (role: TranslationRole) => {
    if (isDirty) {
      await persistTranslation(draft);
    }

    if (!isTauriRuntime()) {
      setRoleTestResults((prev) => ({
        ...prev,
        [role]: {
          ok: true,
          provider: role,
          latency_ms: 185,
          message: "浏览器预览模式：已模拟连接测试通过",
        },
      }));
      return;
    }

    setTestingRole(role);
    try {
      const res = await ipc.translateTestProfile(role);
      setRoleTestResults((prev) => ({ ...prev, [role]: res }));
      if (res.ok) {
        onNotice(
          `${role === "realtime" ? "实时翻译" : "AI 语境解析"}连接正常（${res.latency_ms}ms）`,
        );
      } else {
        onNotice(null, `测试连接未通过：${res.message}`);
      }
    } catch (err) {
      const msg = parseAppError(err).message;
      setRoleTestResults((prev) => ({
        ...prev,
        [role]: { ok: false, provider: role, latency_ms: 0, message: msg },
      }));
      onNotice(null, `测试连接失败：${msg}`);
    } finally {
      setTestingRole(null);
    }
  };

  // --- Provider Pool CRUD ---
  const openNewProviderForm = () => {
    setShowPoolKey(false);
    setEditingProviderId("__new__");
    setProviderForm({
      id: "",
      name: "",
      base_url: "https://api.deepseek.com/v1",
      api_key: "",
      default_model: "deepseek-chat",
    });
  };

  const openEditProviderForm = (ep: LlmProviderEndpoint) => {
    setShowPoolKey(false);
    setEditingProviderId(ep.id);
    setProviderForm({ ...ep });
  };

  const handleSaveProviderForm = async () => {
    const name = providerForm.name.trim();
    const base_url = providerForm.base_url.trim();
    const default_model = providerForm.default_model.trim();
    if (!name || !base_url || !default_model) {
      onNotice(null, "请完整填写端点名称、Base URL 与默认模型名");
      return;
    }

    const isNew = editingProviderId === "__new__";
    const sanitized: LlmProviderEndpoint = {
      id: isNew ? slugifyProviderId(name) : providerForm.id,
      name,
      base_url,
      api_key: providerForm.api_key.trim(),
      default_model,
    };

    const nextProviders = isNew
      ? [...draft.providers, sanitized]
      : draft.providers.map((p) => (p.id === sanitized.id ? sanitized : p));

    const nextTranslation = { ...draft, providers: nextProviders };
    setDraft(nextTranslation);
    setEditingProviderId(null);
    await persistTranslation(
      nextTranslation,
      isNew
        ? `已将「${sanitized.name}」加入全局翻译端点池`
        : `已更新翻译端点「${sanitized.name}」`,
    );
  };

  const handleConfirmDeleteProvider = async () => {
    if (!deleteProviderTarget) return;
    const removedId = deleteProviderTarget.id;
    const removedName = deleteProviderTarget.name;
    const nextProviders = draft.providers.filter((p) => p.id !== removedId);
    const nextTranslation = { ...draft, providers: nextProviders };
    const nextPresets = config.scene_presets.map((preset) =>
      preset.translation_provider_override === removedId
        ? { ...preset, translation_provider_override: null }
        : preset,
    );

    setDeleteProviderTarget(null);
    setDraft(nextTranslation);
    setSaving(true);
    try {
      await onSaveConfig({
        ...config,
        translation: nextTranslation,
        scene_presets: nextPresets,
      });
      onNotice(`已删除端点「${removedName}」`);
    } catch (err) {
      onNotice(null, `删除端点失败：${parseAppError(err).message}`);
    } finally {
      setSaving(false);
    }
  };

  const handleTestProviderEndpoint = async (endpoint: LlmProviderEndpoint) => {
    if (!onTestProviderEndpoint) {
      onNotice(
        `当前版本尚未启用独立端点测试命令，可点击「填入实时翻译」后使用实时翻译测试连接验证「${endpoint.name}」`,
      );
      return;
    }
    setTestingProviderId(endpoint.id);
    try {
      const res = await onTestProviderEndpoint(endpoint);
      setProviderTestResults((prev) => ({ ...prev, [endpoint.id]: res }));
      if (res.ok) {
        onNotice(`端点「${endpoint.name}」连通（${res.latency_ms}ms）`);
      } else {
        onNotice(null, `端点「${endpoint.name}」未连通：${res.message}`);
      }
    } catch (err) {
      const msg = parseAppError(err).message;
      setProviderTestResults((prev) => ({
        ...prev,
        [endpoint.id]: {
          ok: false,
          provider: endpoint.name,
          latency_ms: 0,
          message: msg,
        },
      }));
      onNotice(null, `测试端点失败：${msg}`);
    } finally {
      setTestingProviderId(null);
    }
  };

  const referencedPresetCount = (providerId: string) =>
    config.scene_presets.filter(
      (p) => p.translation_provider_override === providerId,
    ).length;

  const insertPlaceholder = (role: TranslationRole, token: string) => {
    if (role === "realtime") {
      const cur = draft.realtime_model.system_prompt;
      patchRealtime({
        system_prompt: cur ? `${cur}${cur.endsWith(" ") ? "" : " "}${token}` : token,
      });
    } else {
      const cur = draft.explain_model.system_prompt;
      patchExplain({
        system_prompt: cur ? `${cur}${cur.endsWith(" ") ? "" : " "}${token}` : token,
      });
    }
  };

  const activeAdvancedModel =
    advancedRoleTab === "realtime" ? draft.realtime_model : draft.explain_model;
  const patchAdvancedModel =
    advancedRoleTab === "realtime" ? patchRealtime : patchExplain;

  return (
    <div className="flex flex-col gap-5">
      {/* Top Global Switch & Target Language + Unsaved Bar */}
      <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-4 py-3.5">
        <div className="flex flex-wrap items-center justify-between gap-3">
          <Switch
            checked={draft.enabled}
            onChange={handleToggleEnabled}
            label="启用实时双语翻译"
            description="关闭后仅显示原文字幕，仍可随时点击词条使用离线词典与 AI 语境解析"
          />

          <div className="flex items-center gap-2.5">
            <div className="w-[170px]">
              <Select
                aria-label="默认目标翻译语言"
                value={draft.target_language}
                onChange={(e) => handleTargetLangChange(e.target.value)}
                options={[...TARGET_LANGUAGE_OPTIONS]}
              />
            </div>

            {isDirty && (
              <Button
                size="md"
                variant="primary"
                loading={saving}
                leftIcon={<Save className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() =>
                  void persistTranslation(draft, "已保存翻译与 AI 语境解析配置")
                }
              >
                保存更改
              </Button>
            )}
          </div>
        </div>
      </section>

      {/* Global Translation Provider Pool */}
      <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-4 py-3">
          <div>
            <div className="flex items-center gap-2">
              <h2 className="text-sm font-semibold text-[var(--text-primary)]">
                全局翻译服务商 / 端点池
              </h2>
              <Badge tone="neutral">{draft.providers.length} 个端点</Badge>
            </div>
            <p className="mt-0.5 text-xs text-[var(--text-muted)]">
              集中维护多套命名端点与 API Key，供「预设与术语」按 ID 覆写引用（API Key 绝不在各场景间重复存储）。
            </p>
          </div>

          <Button
            size="sm"
            variant="secondary"
            leftIcon={<Plus className="h-3.5 w-3.5" strokeWidth={1.5} />}
            onClick={openNewProviderForm}
          >
            新增端点
          </Button>
        </div>

        {/* Inline Add/Edit Provider Form */}
        {editingProviderId !== null && (
          <div className="flex flex-col gap-3 border-b border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-4 py-3.5">
            <div className="flex items-center justify-between">
              <span className="text-xs font-semibold text-[var(--text-primary)]">
                {editingProviderId === "__new__"
                  ? "新增全局翻译端点"
                  : `编辑端点：${providerForm.name}`}
              </span>
              <button
                type="button"
                onClick={() => setEditingProviderId(null)}
                className="rounded p-0.5 text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                aria-label="关闭端点编辑器"
              >
                <X className="h-3.5 w-3.5" strokeWidth={1.5} />
              </button>
            </div>

            <LlmPresetQuickFill
              compact
              label="从预设快速填入端点"
              onSelectPreset={(preset) =>
                setProviderForm((prev) => ({
                  ...prev,
                  name: prev.name || preset.name,
                  base_url: preset.base_url,
                  default_model: preset.default_model,
                }))
              }
            />

            <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
              <Input
                label="端点展示名称"
                placeholder="例如：DeepSeek 官方 / 本地 SakuraLLM"
                value={providerForm.name}
                onChange={(e) =>
                  setProviderForm((prev) => ({ ...prev, name: e.target.value }))
                }
              />
              <Input
                label="默认模型名"
                placeholder="deepseek-chat / qwen2.5:7b"
                value={providerForm.default_model}
                onChange={(e) =>
                  setProviderForm((prev) => ({
                    ...prev,
                    default_model: e.target.value,
                  }))
                }
              />
              <Input
                label="OpenAI 兼容 Base URL"
                placeholder="https://api.deepseek.com/v1"
                value={providerForm.base_url}
                onChange={(e) =>
                  setProviderForm((prev) => ({
                    ...prev,
                    base_url: e.target.value,
                  }))
                }
              />
              <Input
                label="API Key（本地服务可留空）"
                type={showPoolKey ? "text" : "password"}
                placeholder="sk-..."
                value={providerForm.api_key}
                onChange={(e) =>
                  setProviderForm((prev) => ({
                    ...prev,
                    api_key: e.target.value,
                  }))
                }
                trailing={
                  <button
                    type="button"
                    onClick={() => setShowPoolKey((v) => !v)}
                    aria-label={showPoolKey ? "隐藏 API Key" : "显示 API Key"}
                    className="text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                  >
                    {showPoolKey ? (
                      <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
                    ) : (
                      <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
                    )}
                  </button>
                }
              />
            </div>

            <div className="flex items-center justify-end gap-2">
              <Button
                size="sm"
                variant="secondary"
                onClick={() => setEditingProviderId(null)}
              >
                取消
              </Button>
              <Button
                size="sm"
                variant="primary"
                loading={saving}
                onClick={() => void handleSaveProviderForm()}
              >
                保存端点
              </Button>
            </div>
          </div>
        )}

        {/* Provider List */}
        {draft.providers.length === 0 ? (
          <div className="p-4">
            <EmptyState
              icon={<Server className="h-4 w-4" strokeWidth={1.5} />}
              title="尚未保存共享翻译端点"
              description="添加常用云端或本地端点后，既可一键套用到下方双模型，也可在场景预设中按 ID 切换不同翻译服务。"
              action={
                <Button
                  size="sm"
                  variant="secondary"
                  leftIcon={<Plus className="h-3.5 w-3.5" strokeWidth={1.5} />}
                  onClick={openNewProviderForm}
                >
                  添加第一个端点
                </Button>
              }
            />
          </div>
        ) : (
          <div className="divide-y divide-[var(--border-subtle)]">
            {draft.providers.map((ep) => {
              const refCount = referencedPresetCount(ep.id);
              const testRes = providerTestResults[ep.id];
              return (
                <div
                  key={ep.id}
                  className="flex flex-wrap items-center justify-between gap-2.5 px-4 py-2.5"
                >
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="truncate text-[13px] font-medium text-[var(--text-primary)]">
                        {ep.name}
                      </span>
                      <Badge tone="neutral">{ep.default_model}</Badge>
                      {ep.api_key ? (
                        <Badge tone="live">已填 Key</Badge>
                      ) : (
                        <Badge tone="neutral">无 Key / 本地</Badge>
                      )}
                      {refCount > 0 && (
                        <Badge tone="accent">{refCount} 场景引用</Badge>
                      )}
                      {testRes && (
                        <Badge tone={testRes.ok ? "live" : "danger"}>
                          {testRes.ok
                            ? `连通 ${testRes.latency_ms}ms`
                            : "未连通"}
                        </Badge>
                      )}
                    </div>
                    <p className="kl-font-mono mt-0.5 truncate text-[11px] text-[var(--text-muted)]">
                      {ep.base_url} · ID: {ep.id}
                    </p>
                  </div>

                  <div className="flex flex-wrap items-center gap-1">
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => applyPoolEndpointToRole("realtime", ep)}
                    >
                      填入实时
                    </Button>
                    <Button
                      size="sm"
                      variant="ghost"
                      onClick={() => applyPoolEndpointToRole("explain", ep)}
                    >
                      填入解析
                    </Button>
                    <IconButton
                      size="sm"
                      subtle
                      aria-label={`测试端点 ${ep.name}`}
                      title="测试该端点连接"
                      disabled={testingProviderId === ep.id}
                      onClick={() => void handleTestProviderEndpoint(ep)}
                    >
                      <PlugZap className="h-3.5 w-3.5" strokeWidth={1.5} />
                    </IconButton>
                    <IconButton
                      size="sm"
                      subtle
                      aria-label={`编辑端点 ${ep.name}`}
                      title="编辑端点"
                      onClick={() => openEditProviderForm(ep)}
                    >
                      <Pencil className="h-3.5 w-3.5" strokeWidth={1.5} />
                    </IconButton>
                    <IconButton
                      size="sm"
                      subtle
                      aria-label={`删除端点 ${ep.name}`}
                      title="删除端点"
                      onClick={() => setDeleteProviderTarget(ep)}
                    >
                      <Trash2
                        className="h-3.5 w-3.5 text-[var(--status-danger)]"
                        strokeWidth={1.5}
                      />
                    </IconButton>
                  </div>
                </div>
              );
            })}
          </div>
        )}
      </section>

      {/* Role A: Global Realtime Translation Model */}
      <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-4 py-3">
          <div>
            <div className="flex items-center gap-2">
              <h2 className="text-sm font-semibold text-[var(--text-primary)]">
                角色 A · 全局默认实时翻译模型
              </h2>
              <Badge tone="accent">低延迟流式</Badge>
            </div>
            <p className="mt-0.5 text-xs text-[var(--text-muted)]">
              负责直播与视频实时逐句翻译，建议优先选用响应快的轻量模型（如 DeepSeek / GPT-4o-mini / 本地 Qwen 或 SakuraLLM）。
            </p>
          </div>
        </div>

        <div className="flex flex-col gap-4 px-4 py-4">
          <LlmPresetQuickFill
            compact
            onSelectPreset={(preset) => applyPresetToRole("realtime", preset)}
          />

          <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
            <Input
              label="API Base URL"
              value={draft.realtime_model.base_url}
              onChange={(e) => patchRealtime({ base_url: e.target.value })}
              placeholder="https://api.deepseek.com/v1"
            />
            <Input
              label="API Key（本地模型可留空）"
              type={showRealtimeKey ? "text" : "password"}
              value={draft.realtime_model.api_key}
              onChange={(e) => patchRealtime({ api_key: e.target.value })}
              placeholder="sk-..."
              trailing={
                <button
                  type="button"
                  aria-label={showRealtimeKey ? "隐藏 API Key" : "显示 API Key"}
                  onClick={() => setShowRealtimeKey((v) => !v)}
                  className="text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                >
                  {showRealtimeKey ? (
                    <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
                  ) : (
                    <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
                  )}
                </button>
              }
            />
            <Input
              label="模型名称"
              value={draft.realtime_model.model}
              onChange={(e) => patchRealtime({ model: e.target.value })}
              placeholder="deepseek-chat / gpt-4o-mini"
            />
          </div>

          <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-subtle)] pt-3">
            <div className="flex items-center gap-2">
              <Button
                size="sm"
                variant="primary"
                disabled={!isDirty}
                loading={saving}
                leftIcon={<Save className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() =>
                  void persistTranslation(draft, "已保存实时翻译模型配置")
                }
              >
                保存配置
              </Button>
              <Button
                size="sm"
                variant="secondary"
                loading={testingRole === "realtime"}
                leftIcon={<PlugZap className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() => void handleTestRole("realtime")}
              >
                测试实时翻译连接
              </Button>
            </div>

            {roleTestResults.realtime && (
              <Badge
                tone={roleTestResults.realtime.ok ? "live" : "danger"}
                icon={
                  roleTestResults.realtime.ok ? (
                    <CheckCircle2 className="h-3 w-3" strokeWidth={1.6} />
                  ) : (
                    <XCircle className="h-3 w-3" strokeWidth={1.6} />
                  )
                }
              >
                {roleTestResults.realtime.ok
                  ? `连通 · ${roleTestResults.realtime.latency_ms}ms`
                  : roleTestResults.realtime.message}
              </Badge>
            )}
          </div>
        </div>
      </section>

      {/* Role B: Word-Lookup AI Context Explain Model */}
      <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--border-subtle)] px-4 py-3">
          <div>
            <div className="flex items-center gap-2">
              <h2 className="text-sm font-semibold text-[var(--text-primary)]">
                角色 B · 点词 AI 语境解析模型
              </h2>
              <Badge tone="neutral">语法与语境拆解</Badge>
            </div>
            <p className="mt-0.5 text-xs text-[var(--text-muted)]">
              点击字幕词条时提供词义语境、活用形式与地道用法讲解，可复用实时翻译或独立配置更强模型。
            </p>
          </div>

          <Switch
            checked={draft.explain_follows_realtime}
            onChange={handleToggleExplainFollows}
            label="复用实时翻译连接"
          />
        </div>

        <div className="flex flex-col gap-4 px-4 py-4">
          {draft.explain_follows_realtime ? (
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-3.5 py-2.5 text-xs">
              <span className="text-[var(--text-secondary)]">
                当前自动跟随实时翻译端点：
                <span className="kl-font-mono ml-1 text-[var(--text-primary)]">
                  {draft.realtime_model.model || "未设置模型"} @{" "}
                  {draft.realtime_model.base_url || "未设置端点"}
                </span>
              </span>
              <Button
                size="sm"
                variant="secondary"
                loading={testingRole === "explain"}
                leftIcon={<PlugZap className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() => void handleTestRole("explain")}
              >
                测试语境解析连接
              </Button>
            </div>
          ) : (
            <>
              <LlmPresetQuickFill
                compact
                onSelectPreset={(preset) => applyPresetToRole("explain", preset)}
              />

              <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                <Input
                  label="API Base URL"
                  value={draft.explain_model.base_url}
                  onChange={(e) => patchExplain({ base_url: e.target.value })}
                  placeholder="https://api.openai.com/v1"
                />
                <Input
                  label="API Key（本地模型可留空）"
                  type={showExplainKey ? "text" : "password"}
                  value={draft.explain_model.api_key}
                  onChange={(e) => patchExplain({ api_key: e.target.value })}
                  placeholder="sk-..."
                  trailing={
                    <button
                      type="button"
                      aria-label={
                        showExplainKey ? "隐藏 API Key" : "显示 API Key"
                      }
                      onClick={() => setShowExplainKey((v) => !v)}
                      className="text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                    >
                      {showExplainKey ? (
                        <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
                      ) : (
                        <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
                      )}
                    </button>
                  }
                />
                <Input
                  label="模型名称"
                  value={draft.explain_model.model}
                  onChange={(e) => patchExplain({ model: e.target.value })}
                  placeholder="gpt-4o / deepseek-chat"
                />
              </div>

              <div className="flex flex-wrap items-center justify-between gap-2 border-t border-[var(--border-subtle)] pt-3">
                <div className="flex items-center gap-2">
                  <Button
                    size="sm"
                    variant="primary"
                    disabled={!isDirty}
                    loading={saving}
                    leftIcon={<Save className="h-3.5 w-3.5" strokeWidth={1.5} />}
                    onClick={() =>
                      void persistTranslation(draft, "已保存 AI 语境解析模型配置")
                    }
                  >
                    保存配置
                  </Button>
                  <Button
                    size="sm"
                    variant="secondary"
                    loading={testingRole === "explain"}
                    leftIcon={
                      <PlugZap className="h-3.5 w-3.5" strokeWidth={1.5} />
                    }
                    onClick={() => void handleTestRole("explain")}
                  >
                    测试语境解析连接
                  </Button>
                </div>

                {roleTestResults.explain && (
                  <Badge
                    tone={roleTestResults.explain.ok ? "live" : "danger"}
                    icon={
                      roleTestResults.explain.ok ? (
                        <CheckCircle2 className="h-3 w-3" strokeWidth={1.6} />
                      ) : (
                        <XCircle className="h-3 w-3" strokeWidth={1.6} />
                      )
                    }
                  >
                    {roleTestResults.explain.ok
                      ? `连通 · ${roleTestResults.explain.latency_ms}ms`
                      : roleTestResults.explain.message}
                  </Badge>
                )}
              </div>
            </>
          )}

          {draft.explain_follows_realtime && roleTestResults.explain && (
            <div className="flex justify-end">
              <Badge
                tone={roleTestResults.explain.ok ? "live" : "danger"}
                icon={
                  roleTestResults.explain.ok ? (
                    <CheckCircle2 className="h-3 w-3" strokeWidth={1.6} />
                  ) : (
                    <XCircle className="h-3 w-3" strokeWidth={1.6} />
                  )
                }
              >
                {roleTestResults.explain.ok
                  ? `连通 · ${roleTestResults.explain.latency_ms}ms`
                  : roleTestResults.explain.message}
              </Badge>
            </div>
          )}
        </div>
      </section>

      {/* Collapsible Advanced Inference Params & Prompt Templates */}
      <Collapsible
        title="高级推理参数与 Prompt 模板"
        subtitle="自定义系统提示词占位符、温度、上下文滑窗句数与超时"
        badge={
          <Badge tone={isDirty ? "warn" : "neutral"}>
            上下文 {draft.realtime_model.context_window_sentences} 句
          </Badge>
        }
        defaultOpen={false}
      >
        <div className="flex flex-col gap-4">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <SegmentedTabs<TranslationRole>
              aria-label="选择要编辑高级参数的模型角色"
              variant="control"
              value={advancedRoleTab}
              onChange={setAdvancedRoleTab}
              items={[
                { value: "realtime", label: "角色 A · 实时翻译参数" },
                { value: "explain", label: "角色 B · AI 语境解析参数" },
              ]}
            />

            <div className="flex flex-wrap items-center gap-1">
              <span className="text-[11px] text-[var(--text-muted)]">
                点击插入占位符：
              </span>
              {PROMPT_PLACEHOLDERS.map((item) => (
                <button
                  key={item.token}
                  type="button"
                  title={`插入 ${item.token}（${item.desc}）`}
                  onClick={() => insertPlaceholder(advancedRoleTab, item.token)}
                  className="kl-font-mono rounded-[6px] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[11px] text-[var(--accent-text)] transition-colors hover:border-[var(--accent-border)] cursor-pointer"
                >
                  {item.token}
                </button>
              ))}
            </div>
          </div>

          <div className="flex flex-col gap-1.5 text-xs">
            <span className="font-medium text-[var(--text-secondary)]">
              System Prompt 模板（留空使用内置专业提示词）
            </span>
            <textarea
              rows={4}
              value={activeAdvancedModel.system_prompt}
              onChange={(e) =>
                patchAdvancedModel({ system_prompt: e.target.value })
              }
              placeholder="留空即使用内置默认模板；自定义时可包含 {{target_lang}}、{{glossary}}、{{context}}。"
              className="w-full resize-y rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-window)] px-3 py-2 text-xs leading-relaxed text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:border-[var(--accent-border)] focus:outline-none"
            />
          </div>

          <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 lg:grid-cols-5">
            <Input
              label="Temperature"
              type="number"
              min={0}
              max={2}
              step={0.05}
              value={activeAdvancedModel.temperature}
              onChange={(e) =>
                patchAdvancedModel({
                  temperature: Math.max(
                    0,
                    Math.min(2, Number(e.target.value) || 0),
                  ),
                })
              }
            />
            <Input
              label="Top-P（留空默认）"
              type="number"
              min={0.05}
              max={1}
              step={0.05}
              value={activeAdvancedModel.top_p ?? ""}
              onChange={(e) =>
                patchAdvancedModel({
                  top_p:
                    e.target.value.trim() === ""
                      ? null
                      : Math.max(0.05, Math.min(1, Number(e.target.value))),
                })
              }
            />
            <Input
              label="Max Tokens（留空默认）"
              type="number"
              min={32}
              max={4096}
              step={32}
              value={activeAdvancedModel.max_tokens ?? ""}
              onChange={(e) =>
                patchAdvancedModel({
                  max_tokens:
                    e.target.value.trim() === ""
                      ? null
                      : Math.max(32, Math.round(Number(e.target.value))),
                })
              }
            />
            <Input
              label="超时 timeout (ms)"
              type="number"
              min={3000}
              max={60000}
              step={1000}
              value={activeAdvancedModel.timeout_ms}
              onChange={(e) =>
                patchAdvancedModel({
                  timeout_ms: Math.max(3000, Number(e.target.value) || 15000),
                })
              }
            />
            <Input
              label="上下文滑窗句数 (0–10)"
              type="number"
              min={0}
              max={10}
              step={1}
              value={activeAdvancedModel.context_window_sentences}
              onChange={(e) =>
                patchAdvancedModel({
                  context_window_sentences: Math.max(
                    0,
                    Math.min(10, Math.round(Number(e.target.value) || 0)),
                  ),
                })
              }
            />
          </div>

          <div className="flex justify-end border-t border-[var(--border-subtle)] pt-3">
            <Button
              size="sm"
              variant="primary"
              disabled={!isDirty}
              loading={saving}
              leftIcon={<Save className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={() =>
                void persistTranslation(draft, "已保存高级推理参数与 Prompt 模板")
              }
            >
              保存高级参数
            </Button>
          </div>
        </div>
      </Collapsible>

      {/* Confirm Delete Provider Dialog */}
      <Dialog
        open={deleteProviderTarget !== null}
        onClose={() => setDeleteProviderTarget(null)}
        title="删除翻译服务商端点"
        description="删除后，引用该端点的场景预设将自动回退继承全局默认实时翻译模型。"
        footer={
          <>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => setDeleteProviderTarget(null)}
            >
              取消
            </Button>
            <Button
              size="sm"
              variant="danger"
              loading={saving}
              onClick={() => void handleConfirmDeleteProvider()}
            >
              确认删除
            </Button>
          </>
        }
      >
        <p className="leading-relaxed">
          确定从全局端点池移除{" "}
          <span className="font-semibold text-[var(--text-primary)]">
            {deleteProviderTarget?.name}
          </span>
          吗？
          {deleteProviderTarget &&
            referencedPresetCount(deleteProviderTarget.id) > 0 && (
              <span className="mt-1 block text-xs text-[var(--status-warn)]">
                当前有 {referencedPresetCount(deleteProviderTarget.id)}{" "}
                个场景预设引用了此端点，删除后会自动清除其覆写引用。
              </span>
            )}
        </p>
      </Dialog>
    </div>
  );
}
