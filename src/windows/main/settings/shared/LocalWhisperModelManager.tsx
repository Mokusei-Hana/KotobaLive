import { useCallback, useEffect, useMemo, useState } from "react";
import {
  AlertCircle,
  Check,
  Cpu,
  Download,
  FolderOpen,
  HardDriveDownload,
  RefreshCw,
  Trash2,
  X,
} from "lucide-react";
import { Badge, Button, Dialog, Input, Select } from "@/design-system";
import {
  type ActiveBackendInfo,
  type AppConfig,
  type LocalComputeBackend,
  type LocalModelInfo,
  type ModelDownloadProgressEvent,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { isTauriRuntime } from "../../layout";
import { FALLBACK_LOCAL_MODELS, formatBytes } from "../types";

export interface LocalWhisperModelManagerProps {
  config: AppConfig;
  onSaveConfig: (next: AppConfig) => Promise<void>;
  onNotice: (status: string | null, error?: string | null) => void;
  onPickOpenFile?: (opts: {
    title: string;
    extensions: string[];
  }) => Promise<string | null>;
  compact?: boolean;
}

const BACKEND_OPTIONS = [
  { value: "auto", label: "自动优选（Auto · 推荐）" },
  { value: "cuda", label: "NVIDIA CUDA" },
  { value: "vulkan", label: "Vulkan GPU" },
  { value: "cpu", label: "纯 CPU 推理" },
];

const TIER_LABELS: Record<string, string> = {
  recommended: "日语推荐",
  balanced: "均衡多语",
  fast: "轻量快速",
  high_accuracy: "高精度",
  custom: "本地导入",
};

function formatBackendLabel(backend: string): string {
  switch (backend.toLowerCase()) {
    case "cuda":
      return "CUDA GPU";
    case "vulkan":
      return "Vulkan GPU";
    case "cpu":
      return "CPU";
    default:
      return backend.toUpperCase();
  }
}

export function LocalWhisperModelManager({
  config,
  onSaveConfig,
  onNotice,
  onPickOpenFile,
  compact = false,
}: LocalWhisperModelManagerProps) {
  const [backendInfo, setBackendInfo] = useState<ActiveBackendInfo | null>(null);
  const [models, setModels] = useState<LocalModelInfo[]>([]);
  const [loading, setLoading] = useState(false);
  const [switchingBackend, setSwitchingBackend] = useState(false);
  const [downloads, setDownloads] = useState<
    Record<string, ModelDownloadProgressEvent>
  >({});
  const [deleteTarget, setDeleteTarget] = useState<LocalModelInfo | null>(null);
  const [deleting, setDeleting] = useState(false);

  const [importOpen, setImportOpen] = useState(false);
  const [importPath, setImportPath] = useState("");
  const [importName, setImportName] = useState("");
  const [importing, setImporting] = useState(false);

  const refreshAll = useCallback(async () => {
    if (!isTauriRuntime()) {
      setBackendInfo({
        requested: config.asr.local_backend,
        active: "vulkan",
        device_name: "浏览器预览模式（未连接本地硬件探测）",
        fallback_reason: null,
      });
      setModels(FALLBACK_LOCAL_MODELS.map((m) => ({ ...m })));
      return;
    }

    setLoading(true);
    try {
      const [info, list] = await Promise.all([
        ipc.asrGetBackendInfo(),
        ipc.asrListLocalModels(),
      ]);
      setBackendInfo(info);
      setModels(list);
    } catch (err) {
      onNotice(null, `读取本地 Whisper 状态失败：${parseAppError(err).message}`);
    } finally {
      setLoading(false);
    }
  }, [config.asr.local_backend, onNotice]);

  useEffect(() => {
    void refreshAll();
    if (!isTauriRuntime()) return;

    let disposed = false;
    const unlistenBackend = ipc
      .onAsrBackendStatus((info) => {
        if (!disposed) setBackendInfo(info);
      })
      .catch(() => () => {});

    const unlistenDownload = ipc
      .onAsrModelDownloadProgress((ev) => {
        if (disposed) return;
        setDownloads((prev) => {
          if (
            ev.status === "completed" ||
            ev.status === "cancelled" ||
            ev.status === "failed"
          ) {
            const next = { ...prev };
            delete next[ev.model_id];
            return next;
          }
          return { ...prev, [ev.model_id]: ev };
        });

        if (ev.status === "completed") {
          void refreshAll();
          onNotice("模型下载并校验完成，可直接选用");
        } else if (ev.status === "cancelled") {
          onNotice("已取消模型下载");
        } else if (ev.status === "failed") {
          onNotice(null, ev.error || "模型下载失败，请检查网络或尝试手动导入");
        }
      })
      .catch(() => () => {});

    return () => {
      disposed = true;
      void unlistenBackend.then((fn) => fn());
      void unlistenDownload.then((fn) => fn());
    };
  }, [onNotice, refreshAll]);

  const handleBackendChange = async (preference: LocalComputeBackend) => {
    setSwitchingBackend(true);
    try {
      await onSaveConfig({
        ...config,
        asr: { ...config.asr, local_backend: preference },
      });
      if (isTauriRuntime()) {
        const info = await ipc.asrSelectBackend(preference);
        setBackendInfo(info);
        onNotice(`推理后端偏好已更新为 ${preference.toUpperCase()}`);
      } else {
        setBackendInfo((prev) =>
          prev
            ? { ...prev, requested: preference, active: preference === "auto" ? "vulkan" : preference }
            : prev,
        );
      }
    } catch (err) {
      onNotice(null, `切换推理后端失败：${parseAppError(err).message}`);
    } finally {
      setSwitchingBackend(false);
    }
  };

  const handleSelectModel = async (model: LocalModelInfo) => {
    try {
      await onSaveConfig({
        ...config,
        asr: {
          ...config.asr,
          provider: "local_whisper",
          local_model: model.id,
        },
      });
      onNotice(`已切换本地识别模型为「${model.name}」`);
    } catch (err) {
      onNotice(null, `切换模型失败：${parseAppError(err).message}`);
    }
  };

  const handleStartDownload = async (model: LocalModelInfo) => {
    if (!isTauriRuntime()) {
      onNotice("浏览器预览模式下不执行真实模型下载");
      return;
    }
    setDownloads((prev) => ({
      ...prev,
      [model.id]: {
        model_id: model.id,
        downloaded_bytes: 0,
        total_bytes: model.expected_size_bytes,
        status: "starting",
      },
    }));
    try {
      await ipc.asrDownloadModel(model.id);
      await refreshAll();
    } catch (err) {
      setDownloads((prev) => {
        const next = { ...prev };
        delete next[model.id];
        return next;
      });
      const parsed = parseAppError(err);
      if (!parsed.message.toLowerCase().includes("cancel")) {
        onNotice(null, `下载模型失败：${parsed.message}`);
      }
    }
  };

  const handleCancelDownload = async (modelId: string) => {
    if (!isTauriRuntime()) return;
    try {
      await ipc.asrCancelDownload(modelId);
    } catch (err) {
      onNotice(null, `取消下载失败：${parseAppError(err).message}`);
    }
  };

  const handleConfirmDelete = async () => {
    if (!deleteTarget) return;
    setDeleting(true);
    try {
      if (isTauriRuntime()) {
        await ipc.asrDeleteModel(deleteTarget.id);
      }
      setDeleteTarget(null);
      await refreshAll();
      onNotice(`已删除本地模型「${deleteTarget.name}」`);
    } catch (err) {
      onNotice(null, `删除模型失败：${parseAppError(err).message}`);
    } finally {
      setDeleting(false);
    }
  };

  const handlePickBinFile = async () => {
    if (onPickOpenFile) {
      try {
        const picked = await onPickOpenFile({
          title: "选择本地 Whisper GGML 模型 (.bin)",
          extensions: ["bin"],
        });
        if (picked) {
          setImportPath(picked);
          if (!importName.trim()) {
            const base = picked.split(/[\\/]/).pop()?.replace(/\.bin$/i, "") ?? "";
            setImportName(base);
          }
          setImportOpen(true);
          return;
        }
      } catch (err) {
        onNotice(null, `打开文件选择框失败：${parseAppError(err).message}`);
      }
    }
    setImportOpen(true);
  };

  const handleImportSubmit = async () => {
    const trimmedPath = importPath.trim();
    if (!trimmedPath) {
      onNotice(null, "请输入或选择本地 .bin 模型文件路径");
      return;
    }
    const inferredName =
      importName.trim() ||
      trimmedPath.split(/[\\/]/).pop()?.replace(/\.bin$/i, "") ||
      "自定义本地模型";

    if (!isTauriRuntime()) {
      onNotice("浏览器预览模式下无法导入本地文件系统模型");
      return;
    }

    setImporting(true);
    try {
      const imported = await ipc.asrImportLocalModel(trimmedPath, inferredName);
      setImportPath("");
      setImportName("");
      setImportOpen(false);
      await refreshAll();
      await onSaveConfig({
        ...config,
        asr: {
          ...config.asr,
          provider: "local_whisper",
          local_model: imported.id,
        },
      });
      onNotice(`已导入并选用模型「${imported.name}」`);
    } catch (err) {
      onNotice(null, `导入本地模型失败：${parseAppError(err).message}`);
    } finally {
      setImporting(false);
    }
  };

  const visibleModels = useMemo(() => {
    if (!compact) return models;
    // In onboarding compact mode, keep top recommended / downloaded models focused
    const prioritized = [...models].sort((a, b) => {
      if (a.downloaded !== b.downloaded) return a.downloaded ? -1 : 1;
      if (a.tier === "recommended" && b.tier !== "recommended") return -1;
      if (b.tier === "recommended" && a.tier !== "recommended") return 1;
      return 0;
    });
    return prioritized.slice(0, 3);
  }, [compact, models]);

  const isCpuFallback = Boolean(backendInfo?.fallback_reason);

  return (
    <div className="flex flex-col gap-3">
      {/* Hardware / Active Backend Status Row */}
      <div className="flex flex-wrap items-center justify-between gap-3 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-3.5 py-2.5">
        <div className="flex min-w-0 items-center gap-2.5">
          <span className="flex h-7 w-7 shrink-0 items-center justify-center rounded-[8px] border border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--accent-text)]">
            <Cpu className="h-3.5 w-3.5" strokeWidth={1.5} />
          </span>
          <div className="min-w-0">
            <div className="flex flex-wrap items-center gap-1.5">
              <span className="text-xs font-semibold text-[var(--text-primary)]">
                本地推理后端
              </span>
              {backendInfo && (
                <Badge
                  tone={
                    backendInfo.active === "cpu"
                      ? isCpuFallback
                        ? "warn"
                        : "neutral"
                      : "live"
                  }
                >
                  {formatBackendLabel(backendInfo.active)}
                </Badge>
              )}
            </div>
            <p className="truncate text-[11.5px] text-[var(--text-secondary)]">
              {backendInfo?.device_name || "正在探测本机 GPU 与推理后端…"}
            </p>
          </div>
        </div>

        {!compact && (
          <div className="flex items-center gap-2">
            <div className="w-[188px]">
              <Select
                aria-label="推理后端偏好"
                value={config.asr.local_backend}
                disabled={switchingBackend}
                onChange={(e) =>
                  void handleBackendChange(e.target.value as LocalComputeBackend)
                }
                options={BACKEND_OPTIONS}
              />
            </div>
            <Button
              size="sm"
              variant="ghost"
              loading={loading}
              leftIcon={<RefreshCw className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={() => void refreshAll()}
            >
              刷新
            </Button>
          </div>
        )}
      </div>

      {/* Gentle CPU Fallback Explanation */}
      {backendInfo?.fallback_reason && (
        <div className="flex items-start gap-2 rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-warn)_32%,transparent)] bg-[color-mix(in_srgb,var(--status-warn)_8%,transparent)] px-3 py-2 text-xs text-[var(--text-secondary)]">
          <AlertCircle
            className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--status-warn)]"
            strokeWidth={1.5}
          />
          <p className="leading-relaxed">
            <span className="font-medium text-[var(--text-primary)]">
              已平稳回退至 CPU 推理：
            </span>
            {backendInfo.fallback_reason}。仍可正常离线识别，若追求更低延迟也可随时切换云端
            Deepgram / OpenAI 兼容识别。
          </p>
        </div>
      )}

      {/* Model List — Flat Hairline Rows */}
      <div className="overflow-hidden rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        <div className="flex items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-3.5 py-2">
          <span className="text-xs font-semibold text-[var(--text-primary)]">
            {compact ? "推荐日语离线模型" : "本地 Whisper 模型库"}
          </span>
          {!compact && (
            <Button
              size="sm"
              variant="ghost"
              leftIcon={<FolderOpen className="h-3.5 w-3.5" strokeWidth={1.5} />}
              onClick={() => void handlePickBinFile()}
            >
              导入本地 .bin
            </Button>
          )}
        </div>

        {/* Optional Manual .bin Import Inline Drawer */}
        {importOpen && !compact && (
          <div className="flex flex-col gap-2.5 border-b border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-3.5 py-3">
            <div className="flex items-center justify-between">
              <span className="text-xs font-medium text-[var(--text-primary)]">
                手动导入本地 GGML 模型文件（.bin）
              </span>
              <button
                type="button"
                onClick={() => setImportOpen(false)}
                className="rounded p-0.5 text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                aria-label="关闭导入栏"
              >
                <X className="h-3.5 w-3.5" strokeWidth={1.5} />
              </button>
            </div>
            <div className="grid grid-cols-1 gap-2 sm:grid-cols-[minmax(0,1fr)_180px_auto]">
              <Input
                placeholder="例如 D:\Models\ggml-kotoba-whisper-v2.0-q5_0.bin"
                value={importPath}
                onChange={(e) => setImportPath(e.target.value)}
              />
              <Input
                placeholder="模型展示名（可选）"
                value={importName}
                onChange={(e) => setImportName(e.target.value)}
              />
              <Button
                size="md"
                variant="primary"
                loading={importing}
                leftIcon={
                  <HardDriveDownload className="h-3.5 w-3.5" strokeWidth={1.5} />
                }
                onClick={() => void handleImportSubmit()}
              >
                导入
              </Button>
            </div>
          </div>
        )}

        <div className="divide-y divide-[var(--border-subtle)]">
          {visibleModels.map((model) => {
            const isSelected = config.asr.local_model === model.id;
            const progress = downloads[model.id];
            const isDownloading = Boolean(progress);
            const pct =
              progress && progress.total_bytes > 0
                ? Math.min(
                    100,
                    Math.round(
                      (progress.downloaded_bytes / progress.total_bytes) * 100,
                    ),
                  )
                : 0;
            const sizeBytes = model.size_bytes ?? model.expected_size_bytes;

            return (
              <div
                key={model.id}
                className={`flex flex-col gap-2 px-3.5 py-2.5 transition-colors duration-[130ms] ${
                  isSelected ? "bg-[var(--accent-soft)]/55" : ""
                }`}
              >
                <div className="flex flex-wrap items-center justify-between gap-2.5">
                  <div className="min-w-0 flex-1">
                    <div className="flex flex-wrap items-center gap-1.5">
                      <span className="truncate text-[13px] font-medium text-[var(--text-primary)]">
                        {model.name}
                      </span>
                      <Badge tone={model.tier === "recommended" ? "accent" : "neutral"}>
                        {TIER_LABELS[model.tier] ??
                          (model.is_custom ? "本地导入" : model.quantization)}
                      </Badge>
                      <span className="kl-tabular kl-font-mono text-[11px] text-[var(--text-muted)]">
                        {formatBytes(sizeBytes)}
                      </span>
                      {model.downloaded && isSelected && (
                        <Badge tone="live">当前选用</Badge>
                      )}
                    </div>
                    <p className="mt-0.5 text-xs text-[var(--text-secondary)]">
                      {model.description}
                    </p>
                  </div>

                  <div className="flex shrink-0 items-center gap-1.5">
                    {isDownloading ? (
                      <Button
                        size="sm"
                        variant="ghost"
                        leftIcon={<X className="h-3.5 w-3.5" strokeWidth={1.5} />}
                        onClick={() => void handleCancelDownload(model.id)}
                      >
                        取消
                      </Button>
                    ) : model.downloaded ? (
                      <>
                        {!isSelected && (
                          <Button
                            size="sm"
                            variant="primary"
                            leftIcon={
                              <Check className="h-3.5 w-3.5" strokeWidth={1.7} />
                            }
                            onClick={() => void handleSelectModel(model)}
                          >
                            选用
                          </Button>
                        )}
                        {!compact && (
                          <Button
                            size="sm"
                            variant="ghost"
                            aria-label={`删除模型 ${model.name}`}
                            onClick={() => setDeleteTarget(model)}
                          >
                            <Trash2
                              className="h-3.5 w-3.5 text-[var(--status-danger)]"
                              strokeWidth={1.5}
                            />
                          </Button>
                        )}
                      </>
                    ) : (
                      <Button
                        size="sm"
                        variant="secondary"
                        leftIcon={
                          <Download className="h-3.5 w-3.5" strokeWidth={1.5} />
                        }
                        onClick={() => void handleStartDownload(model)}
                      >
                        下载
                      </Button>
                    )}
                  </div>
                </div>

                {progress && (
                  <div className="flex flex-col gap-1">
                    <div className="kl-tabular flex items-center justify-between text-[11px] text-[var(--text-muted)]">
                      <span>
                        {progress.status === "verifying"
                          ? "正在校验模型完整性…"
                          : progress.status === "starting"
                            ? "正在建立下载连接…"
                            : "正在下载模型权重…"}
                      </span>
                      <span className="kl-font-mono">
                        {formatBytes(progress.downloaded_bytes)} /{" "}
                        {formatBytes(progress.total_bytes)} ({pct}%)
                      </span>
                    </div>
                    <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]">
                      <div
                        className="h-full rounded-full bg-[var(--accent-solid)] transition-[width] duration-200"
                        style={{ width: `${Math.max(4, pct)}%` }}
                      />
                    </div>
                  </div>
                )}
              </div>
            );
          })}
        </div>
      </div>

      {/* Delete Model Confirmation Dialog */}
      <Dialog
        open={deleteTarget !== null}
        onClose={() => setDeleteTarget(null)}
        title="删除本地 Whisper 模型"
        description="删除后可随时重新在线下载或手动导入。"
        footer={
          <>
            <Button
              size="sm"
              variant="secondary"
              onClick={() => setDeleteTarget(null)}
            >
              取消
            </Button>
            <Button
              size="sm"
              variant="danger"
              loading={deleting}
              onClick={() => void handleConfirmDelete()}
            >
              确认删除
            </Button>
          </>
        }
      >
        <p className="leading-relaxed">
          确定删除本地模型文件{" "}
          <span className="font-semibold text-[var(--text-primary)]">
            {deleteTarget?.name}
          </span>
          {deleteTarget?.size_bytes
            ? `（约 ${formatBytes(deleteTarget.size_bytes)}）`
            : ""}
          吗？
        </p>
      </Dialog>
    </div>
  );
}
