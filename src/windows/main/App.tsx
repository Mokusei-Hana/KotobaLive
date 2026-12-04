import { useEffect, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  type AppConfig,
  type GlossaryFormat,
  type LlmProfileConfig,
  ipc,
} from "@/lib/ipc";
import { useAppStore } from "@/stores/appStore";

function LlmProfileEditor({
  title,
  value,
  onChange,
}: {
  title: string;
  value: LlmProfileConfig;
  onChange: (next: LlmProfileConfig) => void;
}) {
  return (
    <div className="rounded-lg border border-neutral-200 p-4 dark:border-neutral-800">
      <h3 className="mb-3 text-sm font-semibold">{title}</h3>
      <div className="grid grid-cols-2 gap-3 text-xs">
        <label className="flex flex-col gap-1">
          <span className="text-neutral-500">Base URL</span>
          <input
            className="rounded border border-neutral-300 bg-transparent px-2 py-1.5 dark:border-neutral-700"
            value={value.base_url}
            onChange={(e) => onChange({ ...value, base_url: e.target.value })}
          />
        </label>
        <label className="flex flex-col gap-1">
          <span className="text-neutral-500">Model</span>
          <input
            className="rounded border border-neutral-300 bg-transparent px-2 py-1.5 dark:border-neutral-700"
            value={value.model}
            onChange={(e) => onChange({ ...value, model: e.target.value })}
          />
        </label>
        <label className="flex flex-col gap-1">
          <span className="text-neutral-500">API Key</span>
          <input
            type="password"
            className="rounded border border-neutral-300 bg-transparent px-2 py-1.5 dark:border-neutral-700"
            value={value.api_key}
            onChange={(e) => onChange({ ...value, api_key: e.target.value })}
            placeholder="本地模型可留空"
          />
        </label>
        <div className="grid grid-cols-3 gap-2">
          <label className="flex flex-col gap-1">
            <span className="text-neutral-500">Temp</span>
            <input
              type="number"
              step="0.1"
              className="rounded border border-neutral-300 bg-transparent px-2 py-1.5 dark:border-neutral-700"
              value={value.temperature}
              onChange={(e) =>
                onChange({ ...value, temperature: Number(e.target.value) || 0 })
              }
            />
          </label>
          <label className="flex flex-col gap-1">
            <span className="text-neutral-500">Context 句数</span>
            <input
              type="number"
              min={0}
              max={10}
              className="rounded border border-neutral-300 bg-transparent px-2 py-1.5 dark:border-neutral-700"
              value={value.context_window_sentences}
              onChange={(e) =>
                onChange({
                  ...value,
                  context_window_sentences: Math.max(0, Number(e.target.value) || 0),
                })
              }
            />
          </label>
          <label className="flex flex-col gap-1">
            <span className="text-neutral-500">Timeout(ms)</span>
            <input
              type="number"
              step="1000"
              className="rounded border border-neutral-300 bg-transparent px-2 py-1.5 dark:border-neutral-700"
              value={value.timeout_ms}
              onChange={(e) =>
                onChange({ ...value, timeout_ms: Math.max(1000, Number(e.target.value) || 15000) })
              }
            />
          </label>
        </div>
        <label className="col-span-2 flex flex-col gap-1">
          <span className="text-neutral-500">System Prompt</span>
          <textarea
            rows={3}
            className="rounded border border-neutral-300 bg-transparent px-2 py-1.5 font-mono text-[11px] dark:border-neutral-700"
            value={value.system_prompt}
            onChange={(e) => onChange({ ...value, system_prompt: e.target.value })}
          />
        </label>
      </div>
    </div>
  );
}

export function MainApp() {
  const {
    health,
    config,
    overlayVisible,
    profiles,
    selectedProfileId,
    entries,
    statusMessage,
    errorMessage,
    bootstrap,
    refreshProfiles,
    selectProfile,
    setOverlayVisible,
    saveConfig,
    setNotice,
  } = useAppStore();

  const [draftConfig, setDraftConfig] = useState<AppConfig | null>(null);
  const [newProfileName, setNewProfileName] = useState("");
  const [newProfileDesc, setNewProfileDesc] = useState("");
  const [term, setTerm] = useState("");
  const [reading, setReading] = useState("");
  const [translation, setTranslation] = useState("");
  const [transferFormat, setTransferFormat] = useState<GlossaryFormat>("json");
  const [transferBuffer, setTransferBuffer] = useState("");

  useEffect(() => {
    void bootstrap();
    const unlistenPromise = listen<boolean>("overlay:visibility", (event) => {
      useAppStore.setState({ overlayVisible: event.payload });
    });
    return () => {
      void unlistenPromise.then((unlisten) => unlisten());
    };
  }, [bootstrap]);

  useEffect(() => {
    if (config) {
      setDraftConfig(config);
    }
  }, [config]);

  const handleCreateProfile = async () => {
    if (!newProfileName.trim()) return;
    try {
      const created = await ipc.glossaryCreateProfile({
        name: newProfileName,
        description: newProfileDesc,
      });
      setNewProfileName("");
      setNewProfileDesc("");
      await refreshProfiles(created.id);
      setNotice(`已创建场景「${created.name}」`);
    } catch (err) {
      setNotice(null, String(err));
    }
  };

  const handleAddEntry = async () => {
    if (!selectedProfileId || !term.trim() || !translation.trim()) return;
    try {
      await ipc.glossaryUpsertEntry({
        profile_id: selectedProfileId,
        term,
        reading: reading || null,
        translation,
        enabled: true,
      });
      setTerm("");
      setReading("");
      setTranslation("");
      await selectProfile(selectedProfileId);
      setNotice("已添加术语条目");
    } catch (err) {
      setNotice(null, String(err));
    }
  };

  const handleExport = async () => {
    if (!selectedProfileId) return;
    try {
      const text = await ipc.glossaryExport(selectedProfileId, transferFormat);
      setTransferBuffer(text);
      setNotice(`已导出 ${transferFormat.toUpperCase()}`);
    } catch (err) {
      setNotice(null, String(err));
    }
  };

  const handleImport = async () => {
    if (!transferBuffer.trim()) return;
    try {
      const result = await ipc.glossaryImport(
        transferBuffer,
        transferFormat,
        transferFormat === "csv" ? selectedProfileId : null,
      );
      await refreshProfiles(result.profile.id);
      setNotice(
        `已导入 ${result.imported_entries} 条术语至「${result.profile.name}」`,
      );
    } catch (err) {
      setNotice(null, String(err));
    }
  };

  return (
    <main className="mx-auto flex max-w-5xl flex-col gap-5 p-6">
      <header className="flex items-center justify-between border-b border-neutral-200 pb-4 dark:border-neutral-800">
        <div>
          <h1 className="text-lg font-semibold tracking-tight">
            KotobaLive · T01 基建连通性验证台
          </h1>
          <p className="mt-1 text-xs text-neutral-500">
            {health
              ? `v${health.version} · ${health.os_name} (${health.os_version}) · 数据目录: ${health.app_data_dir}`
              : "正在连接 Tauri 后端..."}
          </p>
        </div>
        <div className="flex items-center gap-2">
          <button
            type="button"
            className="rounded-md border border-neutral-300 px-3 py-1.5 text-xs font-medium hover:bg-neutral-100 dark:border-neutral-700 dark:hover:bg-neutral-800"
            onClick={() => void bootstrap()}
          >
            Ping / 刷新
          </button>
          <button
            type="button"
            className="rounded-md bg-neutral-900 px-3 py-1.5 text-xs font-medium text-white hover:bg-neutral-700 dark:bg-neutral-100 dark:text-neutral-900 dark:hover:bg-neutral-300"
            onClick={() => void setOverlayVisible(!overlayVisible)}
          >
            {overlayVisible ? "隐藏悬浮窗" : "显示悬浮窗"}
          </button>
        </div>
      </header>

      {(statusMessage || errorMessage) && (
        <div
          className={`rounded-md px-3 py-2 text-xs ${
            errorMessage
              ? "bg-red-500/10 text-red-600 dark:text-red-400"
              : "bg-emerald-500/10 text-emerald-700 dark:text-emerald-400"
          }`}
        >
          {errorMessage ?? statusMessage}
        </div>
      )}

      {draftConfig && (
        <section className="flex flex-col gap-3">
          <div className="flex items-center justify-between">
            <h2 className="text-sm font-semibold">双 LLM 独立模型配置（config.json）</h2>
            <div className="flex items-center gap-3 text-xs">
              <label className="flex items-center gap-1.5">
                <input
                  type="checkbox"
                  checked={draftConfig.translation.explain_follows_realtime}
                  onChange={(e) =>
                    setDraftConfig({
                      ...draftConfig,
                      translation: {
                        ...draftConfig.translation,
                        explain_follows_realtime: e.target.checked,
                      },
                    })
                  }
                />
                <span>AI 解析复用实时翻译连接</span>
              </label>
              <button
                type="button"
                className="rounded-md bg-neutral-900 px-3 py-1.5 text-xs font-medium text-white hover:bg-neutral-700 dark:bg-neutral-100 dark:text-neutral-900"
                onClick={() => void saveConfig(draftConfig)}
              >
                保存配置
              </button>
            </div>
          </div>

          <div className="grid grid-cols-1 gap-3 md:grid-cols-2">
            <LlmProfileEditor
              title="角色 1：实时字幕翻译模型 (realtime_model)"
              value={draftConfig.translation.realtime_model}
              onChange={(realtime_model) =>
                setDraftConfig({
                  ...draftConfig,
                  translation: { ...draftConfig.translation, realtime_model },
                })
              }
            />
            <LlmProfileEditor
              title="角色 2：AI 语境解析模型 (explain_model)"
              value={draftConfig.translation.explain_model}
              onChange={(explain_model) =>
                setDraftConfig({
                  ...draftConfig,
                  translation: { ...draftConfig.translation, explain_model },
                })
              }
            />
          </div>
        </section>
      )}

      <section className="grid grid-cols-1 gap-4 rounded-lg border border-neutral-200 p-4 md:grid-cols-3 dark:border-neutral-800">
        <div className="flex flex-col gap-3">
          <h2 className="text-sm font-semibold">术语表场景 (SQLite)</h2>
          <div className="flex flex-col gap-2 text-xs">
            <input
              className="rounded border border-neutral-300 bg-transparent px-2 py-1.5 dark:border-neutral-700"
              placeholder="新建场景名称（如 游戏A）"
              value={newProfileName}
              onChange={(e) => setNewProfileName(e.target.value)}
            />
            <input
              className="rounded border border-neutral-300 bg-transparent px-2 py-1.5 dark:border-neutral-700"
              placeholder="场景说明（可选）"
              value={newProfileDesc}
              onChange={(e) => setNewProfileDesc(e.target.value)}
            />
            <button
              type="button"
              className="rounded border border-neutral-300 px-2 py-1.5 hover:bg-neutral-100 dark:border-neutral-700 dark:hover:bg-neutral-800"
              onClick={() => void handleCreateProfile()}
            >
              创建场景
            </button>
          </div>

          <div className="flex flex-col gap-1.5 text-xs">
            {profiles.map((p) => (
              <div
                key={p.id}
                className={`flex items-center justify-between rounded border px-2.5 py-2 ${
                  selectedProfileId === p.id
                    ? "border-neutral-900 dark:border-neutral-200"
                    : "border-neutral-200 dark:border-neutral-800"
                }`}
              >
                <button
                  type="button"
                  className="text-left font-medium"
                  onClick={() => void selectProfile(p.id)}
                >
                  {p.name} {p.is_active ? "· 活跃" : ""}
                </button>
                <div className="flex items-center gap-1.5">
                  <button
                    type="button"
                    className="text-[11px] text-neutral-500 underline"
                    onClick={async () => {
                      await ipc.glossarySetActiveProfile(p.is_active ? null : p.id);
                      await refreshProfiles(p.id);
                    }}
                  >
                    {p.is_active ? "停用" : "激活"}
                  </button>
                  <button
                    type="button"
                    className="text-[11px] text-red-500 underline"
                    onClick={async () => {
                      await ipc.glossaryDeleteProfile(p.id);
                      await refreshProfiles(null);
                    }}
                  >
                    删除
                  </button>
                </div>
              </div>
            ))}
          </div>
        </div>

        <div className="flex flex-col gap-3 md:col-span-2">
          <h2 className="text-sm font-semibold">术语条目与导入导出</h2>
          <div className="grid grid-cols-4 gap-2 text-xs">
            <input
              className="rounded border border-neutral-300 bg-transparent px-2 py-1.5 dark:border-neutral-700"
              placeholder="日文原文"
              value={term}
              onChange={(e) => setTerm(e.target.value)}
            />
            <input
              className="rounded border border-neutral-300 bg-transparent px-2 py-1.5 dark:border-neutral-700"
              placeholder="假名读音（可选）"
              value={reading}
              onChange={(e) => setReading(e.target.value)}
            />
            <input
              className="rounded border border-neutral-300 bg-transparent px-2 py-1.5 dark:border-neutral-700"
              placeholder="中文译名"
              value={translation}
              onChange={(e) => setTranslation(e.target.value)}
            />
            <button
              type="button"
              disabled={!selectedProfileId}
              className="rounded bg-neutral-900 px-2 py-1.5 text-white disabled:opacity-40 dark:bg-neutral-100 dark:text-neutral-900"
              onClick={() => void handleAddEntry()}
            >
              添加条目
            </button>
          </div>

          <div className="max-h-36 overflow-auto rounded border border-neutral-200 text-xs dark:border-neutral-800">
            {entries.length === 0 ? (
              <p className="p-3 text-neutral-500">当前场景暂无术语条目</p>
            ) : (
              entries.map((e) => (
                <div
                  key={e.id}
                  className="flex items-center justify-between border-b border-neutral-100 px-3 py-1.5 last:border-b-0 dark:border-neutral-800"
                >
                  <span>
                    <strong>{e.term}</strong>
                    {e.reading ? ` (${e.reading})` : ""} → {e.translation}
                  </span>
                  <div className="flex items-center gap-2">
                    <button
                      type="button"
                      className="text-[11px] underline"
                      onClick={async () => {
                        await ipc.glossaryUpsertEntry({
                          ...e,
                          enabled: !e.enabled,
                        });
                        if (selectedProfileId) await selectProfile(selectedProfileId);
                      }}
                    >
                      {e.enabled ? "已启用" : "已禁用"}
                    </button>
                    <button
                      type="button"
                      className="text-[11px] text-red-500 underline"
                      onClick={async () => {
                        await ipc.glossaryDeleteEntry(e.id);
                        if (selectedProfileId) await selectProfile(selectedProfileId);
                      }}
                    >
                      删除
                    </button>
                  </div>
                </div>
              ))
            )}
          </div>

          <div className="flex flex-col gap-2 text-xs">
            <div className="flex items-center gap-2">
              <select
                className="rounded border border-neutral-300 bg-transparent px-2 py-1 dark:border-neutral-700"
                value={transferFormat}
                onChange={(e) => setTransferFormat(e.target.value as GlossaryFormat)}
              >
                <option value="json">JSON</option>
                <option value="csv">CSV</option>
              </select>
              <button
                type="button"
                disabled={!selectedProfileId}
                className="rounded border border-neutral-300 px-2.5 py-1 disabled:opacity-40 dark:border-neutral-700"
                onClick={() => void handleExport()}
              >
                导出当前场景
              </button>
              <button
                type="button"
                className="rounded border border-neutral-300 px-2.5 py-1 dark:border-neutral-700"
                onClick={() => void handleImport()}
              >
                从文本框导入
              </button>
            </div>
            <textarea
              rows={3}
              className="rounded border border-neutral-300 bg-transparent p-2 font-mono text-[11px] dark:border-neutral-700"
              placeholder="导出结果或待导入的 JSON / CSV 文本..."
              value={transferBuffer}
              onChange={(e) => setTransferBuffer(e.target.value)}
            />
          </div>
        </div>
      </section>
    </main>
  );
}
