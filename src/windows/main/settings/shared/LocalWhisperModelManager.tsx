import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  AlertCircle,
  Check,
  Cpu,
  Download,
  FolderOpen,
  Gauge,
  Globe,
  HardDriveDownload,
  Loader2,
  Pause,
  Play,
  RefreshCw,
  RotateCw,
  Save,
  Settings2,
  Shield,
  Square,
  Trash2,
  X,
} from "lucide-react";
import { Badge, Button, Dialog, Input, Select } from "@/design-system";
import {
  type ActiveBackendInfo,
  type AppConfig,
  type ComponentStatus,
  type ConfigPatch,
  type GithubNetwork,
  type LocalComputeBackend,
  type LocalModelInfo,
  type ModelDownloadProgressEvent,
  type ModelMirrorMode,
  type ProxyMode,
  type SpeedTestResult,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { formatGithubNetworkSummary } from "@/lib/updateUtils";
import { isTauriRuntime } from "../../layout";
import { FALLBACK_LOCAL_MODELS, formatBytes } from "../types";
import {
  GithubNetworkDialog,
  formatSpeedMetric,
  isCommandUnimplementedError,
} from "./GithubNetworkDialog";

export interface LocalWhisperModelManagerProps {
  config: AppConfig;
  onPatchConfig: (patch: ConfigPatch) => Promise<AppConfig>;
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

const MIRROR_OPTIONS: readonly { value: ModelMirrorMode; label: string }[] = [
  { value: "official", label: "官方" },
  { value: "hf_mirror", label: "HF-Mirror" },
  { value: "custom", label: "自定义" },
];

const PROXY_OPTIONS: readonly { value: ProxyMode; label: string }[] = [
  { value: "system", label: "跟随系统" },
  { value: "none", label: "直连" },
  { value: "custom", label: "自定义" },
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

function formatMirrorSourceLabel(source?: ModelMirrorMode): string {
  switch (source) {
    case "hf_mirror":
      return "HF-Mirror";
    case "custom":
      return "自定义镜像";
    case "official":
    default:
      return "官方源";
  }
}

function validateCustomMirrorUrl(raw: string): string | null {
  if (!raw) {
    return "请填写自定义镜像前缀地址（例如 https://hf-mirror.com）";
  }
  try {
    const parsed = new URL(raw);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") {
      return "自定义镜像地址必须以 http:// 或 https:// 开头";
    }
    if (!parsed.hostname || /^https?:\/\/\//i.test(raw)) {
      return "自定义镜像地址缺少有效主机名";
    }
    if (parsed.hash) {
      return "自定义镜像地址不能包含 #fragment 片段";
    }
    return null;
  } catch {
    return "自定义镜像地址格式无效（示例：https://hf-mirror.com）";
  }
}

function validateCustomProxyUrl(raw: string): string | null {
  if (!raw) {
    return "请填写自定义代理地址（例如 http://127.0.0.1:7890 或 socks5://127.0.0.1:10808）";
  }
  const candidate = raw.includes("://") ? raw : `http://${raw}`;
  try {
    const parsed = new URL(candidate);
    if (
      parsed.protocol !== "http:" &&
      parsed.protocol !== "https:" &&
      parsed.protocol !== "socks5:" &&
      parsed.protocol !== "socks5h:"
    ) {
      return "代理地址协议仅支持 http://、https://、socks5:// 或 socks5h://";
    }
    if (!parsed.hostname) {
      return "自定义代理地址缺少有效主机名";
    }
    return null;
  } catch {
    return "自定义代理地址格式无效（示例：http://127.0.0.1:7890 或 socks5://127.0.0.1:10808）";
  }
}

export function LocalWhisperModelManager({
  config,
  onPatchConfig,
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
  const [failedDownloads, setFailedDownloads] = useState<Record<string, string>>(
    {},
  );
  const [failedSources, setFailedSources] = useState<
    Record<string, ModelMirrorMode>
  >({});
  const [switchingMirrorModelId, setSwitchingMirrorModelId] = useState<
    string | null
  >(null);
  const [deleteTarget, setDeleteTarget] = useState<LocalModelInfo | null>(null);
  const [deleting, setDeleting] = useState(false);

  const [importOpen, setImportOpen] = useState(false);
  const [importPath, setImportPath] = useState("");
  const [importName, setImportName] = useState("");
  const [importing, setImporting] = useState(false);

  const savedMirror: ModelMirrorMode = config.model_mirror ?? "official";
  const savedProxyMode: ProxyMode = config.proxy_mode ?? "system";
  const [mirrorModeDraft, setMirrorModeDraft] =
    useState<ModelMirrorMode>(savedMirror);
  const [proxyModeDraft, setProxyModeDraft] =
    useState<ProxyMode>(savedProxyMode);
  const [customMirrorDraft, setCustomMirrorDraft] = useState(
    config.custom_mirror_url ?? "",
  );
  const [customProxyDraft, setCustomProxyDraft] = useState(
    config.custom_proxy_url ?? "",
  );
  const [savingNetwork, setSavingNetwork] = useState(false);

  // Per-model attempt isolation and completion tracking so mirror-switch resume waits for the
  // prior Rust ActiveDownloadGuard to release and stale events/errors never clobber new attempts.
  const downloadAttemptSeqRef = useRef<Map<string, number>>(new Map());
  const activeDownloadPromisesRef = useRef<Map<string, Promise<void>>>(
    new Map(),
  );
  const resumingModelsRef = useRef<Set<string>>(new Set());
  const terminalWaitersRef = useRef<
    Map<string, Array<(status: ModelDownloadProgressEvent["status"]) => void>>
  >(new Map());
  const lastTerminalStatusRef = useRef<
    Map<string, ModelDownloadProgressEvent["status"]>
  >(new Map());

  const waitForTerminalEvent = useCallback(
    (modelId: string, timeoutMs = 15000) => {
      let cancelWait = () => {};
      const promise = new Promise<
        ModelDownloadProgressEvent["status"] | "timeout"
      >((resolve) => {
        let settled = false;
        const finish = (
          status: ModelDownloadProgressEvent["status"] | "timeout",
        ) => {
          if (settled) return;
          settled = true;
          window.clearTimeout(timer);
          const list = terminalWaitersRef.current.get(modelId);
          if (list) {
            const filtered = list.filter((fn) => fn !== onTerminal);
            if (filtered.length > 0) {
              terminalWaitersRef.current.set(modelId, filtered);
            } else {
              terminalWaitersRef.current.delete(modelId);
            }
          }
          resolve(status);
        };
        const onTerminal = (status: ModelDownloadProgressEvent["status"]) =>
          finish(status);
        const timer = window.setTimeout(() => finish("timeout"), timeoutMs);
        cancelWait = () => finish("timeout");
        const list = terminalWaitersRef.current.get(modelId) ?? [];
        list.push(onTerminal);
        terminalWaitersRef.current.set(modelId, list);
      });
      return { promise, cancel: cancelWait };
    },
    [],
  );

  useEffect(() => {
    setMirrorModeDraft(config.model_mirror ?? "official");
  }, [config.model_mirror]);

  useEffect(() => {
    setProxyModeDraft(config.proxy_mode ?? "system");
  }, [config.proxy_mode]);

  useEffect(() => {
    setCustomMirrorDraft(config.custom_mirror_url ?? "");
  }, [config.custom_mirror_url]);

  useEffect(() => {
    setCustomProxyDraft(config.custom_proxy_url ?? "");
  }, [config.custom_proxy_url]);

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
      .then((fn) => {
        if (disposed) {
          fn();
          return () => {};
        }
        return fn;
      })
      .catch(() => () => {});

    const unlistenDownload = ipc
      .onAsrModelDownloadProgress((ev) => {
        if (disposed) return;
        const isTerminal =
          ev.status === "completed" ||
          ev.status === "cancelled" ||
          ev.status === "failed";
        const isSwitchingMirror = resumingModelsRef.current.has(ev.model_id);

        if (isTerminal) {
          lastTerminalStatusRef.current.set(ev.model_id, ev.status);
          const waiters = terminalWaitersRef.current.get(ev.model_id);
          if (waiters) {
            terminalWaitersRef.current.delete(ev.model_id);
            for (const notify of waiters) {
              notify(ev.status);
            }
          }
        }

        if (ev.status === "cancelled" && isSwitchingMirror) {
          // Suppress stale cancel teardown while a mirror-switch resume is replacing this attempt.
          return;
        }

        setDownloads((prev) => {
          if (isTerminal) {
            const next = { ...prev };
            delete next[ev.model_id];
            return next;
          }
          return { ...prev, [ev.model_id]: ev };
        });

        if (ev.status === "completed") {
          setFailedDownloads((prev) => {
            if (!(ev.model_id in prev)) return prev;
            const next = { ...prev };
            delete next[ev.model_id];
            return next;
          });
          setFailedSources((prev) => {
            if (!(ev.model_id in prev)) return prev;
            const next = { ...prev };
            delete next[ev.model_id];
            return next;
          });
          void refreshAll();
          onNotice("模型下载并校验完成，可直接选用");
        } else if (ev.status === "cancelled") {
          onNotice("已取消模型下载");
        } else if (ev.status === "failed") {
          const reason = ev.error || "模型下载失败，请切换镜像源或检查代理设置";
          setFailedDownloads((prev) => ({ ...prev, [ev.model_id]: reason }));
          if (ev.active_source) {
            setFailedSources((prev) => ({
              ...prev,
              [ev.model_id]: ev.active_source as ModelMirrorMode,
            }));
          }
          onNotice(null, reason);
        }
      })
      .then((fn) => {
        if (disposed) {
          fn();
          return () => {};
        }
        return fn;
      })
      .catch(() => () => {});

    return () => {
      disposed = true;
      void unlistenBackend.then((fn) => fn());
      void unlistenDownload.then((fn) => fn());
    };
  }, [onNotice, refreshAll]);

  const [component, setComponent] = useState<ComponentStatus>();
  const network: GithubNetwork = config.github ?? { mode: "direct" };
  const [githubDialogOpen, setGithubDialogOpen] = useState(false);
  const [cudaSpeedTesting, setCudaSpeedTesting] = useState(false);
  const [cudaSpeedResult, setCudaSpeedResult] =
    useState<SpeedTestResult | null>(null);
  const [cudaSpeedNote, setCudaSpeedNote] = useState<string | null>(null);
  const [modelSpeedTesting, setModelSpeedTesting] = useState(false);
  const [modelSpeedResult, setModelSpeedResult] =
    useState<SpeedTestResult | null>(null);
  const [modelSpeedNote, setModelSpeedNote] = useState<string | null>(null);
  const [operation, setOperation] = useState("");
  const [progress, setProgress] = useState<ModelDownloadProgressEvent>();
  const [cudaStage, setCudaStage] = useState("");
  const [controlPending, setControlPending] = useState<"" | "pause" | "resume" | "cancel">("");
  const [feedback, setFeedback] = useState("");
  const [retry, setRetry] = useState("");
  useEffect(() => {
    if (!isTauriRuntime()) return;
    void ipc.componentStatus().then(setComponent).catch((err) => setFeedback(parseAppError(err).message));
    const stages = ipc.onCudaStage(setCudaStage);
    const subscription = ipc.onGithubProgress((event) => {
      setProgress(event);
      setControlPending("");
    });
    return () => {
      void stages.then((off) => off());
      void subscription.then((off) => off());
    };
  }, []);

  const handleCudaSpeedTest = async () => {
    setCudaSpeedNote(null);
    setCudaSpeedResult(null);
    if (!isTauriRuntime()) {
      setCudaSpeedNote("测速接口已预留（github_speed_test），等待后端接入。");
      return;
    }
    setCudaSpeedTesting(true);
    try {
      const res = await ipc.githubSpeedTest(network);
      setCudaSpeedResult(res);
    } catch (err) {
      const msg = parseAppError(err).message;
      setCudaSpeedNote(
        isCommandUnimplementedError(msg)
          ? "测速界面已就绪，后端测速接口（github_speed_test）待接入。"
          : `测速失败：${msg}`,
      );
    } finally {
      setCudaSpeedTesting(false);
    }
  };

  const handleModelSourceSpeedTest = async () => {
    setModelSpeedNote(null);
    setModelSpeedResult(null);
    if (!isTauriRuntime()) {
      setModelSpeedNote(
        "测速接口已预留（asr_model_source_speed_test），等待后端接入。",
      );
      return;
    }
    setModelSpeedTesting(true);
    try {
      const res = await ipc.modelSourceSpeedTest({
        mirror_mode: mirrorModeDraft,
        custom_mirror_url:
          mirrorModeDraft === "custom" ? customMirrorDraft.trim() || null : null,
        proxy_mode: proxyModeDraft,
        custom_proxy_url:
          proxyModeDraft === "custom" ? customProxyDraft.trim() || null : null,
      });
      setModelSpeedResult(res);
    } catch (err) {
      const msg = parseAppError(err).message;
      setModelSpeedNote(
        isCommandUnimplementedError(msg)
          ? "测速界面已就绪，后端测速接口（asr_model_source_speed_test）待接入。"
          : `测速失败：${msg}`,
      );
    } finally {
      setModelSpeedTesting(false);
    }
  };

  const controlDownload = async (action: "pause" | "resume" | "cancel") => {
    if (!operation || controlPending || !isTauriRuntime()) return;
    setFeedback("");
    setControlPending(action);
    try {
      await ipc.componentAction(action);
    } catch (err) {
      setFeedback(parseAppError(err).message);
      setControlPending("");
    }
  };

  const runAction = async (action: string) => {
    if (operation || !isTauriRuntime()) return;
    setFeedback("");
    setProgress(undefined);
    setControlPending("");
    setOperation(action);
    setRetry("");
    try {
      if (action === "test") {
        await ipc.githubTest(network);
        setFeedback("已连接并读取 GitHub 发布清单");
        return;
      }
      if (["install", "repair", "update", "save"].includes(action)) {
        await onPatchConfig({ github: network });
        if (action === "save") {
          setFeedback("已保存 GitHub 下载方式");
          return;
        }
      }
      const path = action === "import"
        ? await onPickOpenFile?.({ title: "选择 CUDA 组件包", extensions: ["tar.xz"] })
        : undefined;
      if (action === "import" && !path) return;
      const result = await ipc.componentAction(action, path ?? undefined);
      setFeedback(result);
      if (action !== "update") {
        setComponent(await ipc.componentStatus());
        setBackendInfo(action === "remove" ? await ipc.asrGetBackendInfo() : await ipc.asrSelectBackend("cuda"));
      }
    } catch (err) {
      setFeedback(parseAppError(err).message);
      if (!["save", "test"].includes(action)) setRetry(action);
    } finally {
      setOperation("");
      setCudaStage("");
      setProgress(undefined);
      setControlPending("");
    }
  };

  const handleBackendChange = async (preference: LocalComputeBackend) => {
    if (preference === "cuda" && !component?.installed && isTauriRuntime()) {
      if (!component?.supported) {
        setFeedback("未检测到兼容的 NVIDIA 设备，请检查驱动或选择 CPU");
        return;
      }
      await runAction("install");
      return;
    }
    setSwitchingBackend(true);
    try {
      if (isTauriRuntime()) {
        // Sole submit entry: `asr_select_backend` atomically updates config and broadcasts `config:updated`.
        const info = await ipc.asrSelectBackend(preference);
        setBackendInfo(info);
        onNotice(`推理后端偏好已更新为 ${preference.toUpperCase()}`);
      } else {
        await onPatchConfig({
          asr: { local_backend: preference },
        });
        setBackendInfo((prev) =>
          prev
            ? {
                ...prev,
                requested: preference,
                active: preference === "auto" ? "vulkan" : preference,
              }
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
      await onPatchConfig({
        asr: {
          provider: "local_whisper",
          local_model: model.id,
        },
      });
      onNotice(`已切换本地识别模型为「${model.name}」`);
    } catch (err) {
      onNotice(null, `切换模型失败：${parseAppError(err).message}`);
    }
  };

  const handleMirrorChange = async (mirror: ModelMirrorMode) => {
    if (mirror === mirrorModeDraft) return;
    setMirrorModeDraft(mirror);
    if (mirror === "custom") {
      // Edit custom mirror mode + URL locally and submit atomically once validated.
      return;
    }
    if (mirror === savedMirror) {
      return;
    }
    setSavingNetwork(true);
    try {
      await onPatchConfig({ model_mirror: mirror });
      const label =
        mirror === "hf_mirror"
          ? "HF-Mirror（国内镜像）"
          : "Hugging Face 官方源";
      onNotice(`模型下载源已切换为「${label}」`);
    } catch (err) {
      setMirrorModeDraft(savedMirror);
      onNotice(null, `保存下载源失败：${parseAppError(err).message}`);
    } finally {
      setSavingNetwork(false);
    }
  };

  const handleProxyModeChange = async (proxyMode: ProxyMode) => {
    if (proxyMode === proxyModeDraft) return;
    setProxyModeDraft(proxyMode);
    if (proxyMode === "custom") {
      // Edit custom proxy mode + URL locally and submit atomically once validated.
      return;
    }
    if (proxyMode === savedProxyMode) {
      return;
    }
    setSavingNetwork(true);
    try {
      await onPatchConfig({ proxy_mode: proxyMode });
      const label =
        proxyMode === "system" ? "跟随系统代理" : "直连（不使用代理）";
      onNotice(`下载代理模式已切换为「${label}」`);
    } catch (err) {
      setProxyModeDraft(savedProxyMode);
      onNotice(null, `保存代理模式失败：${parseAppError(err).message}`);
    } finally {
      setSavingNetwork(false);
    }
  };

  const handleSaveNetworkEndpoints = async () => {
    const trimmedMirror = customMirrorDraft.trim();
    const trimmedProxy = customProxyDraft.trim();
    if (mirrorModeDraft === "custom") {
      const mirrorErr = validateCustomMirrorUrl(trimmedMirror);
      if (mirrorErr) {
        onNotice(null, mirrorErr);
        return;
      }
    }
    if (proxyModeDraft === "custom") {
      const proxyErr = validateCustomProxyUrl(trimmedProxy);
      if (proxyErr) {
        onNotice(null, proxyErr);
        return;
      }
    }

    const patch: ConfigPatch = {};
    if (mirrorModeDraft === "custom") {
      patch.model_mirror = "custom";
      patch.custom_mirror_url = trimmedMirror;
    }
    if (proxyModeDraft === "custom") {
      patch.proxy_mode = "custom";
      patch.custom_proxy_url = trimmedProxy;
    }

    setSavingNetwork(true);
    try {
      await onPatchConfig(patch);
      onNotice("已保存模型下载网络配置");
    } catch (err) {
      onNotice(null, `保存下载网络配置失败：${parseAppError(err).message}`);
    } finally {
      setSavingNetwork(false);
    }
  };

  const hasUncommittedMirror =
    mirrorModeDraft === "custom" &&
    (savedMirror !== "custom" ||
      customMirrorDraft.trim() !== (config.custom_mirror_url ?? "").trim());
  const hasUncommittedProxy =
    proxyModeDraft === "custom" &&
    (savedProxyMode !== "custom" ||
      customProxyDraft.trim() !== (config.custom_proxy_url ?? "").trim());
  const isCustomNetworkDirty = hasUncommittedMirror || hasUncommittedProxy;
  const hasInvalidSavedCustomNetwork =
    (savedMirror === "custom" && !(config.custom_mirror_url ?? "").trim()) ||
    (savedProxyMode === "custom" && !(config.custom_proxy_url ?? "").trim());
  const isNetworkActionBlocked =
    savingNetwork || isCustomNetworkDirty || hasInvalidSavedCustomNetwork;

  const handleStartDownload = async (
    model: LocalModelInfo,
    overrideSource?: ModelMirrorMode,
  ) => {
    if (!isTauriRuntime()) {
      onNotice("浏览器预览模式下不执行真实模型下载");
      return;
    }
    if (!overrideSource && isNetworkActionBlocked) {
      onNotice(null, "请先应用自定义下载源/代理设置后再开始下载");
      return;
    }
    const attempt = (downloadAttemptSeqRef.current.get(model.id) ?? 0) + 1;
    downloadAttemptSeqRef.current.set(model.id, attempt);
    lastTerminalStatusRef.current.delete(model.id);

    setFailedDownloads((prev) => {
      if (!(model.id in prev)) return prev;
      const next = { ...prev };
      delete next[model.id];
      return next;
    });
    setFailedSources((prev) => {
      if (!(model.id in prev)) return prev;
      const next = { ...prev };
      delete next[model.id];
      return next;
    });
    setDownloads((prev) => ({
      ...prev,
      [model.id]: {
        model_id: model.id,
        downloaded_bytes: 0,
        total_bytes: model.expected_size_bytes,
        status: "starting",
        active_source: overrideSource ?? savedMirror,
      },
    }));

    const runPromise = (async () => {
      try {
        await ipc.asrDownloadModel(model.id);
        if (downloadAttemptSeqRef.current.get(model.id) !== attempt) {
          return;
        }
        await refreshAll();
      } catch (err) {
        if (downloadAttemptSeqRef.current.get(model.id) !== attempt) {
          return;
        }
        setDownloads((prev) => {
          if (!(model.id in prev)) return prev;
          const next = { ...prev };
          delete next[model.id];
          return next;
        });
        const parsed = parseAppError(err);
        const isCancelled =
          parsed.message.toLowerCase().includes("cancel") ||
          parsed.message.includes("已取消");
        if (!isCancelled && !resumingModelsRef.current.has(model.id)) {
          setFailedDownloads((prev) => ({
            ...prev,
            [model.id]: parsed.message,
          }));
          onNotice(null, `下载模型失败：${parsed.message}`);
        }
      } finally {
        if (downloadAttemptSeqRef.current.get(model.id) === attempt) {
          activeDownloadPromisesRef.current.delete(model.id);
        }
      }
    })();

    activeDownloadPromisesRef.current.set(model.id, runPromise);
    await runPromise;
  };

  const handleSwitchMirrorAndResume = async (
    model: LocalModelInfo,
    targetMirror: ModelMirrorMode,
  ) => {
    if (!isTauriRuntime()) return;
    if (isNetworkActionBlocked) {
      onNotice(null, "请先应用自定义下载源/代理设置后再切换续传");
      return;
    }
    if (switchingMirrorModelId === model.id) return;
    setSwitchingMirrorModelId(model.id);
    resumingModelsRef.current.add(model.id);
    try {
      const priorPromise = activeDownloadPromisesRef.current.get(model.id);
      const wasDownloading = Boolean(priorPromise || downloads[model.id]);
      if (targetMirror !== savedMirror) {
        await onPatchConfig({ model_mirror: targetMirror });
      }
      if (wasDownloading) {
        // Pre-register terminal event waiter before cancelling so any in-flight `cancelled` event
        // is consumed while `resumingModelsRef` is still active (even if event arrives slightly
        // after the invoke rejection).
        const waiter = waitForTerminalEvent(model.id, 15000);
        try {
          const cancelled = await ipc.asrCancelDownload(model.id, true);
          if (priorPromise) {
            await priorPromise;
            // Drain any trailing terminal event queued on the WebView event channel.
            if (!lastTerminalStatusRef.current.has(model.id)) {
              await Promise.race([
                waiter.promise,
                new Promise((resolve) => window.setTimeout(resolve, 400)),
              ]);
            }
          } else if (cancelled) {
            const outcome = await waiter.promise;
            if (outcome === "timeout") {
              throw new Error("等待旧下载任务停止超时，请稍后重试续传");
            }
          }
        } finally {
          waiter.cancel();
        }
        if (lastTerminalStatusRef.current.get(model.id) === "completed") {
          await refreshAll();
          return;
        }
      }

      resumingModelsRef.current.delete(model.id);
      const targetLabel =
        targetMirror === "hf_mirror"
          ? "HF-Mirror 国内镜像"
          : "Hugging Face 官方源";
      onNotice(`已切换至${targetLabel}并尝试断点续传…`);
      void handleStartDownload(model, targetMirror);
    } catch (err) {
      onNotice(null, `切换下载源续传失败：${parseAppError(err).message}`);
    } finally {
      resumingModelsRef.current.delete(model.id);
      setSwitchingMirrorModelId(null);
    }
  };

  const handleCancelDownload = async (modelId: string) => {
    if (!isTauriRuntime()) return;
    try {
      await ipc.asrCancelDownload(modelId, false);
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
      await onPatchConfig({
        asr: {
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
  const githubSummary = formatGithubNetworkSummary(network);
  const cudaSpeedMetric = cudaSpeedResult
    ? formatSpeedMetric(cudaSpeedResult)
    : null;
  const modelSpeedMetric = modelSpeedResult
    ? formatSpeedMetric(modelSpeedResult)
    : null;

  return (
    <div className="flex flex-col gap-4">
      {/* Card 1: Compute Backend & CUDA Acceleration */}
      <div className="flex flex-col divide-y divide-[var(--border-subtle)] rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
        {/* Row 1: Active Backend & Preference */}
        <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3.5">
          <div className="flex min-w-0 items-center gap-3">
            <span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-[9px] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] text-[var(--accent-text)]">
              <Cpu className="h-4 w-4" strokeWidth={1.5} />
            </span>
            <div className="min-w-0">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-[13px] font-semibold text-[var(--text-primary)]">
                  推理后端与硬件加速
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
              <p className="mt-0.5 truncate text-xs text-[var(--text-muted)]">
                {backendInfo?.device_name ||
                  component?.device ||
                  "正在探测本机显卡与推理环境…"}
              </p>
            </div>
          </div>

          <div className="flex shrink-0 items-center gap-2">
            <div className="w-[186px]">
              <Select
                aria-label="推理后端偏好"
                value={config.asr.local_backend}
                disabled={switchingBackend || !!operation}
                onChange={(e) =>
                  void handleBackendChange(
                    e.target.value as LocalComputeBackend,
                  )
                }
                options={BACKEND_OPTIONS.filter(
                  (item) => !compact || item.value !== "vulkan",
                )}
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
        </div>

        {/* Row 2: CUDA Runtime Management & Download Source */}
        <div className="flex flex-col gap-3 px-4 py-3.5">
          <div className="flex flex-wrap items-center justify-between gap-3">
            <div className="min-w-0 flex-1">
              <div className="flex flex-wrap items-center gap-2">
                <span className="text-xs font-medium text-[var(--text-primary)]">
                  NVIDIA CUDA 加速组件
                </span>
                {component && (
                  <Badge tone={component.installed ? "live" : "neutral"}>
                    CUDA {component.version} ·{" "}
                    {component.installed ? "已安装" : "未安装"}
                  </Badge>
                )}
                {component && !component.installed && component.bytes > 0 && (
                  <span className="kl-font-mono text-[11.5px] text-[var(--text-muted)]">
                    约 {formatBytes(component.bytes)}
                  </span>
                )}
              </div>
              <p className="mt-1 text-xs text-[var(--text-muted)]">
                {component && !component.supported
                  ? "未检测到兼容的 NVIDIA 显卡或驱动，建议保持 CPU 模式。"
                  : "CPU 已内置可直接运行；启用 CUDA 可大幅降低识别延迟。"}
              </p>
            </div>

            <div className="flex shrink-0 flex-wrap items-center gap-1.5">
              <Button
                size="sm"
                variant={component?.installed ? "secondary" : "primary"}
                disabled={!!operation || !component?.supported}
                onClick={() =>
                  void runAction(component?.installed ? "repair" : "install")
                }
              >
                {component?.installed ? "修复 CUDA" : "下载并启用"}
              </Button>
              <Button
                size="sm"
                variant="ghost"
                disabled={!!operation}
                onClick={() => void runAction("import")}
              >
                离线导入
              </Button>
              {component?.installed && (
                <Button
                  size="sm"
                  variant="ghost"
                  disabled={!!operation}
                  onClick={() => void runAction("remove")}
                >
                  卸载
                </Button>
              )}
            </div>
          </div>

          {/* Clean CUDA Download Source Strip */}
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)]/65 px-3 py-2">
            <div className="flex min-w-0 flex-wrap items-center gap-2 text-xs">
              <Globe
                className="h-3.5 w-3.5 shrink-0 text-[var(--text-muted)]"
                strokeWidth={1.5}
              />
              <span className="text-[var(--text-secondary)]">CUDA 下载源</span>
              <span className="font-medium text-[var(--text-primary)]">
                {githubSummary}
              </span>
              {cudaSpeedMetric && (
                <Badge tone={cudaSpeedMetric.tone}>
                  {cudaSpeedMetric.label}
                </Badge>
              )}
            </div>
            <div className="flex shrink-0 items-center gap-1.5">
              <Button
                size="sm"
                variant="ghost"
                disabled={!!operation || cudaSpeedTesting}
                loading={cudaSpeedTesting}
                leftIcon={<Gauge className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() => void handleCudaSpeedTest()}
              >
                测速
              </Button>
              <Button
                size="sm"
                variant="secondary"
                disabled={!!operation}
                leftIcon={
                  <Settings2 className="h-3.5 w-3.5" strokeWidth={1.5} />
                }
                onClick={() => setGithubDialogOpen(true)}
              >
                配置源与代理
              </Button>
            </div>
          </div>

          {cudaSpeedNote && (
            <p className="text-[11.5px] text-[var(--text-muted)]">
              {cudaSpeedNote}
            </p>
          )}

          {operation && (() => {
          const isDownloading = progress?.status === "downloading";
          const isPaused = progress?.status === "paused";
          const showTransfer = isDownloading || isPaused;
          const canControlCuda =
            (operation === "install" || operation === "repair") && showTransfer;
          const hasTotal = showTransfer && (progress?.total_bytes ?? 0) > 0;
          const rawPct = hasTotal
            ? Math.min(100, (progress.downloaded_bytes / progress.total_bytes) * 100)
            : 0;
          const pctLabel =
            rawPct > 0 && rawPct < 1 ? `${rawPct.toFixed(1)}%` : `${Math.round(rawPct)}%`;
          const fillWidth = hasTotal
            ? progress.downloaded_bytes > 0
              ? Math.max(2.5, rawPct)
              : 0
            : 0;
          const statusLabel = cudaStage || (
            controlPending === "pause"
              ? "正在暂停 CUDA 下载…"
              : controlPending === "resume"
                ? "正在继续 CUDA 下载…"
                : controlPending === "cancel"
                  ? "正在停止 CUDA 下载…"
                  : isPaused
                    ? "CUDA 下载已暂停"
                    : isDownloading
                      ? "正在下载 CUDA 组件…"
                      : operation === "test"
                        ? "正在测试连接…"
                        : progress?.status === "completed" || operation === "import"
                          ? "正在校验并安装组件…"
                          : "正在处理…");

          return (
            <div
              role="status"
              className="flex flex-col gap-2 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)]/60 px-3 py-2.5"
            >
              <div className="flex items-center justify-between gap-3 text-[11.5px]">
                <span className="inline-flex min-w-0 items-center gap-1.5 font-medium text-[var(--text-primary)]">
                  {isPaused && !controlPending ? (
                    <Pause
                      className="h-3.5 w-3.5 shrink-0 text-[var(--status-warn)]"
                      strokeWidth={1.75}
                    />
                  ) : (
                    <Loader2
                      className="h-3.5 w-3.5 shrink-0 animate-spin text-[var(--accent-text)]"
                      strokeWidth={1.75}
                    />
                  )}
                  <span className="truncate">{statusLabel}</span>
                </span>
                {showTransfer && (
                  <span className="kl-tabular kl-font-mono flex shrink-0 items-center gap-1.5 text-[11px] text-[var(--text-secondary)]">
                    <span>
                      {formatBytes(progress.downloaded_bytes)} /{" "}
                      {progress.total_bytes > 0 ? formatBytes(progress.total_bytes) : "—"}
                    </span>
                    {hasTotal && (
                      <span
                        className={
                          isPaused
                            ? "rounded-full bg-[color-mix(in_srgb,var(--status-warn)_14%,transparent)] px-1.5 py-0.5 text-[10.5px] font-semibold text-[var(--status-warn-text)]"
                            : "rounded-full bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10.5px] font-semibold text-[var(--accent-text)]"
                        }
                      >
                        {pctLabel}
                      </span>
                    )}
                  </span>
                )}
              </div>
              <div
                role="progressbar"
                aria-label={statusLabel}
                aria-valuemin={0}
                aria-valuemax={100}
                aria-valuenow={hasTotal ? Math.round(rawPct) : undefined}
                className="relative h-2 w-full overflow-hidden rounded-full bg-[var(--bg-surface)] ring-1 ring-inset ring-[var(--border-subtle)]"
              >
                {hasTotal ? (
                  <div
                    className={
                      isPaused
                        ? "h-full rounded-full bg-[var(--status-warn)]/75 transition-[width] duration-300 ease-out"
                        : "kl-progress-shimmer h-full rounded-full bg-[var(--accent-solid)] transition-[width] duration-300 ease-out"
                    }
                    style={{ width: `${fillWidth}%` }}
                  />
                ) : (
                  <div className="kl-progress-indeterminate h-full rounded-full bg-[var(--accent-solid)]/80" />
                )}
              </div>
              {canControlCuda && (
                <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
                  <span className="text-[11px] text-[var(--text-muted)]">
                    {isPaused ? "已保留下载进度，可随时继续" : "支持断点续传，可随时暂停或停止"}
                  </span>
                  <div className="flex items-center gap-1.5">
                    {isPaused ? (
                      <Button
                        size="sm"
                        variant="secondary"
                        disabled={!!controlPending}
                        loading={controlPending === "resume"}
                        leftIcon={<Play className="h-3 w-3" strokeWidth={1.75} />}
                        onClick={() => void controlDownload("resume")}
                      >
                        继续
                      </Button>
                    ) : (
                      <Button
                        size="sm"
                        variant="secondary"
                        disabled={!!controlPending}
                        loading={controlPending === "pause"}
                        leftIcon={<Pause className="h-3 w-3" strokeWidth={1.75} />}
                        onClick={() => void controlDownload("pause")}
                      >
                        暂停
                      </Button>
                    )}
                    <Button
                      size="sm"
                      variant="ghost"
                      className="hover:text-[var(--status-danger)]"
                      disabled={!!controlPending}
                      loading={controlPending === "cancel"}
                      leftIcon={<Square className="h-3 w-3" strokeWidth={1.75} />}
                      onClick={() => void controlDownload("cancel")}
                    >
                      停止
                    </Button>
                  </div>
                </div>
              )}
            </div>
          );
        })()}

          {feedback && (
            <div
              role="status"
              className="break-all text-xs text-[var(--text-secondary)]"
            >
              {feedback}
            </div>
          )}
          {retry && (
            <div className="flex gap-2">
              <Button
                size="sm"
                variant="secondary"
                onClick={() => void runAction(retry)}
              >
                重试
              </Button>
              <Button
                size="sm"
                variant="ghost"
                onClick={() => {
                  setRetry("");
                  setFeedback("");
                  void handleBackendChange("cpu");
                }}
              >
                使用 CPU
              </Button>
            </div>
          )}
        </div>
      </div>

      {/* Gentle CPU Fallback Explanation */}
      {backendInfo?.fallback_reason && (
        <div className="flex items-start gap-2 rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-warn)_32%,transparent)] bg-[color-mix(in_srgb,var(--status-warn)_8%,transparent)] px-3.5 py-2.5 text-xs text-[var(--text-secondary)]">
          <AlertCircle
            className="mt-0.5 h-3.5 w-3.5 shrink-0 text-[var(--status-warn)]"
            strokeWidth={1.5}
          />
          <p className="leading-relaxed">
            <span className="font-medium text-[var(--text-primary)]">
              已回退至 CPU 推理：
            </span>
            {backendInfo.fallback_reason}
            {component?.installed && backendInfo.requested !== "cpu" && (
              <Button
                size="sm"
                variant="ghost"
                disabled={!!operation || switchingBackend}
                onClick={() => void handleBackendChange("cuda")}
              >
                重试 CUDA
              </Button>
            )}
          </p>
        </div>
      )}

      {/* Card 2: Model Download Source & Speed Test */}
      <div className="flex flex-col gap-3 rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-4 py-3.5">
        <div className="flex flex-wrap items-center justify-between gap-2">
          <div className="flex flex-wrap items-center gap-2">
            <span className="text-[13px] font-semibold text-[var(--text-primary)]">
              模型下载源
            </span>
            {modelSpeedMetric && (
              <Badge tone={modelSpeedMetric.tone}>
                {modelSpeedMetric.label}
              </Badge>
            )}
          </div>
          <Button
            size="sm"
            variant="secondary"
            disabled={savingNetwork || modelSpeedTesting}
            loading={modelSpeedTesting}
            leftIcon={<Gauge className="h-3.5 w-3.5" strokeWidth={1.5} />}
            onClick={() => void handleModelSourceSpeedTest()}
          >
            测速
          </Button>
        </div>

        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2">
          <div className="flex items-center justify-between gap-2 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)]/55 px-3 py-2">
            <span className="inline-flex items-center gap-1.5 text-xs text-[var(--text-secondary)]">
              <Globe
                className="h-3.5 w-3.5 text-[var(--text-muted)]"
                strokeWidth={1.5}
              />
              镜像源
            </span>
            <div
              role="group"
              aria-label="模型下载镜像源"
              className="inline-flex items-center rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5"
            >
              {MIRROR_OPTIONS.map((opt) => {
                const active = mirrorModeDraft === opt.value;
                return (
                  <button
                    key={opt.value}
                    type="button"
                    disabled={savingNetwork}
                    aria-pressed={active}
                    onClick={() => {
                      setModelSpeedResult(null);
                      setModelSpeedNote(null);
                      void handleMirrorChange(opt.value);
                    }}
                    className={`cursor-pointer rounded-[6px] px-2.5 py-1 text-xs transition-colors duration-[130ms] ${
                      active
                        ? "bg-[var(--accent-soft)] font-medium text-[var(--accent-text)]"
                        : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                    }`}
                  >
                    {opt.label}
                  </button>
                );
              })}
            </div>
          </div>

          <div className="flex items-center justify-between gap-2 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)]/55 px-3 py-2">
            <span className="inline-flex items-center gap-1.5 text-xs text-[var(--text-secondary)]">
              <Shield
                className="h-3.5 w-3.5 text-[var(--text-muted)]"
                strokeWidth={1.5}
              />
              代理方式
            </span>
            <div
              role="group"
              aria-label="模型下载代理设置"
              className="inline-flex items-center rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] p-0.5"
            >
              {PROXY_OPTIONS.map((opt) => {
                const active = proxyModeDraft === opt.value;
                return (
                  <button
                    key={opt.value}
                    type="button"
                    disabled={savingNetwork}
                    aria-pressed={active}
                    onClick={() => {
                      setModelSpeedResult(null);
                      setModelSpeedNote(null);
                      void handleProxyModeChange(opt.value);
                    }}
                    className={`cursor-pointer rounded-[6px] px-2.5 py-1 text-xs transition-colors duration-[130ms] ${
                      active
                        ? "bg-[var(--accent-soft)] font-medium text-[var(--accent-text)]"
                        : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                    }`}
                  >
                    {opt.label}
                  </button>
                );
              })}
            </div>
          </div>
        </div>

        {(mirrorModeDraft === "custom" || proxyModeDraft === "custom") && (
          <div className="flex flex-col gap-2.5 border-t border-[var(--border-subtle)] pt-3">
            <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-2">
              {mirrorModeDraft === "custom" && (
                <Input
                  aria-label="自定义镜像前缀地址"
                  placeholder="自定义镜像前缀，如 https://hf-mirror.com"
                  value={customMirrorDraft}
                  onChange={(e) => setCustomMirrorDraft(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      void handleSaveNetworkEndpoints();
                    }
                  }}
                />
              )}
              {proxyModeDraft === "custom" && (
                <Input
                  aria-label="自定义代理地址"
                  placeholder="如 http://127.0.0.1:7890 或 socks5://127.0.0.1:10808"
                  value={customProxyDraft}
                  onChange={(e) => setCustomProxyDraft(e.target.value)}
                  onKeyDown={(e) => {
                    if (e.key === "Enter") {
                      void handleSaveNetworkEndpoints();
                    }
                  }}
                />
              )}
            </div>
            <div className="flex flex-wrap items-center justify-between gap-2">
              <span className="text-[11.5px] text-[var(--text-muted)]">
                {isCustomNetworkDirty
                  ? "自定义地址尚未保存，请先保存后再测速或下载"
                  : "支持 HTTP / HTTPS / SOCKS5 代理，切换源后支持断点续传"}
              </span>
              <Button
                size="sm"
                variant="secondary"
                loading={savingNetwork}
                disabled={!isCustomNetworkDirty}
                leftIcon={<Save className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() => void handleSaveNetworkEndpoints()}
              >
                保存地址
              </Button>
            </div>
          </div>
        )}

        {modelSpeedNote && (
          <p className="text-[11.5px] text-[var(--text-muted)]">
            {modelSpeedNote}
          </p>
        )}
      </div>

      {/* Shared GitHub / CUDA Download Source Dialog */}
      <GithubNetworkDialog
        open={githubDialogOpen}
        onClose={() => setGithubDialogOpen(false)}
        value={network}
        title="CUDA 与更新下载源设置"
        description="CUDA 加速组件与软件内更新共用此下载网络配置。"
        onSave={async (nextNetwork) => {
          await onPatchConfig({ github: nextNetwork });
          setCudaSpeedResult(null);
          setCudaSpeedNote(null);
          onNotice("已保存 CUDA 与更新下载源设置");
        }}
        onSpeedTested={(res) => {
          setCudaSpeedResult(res);
          setCudaSpeedNote(null);
        }}
      />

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

            const activeSource: ModelMirrorMode | undefined =
              progress?.active_source;
            const effectiveDownloadSource: ModelMirrorMode =
              activeSource ?? savedMirror;
            const switchTargetMirror: ModelMirrorMode | null =
              effectiveDownloadSource === "hf_mirror"
                ? "official"
                : effectiveDownloadSource === "official"
                  ? "hf_mirror"
                  : null;
            const lastFailedSource: ModelMirrorMode =
              failedSources[model.id] ?? savedMirror;
            const failedSwitchTarget: ModelMirrorMode =
              lastFailedSource === "hf_mirror" ? "official" : "hf_mirror";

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
                      <>
                        {switchTargetMirror && (
                          <Button
                            size="sm"
                            variant="ghost"
                            disabled={isNetworkActionBlocked}
                            loading={switchingMirrorModelId === model.id}
                            leftIcon={
                              <RotateCw className="h-3.5 w-3.5" strokeWidth={1.5} />
                            }
                            onClick={() =>
                              void handleSwitchMirrorAndResume(
                                model,
                                switchTargetMirror,
                              )
                            }
                          >
                            {switchTargetMirror === "official"
                              ? "切官方续传"
                              : "切镜像续传"}
                          </Button>
                        )}
                        <Button
                          size="sm"
                          variant="ghost"
                          leftIcon={<X className="h-3.5 w-3.5" strokeWidth={1.5} />}
                          onClick={() => void handleCancelDownload(model.id)}
                        >
                          取消
                        </Button>
                      </>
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
                        disabled={isNetworkActionBlocked}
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
                            ? `正在建立下载连接（${formatMirrorSourceLabel(effectiveDownloadSource)}）…`
                            : `正在下载模型权重（${formatMirrorSourceLabel(effectiveDownloadSource)}）…`}
                      </span>
                      <span className="kl-font-mono">
                        {formatBytes(progress.downloaded_bytes)} /{" "}
                        {formatBytes(progress.total_bytes)} ({pct}%)
                      </span>
                    </div>
                    <div className="h-2 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)] ring-1 ring-inset ring-[var(--border-subtle)]">
                      <div
                        className="kl-progress-shimmer h-full rounded-full bg-[var(--accent-solid)] transition-[width] duration-300 ease-out"
                        style={{ width: `${Math.max(4, pct)}%` }}
                      />
                    </div>
                  </div>
                )}

                {!isDownloading && !model.downloaded && failedDownloads[model.id] && (
                  <div className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-danger)_28%,transparent)] bg-[color-mix(in_srgb,var(--status-danger)_6%,transparent)] px-2.5 py-1.5 text-[11.5px]">
                    <span className="min-w-0 flex-1 truncate text-[var(--status-danger)]">
                      下载受阻：{failedDownloads[model.id]}
                    </span>
                    <div className="flex shrink-0 items-center gap-1.5">
                      <Button
                        size="sm"
                        variant="secondary"
                        disabled={isNetworkActionBlocked}
                        loading={switchingMirrorModelId === model.id}
                        onClick={() =>
                          void handleSwitchMirrorAndResume(
                            model,
                            failedSwitchTarget,
                          )
                        }
                      >
                        {failedSwitchTarget === "official"
                          ? "切换官方源续传"
                          : "切换 HF-Mirror 续传"}
                      </Button>
                      <Button
                        size="sm"
                        variant="ghost"
                        disabled={isNetworkActionBlocked}
                        onClick={() => void handleStartDownload(model)}
                      >
                        重试续传
                      </Button>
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
