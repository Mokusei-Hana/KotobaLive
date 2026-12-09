import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { CheckCircle2, Plug, RotateCw, Send } from "lucide-react";
import {
  Badge,
  Button,
  Dialog,
  Input,
  ScrollArea,
  Select,
  Switch,
} from "@/design-system";
import {
  type AnkiConnectInfo,
  type AnkiFieldMapping,
  type AnkiPushItemResult,
  type AnkiPushResult,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import {
  type StoredAnkiSettings,
  inferAnkiFieldMapping,
  isTauriRuntime,
  loadAnkiSettings,
  parseTagsInput,
  saveAnkiSettings,
} from "./reviewUtils";

export interface AnkiConnectDialogProps {
  open: boolean;
  targetVocabIds: string[];
  targetDescription: string;
  onClose: () => void;
  onPushed: () => Promise<void>;
  onNotice: (status: string | null, error?: string | null) => void;
}

const MAPPING_SLOTS: ReadonlyArray<{
  key: keyof AnkiFieldMapping;
  label: string;
}> = [
  { key: "word", label: "词典原型 (lemma)" },
  { key: "reading", label: "平假名读音" },
  { key: "pos", label: "词性" },
  { key: "meaning", label: "释义摘要" },
  { key: "ai_note", label: "AI / 个人笔记" },
  { key: "example_sentence", label: "日语原句" },
  { key: "example_translation", label: "例句译文" },
  { key: "audio", label: "原句音频 [sound]" },
];

function mergeRetryPushResults(
  previous: AnkiPushResult,
  retry: AnkiPushResult,
): AnkiPushResult {
  const retryById = new Map<string, AnkiPushItemResult>();
  for (const r of retry.results) {
    retryById.set(r.vocab_id, r);
  }
  const seen = new Set<string>();
  const mergedResults: AnkiPushItemResult[] = [];
  for (const prevItem of previous.results) {
    seen.add(prevItem.vocab_id);
    mergedResults.push(retryById.get(prevItem.vocab_id) ?? prevItem);
  }
  for (const retryItem of retry.results) {
    if (!seen.has(retryItem.vocab_id)) {
      mergedResults.push(retryItem);
    }
  }

  let pushed_count = 0;
  let skipped_count = 0;
  let failed_count = 0;
  for (const r of mergedResults) {
    if (r.error) {
      failed_count += 1;
    } else if (r.skipped) {
      skipped_count += 1;
    } else {
      pushed_count += 1;
    }
  }
  return {
    pushed_count,
    skipped_count,
    failed_count,
    results: mergedResults,
  };
}

export function AnkiConnectDialog({
  open,
  targetVocabIds,
  targetDescription,
  onClose,
  onPushed,
  onNotice,
}: AnkiConnectDialogProps) {
  const [settings, setSettings] = useState<StoredAnkiSettings>(() =>
    loadAnkiSettings(),
  );
  const [connInfo, setConnInfo] = useState<AnkiConnectInfo | null>(null);
  const [modelFields, setModelFields] = useState<string[]>([]);
  const [testing, setTesting] = useState(false);
  const [loadingFields, setLoadingFields] = useState(false);
  const [pushing, setPushing] = useState(false);
  const [connError, setConnError] = useState<string | null>(null);
  const [pushResult, setPushResult] = useState<AnkiPushResult | null>(null);

  const mountedRef = useRef(true);
  const openRef = useRef(open);
  openRef.current = open;
  const settingsRef = useRef(settings);
  settingsRef.current = settings;

  const connSeqRef = useRef(0);
  const fieldsSeqRef = useRef(0);
  const pushInstanceSeqRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      connSeqRef.current += 1;
      fieldsSeqRef.current += 1;
      pushInstanceSeqRef.current += 1;
    };
  }, []);

  const updateSettings = useCallback(
    (updater: (prev: StoredAnkiSettings) => StoredAnkiSettings) => {
      setSettings((prev) => {
        const next = updater(prev);
        settingsRef.current = next;
        saveAnkiSettings(next);
        return next;
      });
    },
    [],
  );

  const fetchModelFields = useCallback(
    async (endpoint: string, modelName: string, expectedConnSeq?: number) => {
      const seq = ++fieldsSeqRef.current;
      if (!modelName.trim() || !isTauriRuntime()) {
        setModelFields([]);
        setLoadingFields(false);
        return;
      }
      setLoadingFields(true);
      try {
        const fields = await ipc.ankiGetModelFields(modelName, endpoint);
        if (
          !mountedRef.current ||
          !openRef.current ||
          fieldsSeqRef.current !== seq ||
          (expectedConnSeq !== undefined && connSeqRef.current !== expectedConnSeq)
        ) {
          return;
        }
        setModelFields(fields);
        updateSettings((prev) => {
          if (prev.modelName !== modelName) return prev;
          const existing = prev.modelMappings?.[modelName];
          const nextMapping = inferAnkiFieldMapping(
            fields,
            existing ?? prev.fieldMapping,
            existing !== undefined,
          );
          return {
            ...prev,
            fieldMapping: nextMapping,
            modelMappings: {
              ...(prev.modelMappings ?? {}),
              [modelName]: nextMapping,
            },
          };
        });
      } catch (err) {
        if (
          !mountedRef.current ||
          !openRef.current ||
          fieldsSeqRef.current !== seq ||
          (expectedConnSeq !== undefined && connSeqRef.current !== expectedConnSeq)
        ) {
          return;
        }
        setModelFields([]);
        setConnError(parseAppError(err).message);
      } finally {
        if (mountedRef.current && fieldsSeqRef.current === seq) {
          setLoadingFields(false);
        }
      }
    },
    [updateSettings],
  );

  const handleTestConnection = useCallback(async () => {
    if (!isTauriRuntime()) {
      setConnError("浏览器预览模式无法直连本机 AnkiConnect。");
      return;
    }
    const seq = ++connSeqRef.current;
    fieldsSeqRef.current += 1;
    setLoadingFields(false);
    setTesting(true);
    setConnError(null);
    setPushResult(null);
    const endpointToTest = settingsRef.current.endpoint;
    try {
      const info = await ipc.ankiTestConnection(endpointToTest);
      if (
        !mountedRef.current ||
        !openRef.current ||
        connSeqRef.current !== seq
      ) {
        return;
      }
      setConnInfo(info);

      const latest = settingsRef.current;
      const nextDeck =
        latest.deckName && info.decks.includes(latest.deckName)
          ? latest.deckName
          : (info.decks[0] ?? "");
      const nextModel =
        latest.modelName && info.models.includes(latest.modelName)
          ? latest.modelName
          : (info.models[0] ?? "");

      updateSettings((prev) => ({
        ...prev,
        endpoint: info.endpoint,
        deckName: nextDeck,
        modelName: nextModel,
        fieldMapping:
          (nextModel ? prev.modelMappings?.[nextModel] : undefined) ??
          prev.fieldMapping,
      }));

      if (nextModel) {
        await fetchModelFields(info.endpoint, nextModel, seq);
      } else {
        setModelFields([]);
      }
    } catch (err) {
      if (
        !mountedRef.current ||
        !openRef.current ||
        connSeqRef.current !== seq
      ) {
        return;
      }
      setConnInfo(null);
      setModelFields([]);
      setConnError(parseAppError(err).message);
    } finally {
      if (mountedRef.current && connSeqRef.current === seq) {
        setTesting(false);
      }
    }
  }, [fetchModelFields, updateSettings]);

  useEffect(() => {
    pushInstanceSeqRef.current += 1;
    if (!open) {
      connSeqRef.current += 1;
      fieldsSeqRef.current += 1;
      setTesting(false);
      setLoadingFields(false);
      return;
    }
    setPushResult(null);
    setConnError(null);
    if (isTauriRuntime()) {
      if (!connInfo) {
        void handleTestConnection();
      } else if (settingsRef.current.modelName && modelFields.length === 0) {
        void fetchModelFields(
          settingsRef.current.endpoint,
          settingsRef.current.modelName,
        );
      }
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open]);

  // Clear previous push summary if target batch changes.
  useEffect(() => {
    setPushResult(null);
  }, [targetVocabIds]);

  const deckOptions = useMemo(() => {
    const names = connInfo?.decks ?? [];
    if (names.length === 0) {
      return settings.deckName
        ? [{ value: settings.deckName, label: settings.deckName }]
        : [{ value: "", label: "请先测试连接获取牌组" }];
    }
    return names.map((d) => ({ value: d, label: d }));
  }, [connInfo?.decks, settings.deckName]);

  const modelOptions = useMemo(() => {
    const names = connInfo?.models ?? [];
    if (names.length === 0) {
      return settings.modelName
        ? [{ value: settings.modelName, label: settings.modelName }]
        : [{ value: "", label: "请先测试连接获取模板" }];
    }
    return names.map((m) => ({ value: m, label: m }));
  }, [connInfo?.models, settings.modelName]);

  const fieldSelectOptions = useMemo(() => {
    const base = [{ value: "", label: "不映射" }];
    return [
      ...base,
      ...modelFields.map((f) => ({ value: f, label: f })),
    ];
  }, [modelFields]);

  const handleEndpointChange = (nextEndpoint: string) => {
    connSeqRef.current += 1;
    fieldsSeqRef.current += 1;
    setTesting(false);
    setLoadingFields(false);
    setConnInfo(null);
    setModelFields([]);
    setConnError(null);
    setPushResult(null);
    updateSettings((prev) => ({
      ...prev,
      endpoint: nextEndpoint,
    }));
  };

  const handleModelChange = (nextModel: string) => {
    fieldsSeqRef.current += 1;
    setModelFields([]);
    setConnError(null);
    setPushResult(null);
    updateSettings((prev) => ({
      ...prev,
      modelName: nextModel,
      fieldMapping: prev.modelMappings?.[nextModel] ?? prev.fieldMapping,
    }));
    void fetchModelFields(settingsRef.current.endpoint, nextModel);
  };

  const handleSlotChange = (key: keyof AnkiFieldMapping, value: string) => {
    updateSettings((prev) => {
      const nextMapping: AnkiFieldMapping = {
        ...prev.fieldMapping,
        [key]: value || null,
      };
      const nextModelMappings = prev.modelName
        ? { ...(prev.modelMappings ?? {}), [prev.modelName]: nextMapping }
        : prev.modelMappings;
      return {
        ...prev,
        fieldMapping: nextMapping,
        modelMappings: nextModelMappings,
      };
    });
  };

  const failedItems = useMemo(
    () => (pushResult?.results ?? []).filter((r) => Boolean(r.error)),
    [pushResult],
  );

  // Only retry failed items that did NOT already create a note in Anki.
  const retryFailedIds = useMemo(
    () =>
      failedItems
        .filter((r) => r.anki_note_id === null)
        .map((r) => r.vocab_id),
    [failedItems],
  );

  const hasPartialFailure =
    pushResult !== null &&
    retryFailedIds.length > 0 &&
    (pushResult.pushed_count > 0 || pushResult.skipped_count > 0);

  const handlePush = async (idsToPush: string[], isRetry: boolean) => {
    if (pushing || testing || loadingFields) return;
    if (!isTauriRuntime()) {
      onNotice(null, "浏览器预览模式无法推送至 Anki。");
      return;
    }
    if (idsToPush.length === 0) {
      onNotice(null, "当前没有可推送的生词条目。");
      return;
    }
    const current = settingsRef.current;
    if (!current.deckName.trim() || !current.modelName.trim()) {
      setConnError("请先测试连接并选择目标牌组与笔记模板。");
      return;
    }

    const instanceSeq = pushInstanceSeqRef.current;
    const prevResult = isRetry ? pushResult : null;
    setPushing(true);
    setConnError(null);
    if (!isRetry) {
      setPushResult(null);
    }
    try {
      const result = await ipc.ankiPushVocab(idsToPush, {
        endpoint: current.endpoint.trim() || "http://127.0.0.1:8765",
        deck_name: current.deckName.trim(),
        model_name: current.modelName.trim(),
        field_mapping: current.fieldMapping,
        extra_tags: parseTagsInput(current.extraTags),
        include_audio: current.includeAudio,
        allow_duplicate: current.allowDuplicate,
      });
      const finalResult = prevResult
        ? mergeRetryPushResults(prevResult, result)
        : result;
      if (mountedRef.current && pushInstanceSeqRef.current === instanceSeq) {
        setPushResult(finalResult);
      }
      await onPushed();
      onNotice(
        `Anki 推送完成：成功 ${finalResult.pushed_count} · 跳过 ${finalResult.skipped_count} · 失败 ${finalResult.failed_count}`,
        finalResult.failed_count > 0 && finalResult.pushed_count === 0
          ? "部分生词推送失败，请在弹窗查看详情。"
          : null,
      );
    } catch (err) {
      if (mountedRef.current && pushInstanceSeqRef.current === instanceSeq) {
        setConnError(parseAppError(err).message);
      }
    } finally {
      if (mountedRef.current && pushInstanceSeqRef.current === instanceSeq) {
        setPushing(false);
      }
    }
  };

  const busyConnection = testing || loadingFields;

  return (
    <Dialog
      open={open}
      onClose={() => !pushing && onClose()}
      title="推送至 AnkiConnect"
      description={`${targetDescription}（共 ${targetVocabIds.length} 条）`}
      footer={
        <>
          <Button variant="ghost" size="sm" onClick={onClose} disabled={pushing}>
            关闭
          </Button>
          {retryFailedIds.length > 0 ? (
            <Button
              variant="primary"
              size="sm"
              loading={pushing}
              disabled={busyConnection || pushing}
              leftIcon={<RotateCw className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={() => void handlePush(retryFailedIds, true)}
            >
              {hasPartialFailure
                ? `仅重试失败项 (${retryFailedIds.length})`
                : `重试失败项 (${retryFailedIds.length})`}
            </Button>
          ) : (
            <Button
              variant="primary"
              size="sm"
              loading={pushing}
              disabled={targetVocabIds.length === 0 || busyConnection || pushing}
              leftIcon={<Send className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={() => void handlePush(targetVocabIds, false)}
            >
              推送 {targetVocabIds.length} 条生词
            </Button>
          )}
        </>
      }
    >
      <ScrollArea className="-mx-1 max-h-[60vh] px-1">
        <div className="flex flex-col gap-3">
          {/* Endpoint + Test Connection */}
          <div className="flex items-end gap-2">
            <div className="min-w-0 flex-1">
              <Input
                label="AnkiConnect 地址"
                value={settings.endpoint}
                disabled={pushing}
                onChange={(e) => handleEndpointChange(e.target.value)}
                placeholder="http://127.0.0.1:8765"
                className="kl-font-mono !text-xs"
              />
            </div>
            <Button
              variant="secondary"
              size="md"
              loading={testing}
              disabled={pushing}
              leftIcon={<Plug className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={() => void handleTestConnection()}
            >
              测试连接
            </Button>
          </div>

          {connInfo && (
            <div className="flex items-center justify-between rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-1.5 text-xs">
              <span className="inline-flex items-center gap-1.5 text-[var(--status-live)]">
                <CheckCircle2 className="h-3.5 w-3.5" strokeWidth={1.5} />
                已连接 AnkiConnect v{connInfo.version}
              </span>
              <span className="kl-tabular text-[11px] text-[var(--text-muted)]">
                {connInfo.decks.length} 牌组 · {connInfo.models.length} 模板
              </span>
            </div>
          )}

          {connError && (
            <p className="rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-danger)_35%,transparent)] bg-[color-mix(in_srgb,var(--status-danger)_10%,transparent)] px-3 py-2 text-xs leading-relaxed text-[var(--status-danger)]">
              {connError}
            </p>
          )}

          {/* Deck & Model */}
          <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
            <Select
              label="目标牌组"
              value={settings.deckName}
              disabled={pushing}
              options={deckOptions}
              onChange={(e) => {
                setPushResult(null);
                updateSettings((prev) => ({
                  ...prev,
                  deckName: e.target.value,
                }));
              }}
            />
            <Select
              label="笔记模板"
              value={settings.modelName}
              disabled={pushing}
              options={modelOptions}
              onChange={(e) => handleModelChange(e.target.value)}
            />
          </div>

          {/* Field Mapping */}
          <div className="flex flex-col gap-2 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-3">
            <div className="flex items-center justify-between">
              <span className="text-xs font-medium text-[var(--text-primary)]">
                字段映射
              </span>
              <span className="text-[11px] text-[var(--text-muted)]">
                {loadingFields
                  ? "读取模板字段…"
                  : modelFields.length > 0
                    ? `共 ${modelFields.length} 个模板字段`
                    : "连接后可下拉选择字段"}
              </span>
            </div>

            {modelFields.length > 0 ? (
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                {MAPPING_SLOTS.map((slot) => (
                  <Select
                    key={slot.key}
                    label={slot.label}
                    disabled={pushing}
                    value={settings.fieldMapping[slot.key] ?? ""}
                    options={fieldSelectOptions}
                    onChange={(e) => handleSlotChange(slot.key, e.target.value)}
                  />
                ))}
              </div>
            ) : (
              <div className="grid grid-cols-1 gap-2 sm:grid-cols-2">
                {MAPPING_SLOTS.slice(0, 4).map((slot) => (
                  <Input
                    key={slot.key}
                    label={slot.label}
                    disabled={pushing}
                    value={settings.fieldMapping[slot.key] ?? ""}
                    placeholder="模板字段名（可留空）"
                    onChange={(e) => handleSlotChange(slot.key, e.target.value)}
                  />
                ))}
              </div>
            )}
          </div>

          {/* Extra tags & options */}
          <Input
            label="附加标签（空格或逗号分隔）"
            value={settings.extraTags}
            disabled={pushing}
            onChange={(e) =>
              updateSettings((prev) => ({ ...prev, extraTags: e.target.value }))
            }
            placeholder="例如 KotobaLive idol_live"
          />

          <div className="flex flex-col gap-2 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-2.5">
            <Switch
              checked={settings.includeAudio}
              disabled={pushing}
              onChange={(checked) =>
                updateSettings((prev) => ({ ...prev, includeAudio: checked }))
              }
              label="上传原句音频附件"
              description="自动转码并写入 Anki 媒体库，填入「原句音频」字段。"
            />
            <div className="h-px bg-[var(--border-subtle)]" />
            <Switch
              checked={settings.allowDuplicate}
              disabled={pushing}
              onChange={(checked) =>
                updateSettings((prev) => ({ ...prev, allowDuplicate: checked }))
              }
              label="允许重复推送已同步生词"
              description="关闭时会自动跳过已带有 Anki Note ID 的生词。"
            />
          </div>

          {/* Push Result Summary */}
          {pushResult && (
            <div className="flex flex-col gap-2 rounded-[var(--radius-control)] border border-[var(--border-strong)] bg-[var(--bg-surface)] p-3 text-xs">
              <div className="flex flex-wrap items-center gap-1.5">
                <Badge tone="live">成功 {pushResult.pushed_count}</Badge>
                <Badge tone="neutral">跳过 {pushResult.skipped_count}</Badge>
                {pushResult.failed_count > 0 && (
                  <Badge tone="danger">失败 {pushResult.failed_count}</Badge>
                )}
              </div>
              {failedItems.length > 0 && (
                <ul className="space-y-1 text-[11.5px] text-[var(--status-danger)]">
                  {failedItems.slice(0, 5).map((item) => (
                    <li key={item.vocab_id} className="truncate">
                      · {item.lemma || item.vocab_id}：{item.error}
                    </li>
                  ))}
                  {failedItems.length > 5 && (
                    <li className="text-[var(--text-muted)]">
                      … 其余 {failedItems.length - 5} 条失败记录已省略
                    </li>
                  )}
                </ul>
              )}
            </div>
          )}
        </div>
      </ScrollArea>
    </Dialog>
  );
}
