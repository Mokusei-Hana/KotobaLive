import { useEffect, useMemo, useRef, useState } from "react";
import {
  BookMarked,
  Check,
  Copy,
  Plus,
  RotateCcw,
  Save,
  Trash2,
} from "lucide-react";
import {
  Badge,
  Button,
  Collapsible,
  Dialog,
  IconButton,
  Input,
  ScrollArea,
  SegmentedTabs,
  Select,
  Switch,
} from "@/design-system";
import type {
  AppConfig,
  AsrProviderKind,
  GlossaryProfile,
  ScenePreset,
  SubtitleDisplayMode,
} from "@/lib/ipc";
import {
  SCENE_ICON_OPTIONS,
  cloneScenePreset,
  getBuiltinPresetDefault,
  getScenePresetIcon,
} from "../layout";

export interface ScenePresetsViewProps {
  config: AppConfig;
  glossaryProfiles: GlossaryProfile[];
  onUpsertScenePreset: (
    preset: ScenePreset,
    activate: boolean,
  ) => Promise<AppConfig>;
  onDeleteScenePreset: (id: string) => Promise<AppConfig>;
  onApplyPreset: (preset: ScenePreset, configBase?: AppConfig) => Promise<void>;
  onOpenGlossaryProfile: (profileId: string | null) => void;
  onNotice: (status: string | null, error?: string | null) => void;
}

const AUDIO_MODE_OPTIONS = [
  { value: "", label: "沿用当前音源（不强制切换）" },
  { value: "process", label: "指定应用（进程回环）" },
  { value: "system", label: "整机系统音频（Loopback）" },
  { value: "microphone", label: "麦克风输入" },
];

const ASR_OVERRIDE_OPTIONS = [
  { value: "", label: "继承全局默认" },
  { value: "local_whisper", label: "本地 Whisper" },
  { value: "deepgram", label: "Deepgram Nova-3（云端流式）" },
  { value: "openai_compat", label: "OpenAI 兼容转录接口" },
];

const SOURCE_LANG_OPTIONS = [
  { value: "", label: "继承全局默认" },
  { value: "ja", label: "日语 (ja)" },
  { value: "en", label: "英语 (en)" },
  { value: "zh", label: "中文 (zh)" },
  { value: "ko", label: "韩语 (ko)" },
  { value: "auto", label: "自动检测 (auto)" },
];

const TARGET_LANG_OPTIONS = [
  { value: "", label: "继承全局默认" },
  { value: "zh-CN", label: "简体中文 (zh-CN)" },
  { value: "zh-TW", label: "繁体中文 (zh-TW)" },
  { value: "en", label: "英语 (en)" },
  { value: "ja", label: "日语 (ja)" },
];

function countActiveOverrides(preset: ScenePreset): number {
  let count = 0;
  if (preset.asr_provider_override) count += 1;
  if (preset.source_language_override) count += 1;
  if (preset.target_language_override) count += 1;
  if (preset.translation_provider_override) count += 1;
  if (preset.translation_model_override) count += 1;
  if (preset.system_prompt_override) count += 1;
  return count;
}

function normalizeNullableString(value: string): string | null {
  const trimmed = value.trim();
  return trimmed.length > 0 ? trimmed : null;
}

export function ScenePresetsView({
  config,
  glossaryProfiles,
  onUpsertScenePreset,
  onDeleteScenePreset,
  onApplyPreset,
  onOpenGlossaryProfile,
  onNotice,
}: ScenePresetsViewProps) {
  const [selectedId, setSelectedId] = useState<string>(
    config.active_scene_preset_id || config.scene_presets[0]?.id || "idol_live",
  );
  const [draft, setDraft] = useState<ScenePreset | null>(null);
  const [saving, setSaving] = useState(false);
  const [deleteDialogOpen, setDeleteDialogOpen] = useState(false);
  const [externalConflict, setExternalConflict] = useState(false);

  const persistedSelected = useMemo(
    () =>
      config.scene_presets.find((p) => p.id === selectedId) ??
      config.scene_presets[0] ??
      null,
    [config.scene_presets, selectedId],
  );

  const persistedFingerprint = useMemo(
    () => (persistedSelected ? JSON.stringify(persistedSelected) : ""),
    [persistedSelected],
  );

  const lastSyncedIdRef = useRef<string | null>(null);
  const lastSyncedFingerprintRef = useRef<string>("");

  const isDirty = useMemo(() => {
    if (!draft || !persistedSelected) return false;
    return JSON.stringify(draft) !== persistedFingerprint;
  }, [draft, persistedFingerprint, persistedSelected]);

  const isDirtyRef = useRef(isDirty);
  isDirtyRef.current = isDirty;

  // Sync draft only when switching presets OR when the selected preset's persisted content
  // actually changed externally while clean (unrelated `config:updated` events never wipe edits).
  useEffect(() => {
    if (!persistedSelected) {
      lastSyncedIdRef.current = null;
      lastSyncedFingerprintRef.current = "";
      setExternalConflict(false);
      setDraft(null);
      return;
    }

    if (persistedSelected.id !== selectedId) {
      setSelectedId(persistedSelected.id);
    }

    const switchingPreset = lastSyncedIdRef.current !== persistedSelected.id;
    const contentChanged =
      persistedFingerprint !== lastSyncedFingerprintRef.current;

    if (switchingPreset) {
      lastSyncedIdRef.current = persistedSelected.id;
      lastSyncedFingerprintRef.current = persistedFingerprint;
      setExternalConflict(false);
      setDraft(cloneScenePreset(persistedSelected));
      return;
    }

    if (contentChanged) {
      if (!isDirtyRef.current) {
        lastSyncedFingerprintRef.current = persistedFingerprint;
        setExternalConflict(false);
        setDraft(cloneScenePreset(persistedSelected));
      } else {
        setExternalConflict(true);
      }
    }
  }, [persistedFingerprint, persistedSelected, selectedId]);

  const syncDraftFromPersisted = () => {
    if (!persistedSelected) return;
    lastSyncedIdRef.current = persistedSelected.id;
    lastSyncedFingerprintRef.current = persistedFingerprint;
    setExternalConflict(false);
    setDraft(cloneScenePreset(persistedSelected));
  };

  const isActivePreset = draft?.id === config.active_scene_preset_id;

  const overrideCount = draft ? countActiveOverrides(draft) : 0;

  const translationProviderOptions = useMemo(() => {
    const base = [
      {
        value: "",
        label: `继承全局默认（${config.translation.realtime_model.name || config.translation.realtime_model.model}）`,
      },
      ...config.translation.providers.map((ep) => ({
        value: ep.id,
        label: `${ep.name} · ${ep.default_model}`,
      })),
    ];
    if (
      draft?.translation_provider_override &&
      !config.translation.providers.some(
        (ep) => ep.id === draft.translation_provider_override,
      )
    ) {
      base.push({
        value: draft.translation_provider_override,
        label: `已失效端点（${draft.translation_provider_override}）`,
      });
    }
    return base;
  }, [
    config.translation.providers,
    config.translation.realtime_model.model,
    config.translation.realtime_model.name,
    draft?.translation_provider_override,
  ]);

  const glossaryOptions = useMemo(() => {
    const opts = [
      { value: "", label: "不绑定术语表（仅使用默认识别与翻译）" },
      ...glossaryProfiles.map((profile) => ({
        value: profile.id,
        label: profile.is_active ? `${profile.name}（当前活跃）` : profile.name,
      })),
    ];
    if (
      draft?.glossary_profile_id &&
      !glossaryProfiles.some((g) => g.id === draft.glossary_profile_id)
    ) {
      opts.push({
        value: draft.glossary_profile_id,
        label: `未找到术语表 (${draft.glossary_profile_id.slice(0, 8)})`,
      });
    }
    return opts;
  }, [draft?.glossary_profile_id, glossaryProfiles]);

  const patchDraft = (patch: Partial<ScenePreset>) => {
    setDraft((prev) => (prev ? { ...prev, ...patch } : prev));
  };

  const handleSave = async (activateAfterSave = false) => {
    if (!draft) return;
    const trimmedName = draft.name.trim();
    if (!trimmedName) {
      onNotice(null, "场景预设名称不能为空");
      return;
    }

    const sanitized: ScenePreset = {
      ...draft,
      name: trimmedName,
      preferred_audio_mode: draft.preferred_audio_mode || null,
      glossary_profile_id: draft.glossary_profile_id || null,
      translation_model_override: normalizeNullableString(
        draft.translation_model_override ?? "",
      ),
      system_prompt_override: normalizeNullableString(
        draft.system_prompt_override ?? "",
      ),
    };

    setSaving(true);
    try {
      if (activateAfterSave || sanitized.id === config.active_scene_preset_id) {
        await onApplyPreset(sanitized);
      } else {
        await onUpsertScenePreset(sanitized, false);
        onNotice(`已保存场景预设「${sanitized.name}」`);
      }
      lastSyncedIdRef.current = sanitized.id;
      lastSyncedFingerprintRef.current = JSON.stringify(sanitized);
      setExternalConflict(false);
      setDraft(cloneScenePreset(sanitized));
    } catch {
      // Failure notice already surfaced; preserve draft so user does not lose edits.
    } finally {
      setSaving(false);
    }
  };

  const handleCreateCustom = async () => {
    const newId = `custom_${Date.now()}`;
    const newPreset: ScenePreset = {
      id: newId,
      name: `自定义场景 ${config.scene_presets.filter((p) => !p.is_builtin).length + 1}`,
      icon: "star",
      is_builtin: false,
      preferred_audio_mode: "process",
      glossary_profile_id: null,
      display_mode: "bilingual",
      show_furigana: true,
      translation_enabled: true,
      overlay_opacity: 0.84,
      overlay_max_lines: 2,
      overlay_font_size: 24,
      lock_click_through_on_start: false,
      asr_provider_override: null,
      source_language_override: null,
      target_language_override: null,
      translation_provider_override: null,
      translation_model_override: null,
      system_prompt_override: null,
    };

    setSaving(true);
    try {
      await onUpsertScenePreset(newPreset, false);
      setSelectedId(newId);
      onNotice(`已新建场景预设「${newPreset.name}」`);
    } catch {
      // Error surfaced via store notice.
    } finally {
      setSaving(false);
    }
  };

  const handleDuplicate = async (source: ScenePreset) => {
    const newId = `custom_${Date.now()}`;
    const duplicated: ScenePreset = {
      ...cloneScenePreset(source),
      id: newId,
      name: `${source.name} 副本`,
      is_builtin: false,
    };

    setSaving(true);
    try {
      await onUpsertScenePreset(duplicated, false);
      setSelectedId(newId);
      onNotice(`已复制场景预设「${duplicated.name}」`);
    } catch {
      // Error surfaced via store notice.
    } finally {
      setSaving(false);
    }
  };

  const handleRestoreBuiltinDefault = async () => {
    if (!draft || !draft.is_builtin) return;
    const restored = getBuiltinPresetDefault(draft.id);
    if (!restored) return;

    setSaving(true);
    try {
      if (restored.id === config.active_scene_preset_id) {
        await onApplyPreset(restored);
      } else {
        await onUpsertScenePreset(restored, false);
      }
      lastSyncedIdRef.current = restored.id;
      lastSyncedFingerprintRef.current = JSON.stringify(restored);
      setExternalConflict(false);
      setDraft(restored);
      onNotice(`已将「${restored.name}」恢复为内置默认参数`);
    } catch {
      // Error surfaced via store notice; preserve draft.
    } finally {
      setSaving(false);
    }
  };

  const handleConfirmDelete = async () => {
    if (!draft || draft.is_builtin) return;
    const deletedId = draft.id;
    const deletedName = draft.name;
    const wasActive = config.active_scene_preset_id === deletedId;
    setDeleteDialogOpen(false);

    setSaving(true);
    try {
      const updated = await onDeleteScenePreset(deletedId);
      const nextFallback =
        updated.scene_presets.find(
          (p) => p.id === updated.active_scene_preset_id,
        ) ?? updated.scene_presets[0];
      if (wasActive && nextFallback) {
        await onApplyPreset(nextFallback);
      }
      if (nextFallback) {
        setSelectedId(nextFallback.id);
      }
      onNotice(`已删除自定义场景「${deletedName}」`);
    } catch {
      // Error surfaced via store notice.
    } finally {
      setSaving(false);
    }
  };

  if (!draft) {
    return null;
  }

  return (
    <div className="grid min-h-0 flex-1 grid-cols-1 gap-4 overflow-hidden md:grid-cols-[240px_minmax(0,1fr)]">
      {/* Left: Flat Preset Selector List */}
      <div className="flex min-h-0 flex-col rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="flex items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-3.5 py-2.5">
          <span className="text-xs font-semibold text-[var(--text-primary)]">
            全部场景预设
          </span>
          <Button
            size="sm"
            variant="secondary"
            leftIcon={<Plus className="h-3.5 w-3.5" strokeWidth={1.6} />}
            loading={saving}
            onClick={() => void handleCreateCustom()}
          >
            新建
          </Button>
        </div>

        <ScrollArea className="flex-1 p-2">
          <div className="flex flex-col gap-1">
            {config.scene_presets.map((preset) => {
              const Icon = getScenePresetIcon(preset.icon);
              const isSelected = preset.id === draft.id;
              const isActive = preset.id === config.active_scene_preset_id;
              const overrides = countActiveOverrides(preset);
              const linkedGlossary = preset.glossary_profile_id
                ? glossaryProfiles.find(
                    (g) => g.id === preset.glossary_profile_id,
                  )
                : null;

              return (
                <button
                  key={preset.id}
                  type="button"
                  onClick={() => setSelectedId(preset.id)}
                  className={`flex w-full items-start gap-2.5 rounded-[var(--radius-control)] border px-2.5 py-2 text-left transition-[background-color,border-color] duration-[130ms] cursor-pointer ${
                    isSelected
                      ? "border-[var(--accent-border)] bg-[var(--accent-soft)]"
                      : "border-transparent hover:bg-[var(--bg-subtle)]"
                  }`}
                >
                  <span
                    className={`mt-0.5 flex h-6 w-6 shrink-0 items-center justify-center rounded-[7px] ${
                      isSelected
                        ? "bg-[var(--accent-solid)] text-[var(--accent-on-solid)]"
                        : "bg-[var(--bg-subtle)] text-[var(--text-secondary)]"
                    }`}
                  >
                    <Icon className="h-3.5 w-3.5" strokeWidth={1.5} />
                  </span>

                  <div className="min-w-0 flex-1">
                    <div className="flex items-center justify-between gap-1.5">
                      <span
                        className={`truncate text-[13px] font-medium ${
                          isSelected
                            ? "text-[var(--accent-text)]"
                            : "text-[var(--text-primary)]"
                        }`}
                      >
                        {preset.name}
                      </span>
                      {isActive && (
                        <Badge
                          tone="live"
                          className="!px-1.5 !py-[1px] !text-[10px]"
                        >
                          活跃
                        </Badge>
                      )}
                    </div>

                    <div className="mt-0.5 flex flex-wrap items-center gap-1.5 text-[11px] text-[var(--text-muted)]">
                      <span>{preset.is_builtin ? "内置" : "自定义"}</span>
                      {linkedGlossary && (
                        <span className="truncate">
                          · {linkedGlossary.name}
                        </span>
                      )}
                      {overrides > 0 && (
                        <span className="kl-tabular text-[var(--accent-text)]">
                          · {overrides} 覆写
                        </span>
                      )}
                    </div>
                  </div>
                </button>
              );
            })}
          </div>
        </ScrollArea>
      </div>

      {/* Right: Selected Preset Editor */}
      <div className="flex min-h-0 flex-col overflow-hidden rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        {/* Editor Header */}
        <div className="flex flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-4 py-3">
          <div className="flex min-w-0 items-center gap-2">
            <h2 className="truncate text-sm font-semibold text-[var(--text-primary)]">
              {draft.name || "未命名场景"}
            </h2>
            <Badge tone={draft.is_builtin ? "neutral" : "accent"}>
              {draft.is_builtin ? "内置预设" : "自定义预设"}
            </Badge>
            {isActivePreset && <Badge tone="live">当前生效</Badge>}
            {isDirty && <Badge tone="warn">未保存</Badge>}
            {externalConflict && (
              <button
                type="button"
                onClick={syncDraftFromPersisted}
                className="inline-flex items-center rounded-full border border-[var(--status-warn)]/40 bg-[var(--status-warn-bg)] px-2 py-0.5 text-[11px] font-medium text-[var(--status-warn-text)] hover:opacity-90 cursor-pointer"
                title="点击放弃当前草稿并同步外部最新保存的参数"
              >
                外部已更新 · 同步最新
              </button>
            )}
          </div>

          <div className="flex flex-wrap items-center gap-1.5">
            {!isActivePreset && (
              <Button
                size="sm"
                variant="primary"
                loading={saving}
                leftIcon={<Check className="h-3.5 w-3.5" strokeWidth={1.7} />}
                onClick={() => void handleSave(true)}
              >
                {isDirty ? "保存并设为活跃" : "设为活跃"}
              </Button>
            )}

            <Button
              size="sm"
              variant={isActivePreset && isDirty ? "primary" : "secondary"}
              disabled={!isDirty}
              loading={saving}
              leftIcon={<Save className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={() => void handleSave(false)}
            >
              保存修改
            </Button>

            <IconButton
              size="sm"
              subtle
              aria-label="复制该场景预设"
              title="复制为新预设"
              onClick={() => void handleDuplicate(draft)}
            >
              <Copy className="h-3.5 w-3.5" strokeWidth={1.5} />
            </IconButton>

            {draft.is_builtin ? (
              <Button
                size="sm"
                variant="ghost"
                leftIcon={
                  <RotateCcw className="h-3.5 w-3.5" strokeWidth={1.5} />
                }
                onClick={() => void handleRestoreBuiltinDefault()}
              >
                恢复默认
              </Button>
            ) : (
              <IconButton
                size="sm"
                subtle
                aria-label="删除该自定义场景预设"
                title="删除预设"
                onClick={() => setDeleteDialogOpen(true)}
              >
                <Trash2
                  className="h-3.5 w-3.5 text-[var(--status-danger)]"
                  strokeWidth={1.5}
                />
              </IconButton>
            )}
          </div>
        </div>

        {/* Editor Scrollable Body */}
        <ScrollArea className="flex-1 p-4">
          <div className="flex flex-col gap-5">
            {/* Identity: Name + Icon */}
            <div className="grid grid-cols-1 gap-3 sm:grid-cols-[minmax(0,1fr)_auto]">
              <Input
                label="场景名称"
                value={draft.name}
                onChange={(e) => patchDraft({ name: e.target.value })}
                placeholder="例如：地下偶像直播 / 深夜杂谈"
              />
              <div className="flex flex-col gap-1.5 text-xs">
                <span className="font-medium text-[var(--text-secondary)]">
                  场景图标
                </span>
                <div className="flex flex-wrap items-center gap-1">
                  {SCENE_ICON_OPTIONS.map(({ id, label, Icon }) => {
                    const selected = draft.icon === id;
                    return (
                      <IconButton
                        key={id}
                        size="sm"
                        subtle
                        active={selected}
                        aria-label={`选择图标：${label}`}
                        title={label}
                        onClick={() => patchDraft({ icon: id })}
                      >
                        <Icon className="h-3.5 w-3.5" strokeWidth={1.5} />
                      </IconButton>
                    );
                  })}
                </div>
              </div>
            </div>

            {/* Common Settings Upfront */}
            <div className="flex flex-col gap-4 border-t border-[var(--border-subtle)] pt-4">
              <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                <Select
                  label="音源类型偏好"
                  value={draft.preferred_audio_mode ?? ""}
                  onChange={(e) =>
                    patchDraft({
                      preferred_audio_mode: e.target.value || null,
                    })
                  }
                  options={AUDIO_MODE_OPTIONS}
                />

                <div className="flex flex-col gap-1.5">
                  <div className="flex items-end gap-1.5">
                    <div className="min-w-0 flex-1">
                      <Select
                        label="关联自定义术语表（仅引用 ID，不复制数据）"
                        value={draft.glossary_profile_id ?? ""}
                        onChange={(e) =>
                          patchDraft({
                            glossary_profile_id: e.target.value || null,
                          })
                        }
                        options={glossaryOptions}
                      />
                    </div>
                    <IconButton
                      size="md"
                      subtle
                      aria-label="前往管理关联术语库"
                      title="前往自定义术语库"
                      onClick={() =>
                        onOpenGlossaryProfile(draft.glossary_profile_id)
                      }
                    >
                      <BookMarked className="h-3.5 w-3.5" strokeWidth={1.5} />
                    </IconButton>
                  </div>
                </div>
              </div>

              {/* Display Mode SSOT + Switches */}
              <div className="flex flex-wrap items-center justify-between gap-3">
                <div className="flex flex-col gap-1.5">
                  <span className="text-xs font-medium text-[var(--text-secondary)]">
                    字幕显示方式（悬浮窗与主控台联动）
                  </span>
                  <SegmentedTabs<SubtitleDisplayMode>
                    aria-label="场景字幕显示模式"
                    variant="control"
                    value={draft.display_mode}
                    onChange={(display_mode) => patchDraft({ display_mode })}
                    items={[
                      { value: "bilingual", label: "双语对照" },
                      { value: "original_only", label: "仅日语原文" },
                      { value: "translated_only", label: "仅中文译文" },
                    ]}
                  />
                </div>

                <div className="flex flex-wrap items-center gap-4">
                  <Switch
                    checked={draft.show_furigana}
                    onChange={(show_furigana) => patchDraft({ show_furigana })}
                    label="汉字假名"
                  />
                  <Switch
                    checked={draft.translation_enabled}
                    onChange={(translation_enabled) =>
                      patchDraft({ translation_enabled })
                    }
                    label="启用实时翻译"
                  />
                </div>
              </div>

              {/* Overlay Appearance Sliders */}
              <div className="grid grid-cols-1 gap-3 border-t border-[var(--border-subtle)] pt-3.5 sm:grid-cols-3">
                <label className="flex flex-col gap-1.5 text-xs">
                  <span className="kl-tabular flex items-center justify-between text-[var(--text-secondary)]">
                    <span>悬浮窗字号</span>
                    <span className="kl-font-mono text-[var(--text-primary)]">
                      {draft.overlay_font_size}px
                    </span>
                  </span>
                  <input
                    type="range"
                    min={16}
                    max={40}
                    step={1}
                    value={draft.overlay_font_size}
                    onChange={(e) =>
                      patchDraft({ overlay_font_size: Number(e.target.value) })
                    }
                    className="accent-[var(--accent-solid)]"
                  />
                </label>

                <label className="flex flex-col gap-1.5 text-xs">
                  <span className="kl-tabular flex items-center justify-between text-[var(--text-secondary)]">
                    <span>背景不透明度</span>
                    <span className="kl-font-mono text-[var(--text-primary)]">
                      {Math.round(draft.overlay_opacity * 100)}%
                    </span>
                  </span>
                  <input
                    type="range"
                    min={0}
                    max={100}
                    step={2}
                    value={Math.round(draft.overlay_opacity * 100)}
                    onChange={(e) =>
                      patchDraft({
                        overlay_opacity: Number(e.target.value) / 100,
                      })
                    }
                    className="accent-[var(--accent-solid)]"
                  />
                </label>

                <Select
                  label="悬浮窗最大行数"
                  value={String(draft.overlay_max_lines)}
                  onChange={(e) =>
                    patchDraft({ overlay_max_lines: Number(e.target.value) })
                  }
                  options={[
                    { value: "1", label: "1 行（专注防遮挡）" },
                    { value: "2", label: "2 行（默认平衡）" },
                    { value: "3", label: "3 行（学习对照）" },
                  ]}
                />
              </div>

              <div>
                <Switch
                  checked={draft.lock_click_through_on_start}
                  onChange={(lock_click_through_on_start) =>
                    patchDraft({ lock_click_through_on_start })
                  }
                  label="启动捕获时自动锁定悬浮窗全穿透"
                  description="适合专注观看或全屏无边框游戏，避免鼠标误触字幕条（可用全局热键随时解锁）"
                />
              </div>
            </div>

            {/* Advanced Overrides — Collapsed by Default */}
            <Collapsible
              title="进阶覆盖（可选 Override）"
              subtitle="未设置项将自动继承全局默认配置"
              badge={
                <Badge tone={overrideCount > 0 ? "accent" : "neutral"}>
                  {overrideCount > 0
                    ? `${overrideCount} 项已覆写`
                    : "全部继承全局"}
                </Badge>
              }
              defaultOpen={false}
            >
              <div className="flex flex-col gap-4">
                <div className="grid grid-cols-1 gap-3 sm:grid-cols-3">
                  <Select
                    label="识别引擎覆盖"
                    value={draft.asr_provider_override ?? ""}
                    onChange={(e) =>
                      patchDraft({
                        asr_provider_override:
                          (e.target.value as AsrProviderKind) || null,
                      })
                    }
                    options={ASR_OVERRIDE_OPTIONS}
                  />

                  <Select
                    label="源语言覆盖"
                    value={draft.source_language_override ?? ""}
                    onChange={(e) =>
                      patchDraft({
                        source_language_override: e.target.value || null,
                      })
                    }
                    options={SOURCE_LANG_OPTIONS}
                  />

                  <Select
                    label="目标翻译语言覆盖"
                    value={draft.target_language_override ?? ""}
                    onChange={(e) =>
                      patchDraft({
                        target_language_override: e.target.value || null,
                      })
                    }
                    options={TARGET_LANG_OPTIONS}
                  />
                </div>

                <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
                  <div className="flex flex-col gap-1">
                    <Select
                      label="翻译服务商 / 端点覆盖"
                      value={draft.translation_provider_override ?? ""}
                      onChange={(e) =>
                        patchDraft({
                          translation_provider_override:
                            e.target.value || null,
                        })
                      }
                      options={translationProviderOptions}
                    />
                    <span className="text-[11px] text-[var(--text-muted)]">
                      API Key 与服务端点统一在「设置 → 翻译与 AI 解析」全局管理，不随场景重复保存。
                    </span>
                  </div>

                  <Input
                    label="翻译模型名覆盖"
                    value={draft.translation_model_override ?? ""}
                    onChange={(e) =>
                      patchDraft({
                        translation_model_override: e.target.value || null,
                      })
                    }
                    placeholder={`继承全局默认（${config.translation.realtime_model.model || "未设置"}）`}
                  />
                </div>

                <div className="flex flex-col gap-1.5 text-xs">
                  <div className="flex items-center justify-between gap-2">
                    <span className="font-medium text-[var(--text-secondary)]">
                      场景专属翻译 System Prompt 覆盖
                    </span>
                    {draft.system_prompt_override && (
                      <button
                        type="button"
                        onClick={() =>
                          patchDraft({ system_prompt_override: null })
                        }
                        className="text-[11px] text-[var(--accent-text)] hover:underline cursor-pointer"
                      >
                        清空并继承全局默认
                      </button>
                    )}
                  </div>
                  <textarea
                    rows={4}
                    value={draft.system_prompt_override ?? ""}
                    onChange={(e) =>
                      patchDraft({
                        system_prompt_override: e.target.value || null,
                      })
                    }
                    placeholder="留空即继承全局默认 Prompt；支持 {{glossary}}、{{context}} 与 {{target_lang}} 占位符。"
                    className="w-full resize-y rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-window)] px-3 py-2 text-xs leading-relaxed text-[var(--text-primary)] placeholder:text-[var(--text-muted)] transition-[border-color] duration-[130ms] hover:border-[var(--border-strong)] focus:border-[var(--accent-border)] focus:outline-none"
                  />
                </div>
              </div>
            </Collapsible>
          </div>
        </ScrollArea>
      </div>

      {/* Confirm Delete Custom Preset Dialog */}
      <Dialog
        open={deleteDialogOpen}
        onClose={() => setDeleteDialogOpen(false)}
        title="删除自定义场景预设"
        description={`确定要删除场景预设「${draft.name}」吗？`}
        footer={
          <>
            <Button variant="ghost" onClick={() => setDeleteDialogOpen(false)}>
              取消
            </Button>
            <Button
              variant="danger"
              loading={saving}
              onClick={() => void handleConfirmDelete()}
            >
              确认删除
            </Button>
          </>
        }
      >
        <p className="text-xs leading-relaxed text-[var(--text-secondary)]">
          删除后不会影响所关联的术语库数据；若当前正启用该场景，将自动切回默认「偶像直播」预设。
        </p>
      </Dialog>
    </div>
  );
}
