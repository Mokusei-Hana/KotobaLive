import { useEffect, useState } from "react";
import {
  AlertCircle,
  CheckCircle2,
  Gauge,
  Globe,
  Wifi,
} from "lucide-react";
import {
  Badge,
  type BadgeTone,
  Button,
  Dialog,
  Input,
  SegmentedTabs,
  type SegmentedTabItem,
} from "@/design-system";
import {
  type GithubNetwork,
  type SpeedTestResult,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { isTauriRuntime } from "../../layout";
import { formatBytes } from "../types";

export const GITHUB_MIRROR_PRESETS = [
  "https://ghfast.top",
  "https://gh-proxy.com",
] as const;

const MODE_ITEMS: readonly SegmentedTabItem<GithubNetwork["mode"]>[] = [
  { value: "direct", label: "直连" },
  { value: "mirror", label: "镜像加速" },
  { value: "system", label: "系统代理" },
  { value: "proxy", label: "自定义代理" },
];

export function formatSpeedMetric(result: SpeedTestResult): {
  label: string;
  tone: BadgeTone;
} {
  if (!result.ok) {
    return { label: result.message || "测速失败", tone: "danger" };
  }
  const parts: string[] = [];
  if (result.latency_ms !== null && Number.isFinite(result.latency_ms)) {
    parts.push(`${Math.round(result.latency_ms)} ms`);
  }
  if (result.bytes_per_sec !== null && Number.isFinite(result.bytes_per_sec)) {
    parts.push(`${formatBytes(result.bytes_per_sec)}/s`);
  }
  const mbps = (result.bytes_per_sec ?? 0) / (1024 * 1024);
  const tone: BadgeTone =
    result.bytes_per_sec !== null
      ? mbps >= 3
        ? "live"
        : mbps >= 0.8
          ? "warn"
          : "danger"
      : "live";
  return {
    label: parts.length > 0 ? parts.join(" · ") : "连接正常",
    tone,
  };
}

export function isCommandUnimplementedError(message: string): boolean {
  const lower = message.toLowerCase();
  return (
    lower.includes("not found") ||
    lower.includes("unknown command") ||
    lower.includes("command") && lower.includes("not implemented")
  );
}

export interface GithubNetworkDialogProps {
  open: boolean;
  onClose: () => void;
  value: GithubNetwork;
  title?: string;
  description?: string;
  onSave: (network: GithubNetwork) => Promise<void>;
  onSpeedTested?: (result: SpeedTestResult) => void;
}

export function GithubNetworkDialog({
  open,
  onClose,
  value,
  title = "下载网络与代理设置",
  description = "软件更新、CUDA 和本地媒体组件共用此下载网络配置。",
  onSave,
  onSpeedTested,
}: GithubNetworkDialogProps) {
  const [draft, setDraft] = useState<GithubNetwork>(value);
  const [saving, setSaving] = useState(false);
  const [testingConn, setTestingConn] = useState(false);
  const [testingSpeed, setTestingSpeed] = useState(false);
  const [connFeedback, setConnFeedback] = useState<{
    tone: "live" | "danger" | "neutral";
    text: string;
    latencyMs?: number;
  } | null>(null);
  const [speedResult, setSpeedResult] = useState<SpeedTestResult | null>(null);

  useEffect(() => {
    if (open) {
      setDraft(value);
      setConnFeedback(null);
      setSpeedResult(null);
    }
  }, [open, value]);

  const busy = saving || testingConn || testingSpeed;

  const handleModeChange = (mode: GithubNetwork["mode"]) => {
    setConnFeedback(null);
    setSpeedResult(null);
    if (mode === "mirror") {
      setDraft({
        mode,
        url:
          draft.mode === "mirror" && draft.url
            ? draft.url
            : GITHUB_MIRROR_PRESETS[0],
      });
    } else if (mode === "proxy") {
      setDraft({
        mode,
        url: draft.mode === "proxy" ? (draft.url ?? "") : "",
      });
    } else {
      setDraft({ mode });
    }
  };

  const handleTestConnection = async () => {
    setConnFeedback(null);
    if (!isTauriRuntime()) {
      setConnFeedback({
        tone: "neutral",
        text: "浏览器预览模式下无法发起真实网络检测。",
      });
      return;
    }
    setTestingConn(true);
    const startedAt = performance.now();
    try {
      await ipc.githubTest(draft);
      const latencyMs = Math.max(1, Math.round(performance.now() - startedAt));
      setConnFeedback({
        tone: "live",
        text: "连接正常，可以顺利访问更新与组件下载源。",
        latencyMs,
      });
    } catch (err) {
      setConnFeedback({
        tone: "danger",
        text: parseAppError(err).message,
      });
    } finally {
      setTestingConn(false);
    }
  };

  const handleSpeedTest = async () => {
    setConnFeedback(null);
    setSpeedResult(null);
    if (!isTauriRuntime()) {
      setConnFeedback({
        tone: "neutral",
        text: "测速接口已预留（github_speed_test），等待桌面端后端接入。",
      });
      return;
    }
    setTestingSpeed(true);
    try {
      const res = await ipc.githubSpeedTest(draft);
      setSpeedResult(res);
      onSpeedTested?.(res);
    } catch (err) {
      const msg = parseAppError(err).message;
      if (isCommandUnimplementedError(msg)) {
        setConnFeedback({
          tone: "neutral",
          text: "测速功能界面已就绪，后端测速接口（github_speed_test）待接入。",
        });
      } else {
        setConnFeedback({ tone: "danger", text: `测速失败：${msg}` });
      }
    } finally {
      setTestingSpeed(false);
    }
  };

  const handleSave = async () => {
    setSaving(true);
    try {
      const normalized: GithubNetwork =
        draft.mode === "mirror" || draft.mode === "proxy"
          ? { mode: draft.mode, url: draft.url?.trim() ?? "" }
          : { mode: draft.mode };
      await onSave(normalized);
      onClose();
    } catch (err) {
      setConnFeedback({
        tone: "danger",
        text: `保存失败：${parseAppError(err).message}`,
      });
    } finally {
      setSaving(false);
    }
  };

  const speedMetric = speedResult ? formatSpeedMetric(speedResult) : null;

  return (
    <Dialog
      open={open}
      onClose={onClose}
      title={title}
      description={description}
      footer={
        <>
          <Button size="sm" variant="ghost" disabled={busy} onClick={onClose}>
            取消
          </Button>
          <Button
            size="sm"
            variant="primary"
            loading={saving}
            disabled={busy}
            onClick={() => void handleSave()}
          >
            保存设置
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-4">
        {/* Mode Selector */}
        <div className="flex flex-col gap-2">
          <span className="text-xs font-medium text-[var(--text-primary)]">
            连接方式
          </span>
          <SegmentedTabs<GithubNetwork["mode"]>
            aria-label="下载连接方式"
            variant="control"
            value={draft.mode}
            disabled={busy}
            onChange={handleModeChange}
            items={MODE_ITEMS}
          />
        </div>

        {/* Mirror / Proxy Address Input */}
        {(draft.mode === "mirror" || draft.mode === "proxy") && (
          <div className="flex flex-col gap-2">
            <label className="text-xs font-medium text-[var(--text-primary)]">
              {draft.mode === "mirror" ? "镜像站地址" : "代理服务器地址"}
            </label>
            <Input
              aria-label={draft.mode === "mirror" ? "镜像站地址" : "代理服务器地址"}
              disabled={busy}
              value={draft.url ?? ""}
              placeholder={
                draft.mode === "mirror"
                  ? "https://ghfast.top"
                  : "http://127.0.0.1:7890 或 socks5://127.0.0.1:10808"
              }
              onChange={(e) => setDraft({ ...draft, url: e.target.value })}
            />
            {draft.mode === "mirror" && (
              <div className="flex flex-wrap items-center gap-1.5 text-[11.5px] text-[var(--text-muted)]">
                <span>推荐镜像：</span>
                {GITHUB_MIRROR_PRESETS.map((preset) => {
                  const host = new URL(preset).host;
                  const active = (draft.url ?? "").trim() === preset;
                  return (
                    <button
                      key={preset}
                      type="button"
                      disabled={busy}
                      onClick={() => setDraft({ mode: "mirror", url: preset })}
                      className={`cursor-pointer rounded-full border px-2 py-0.5 text-[11px] transition-colors ${
                        active
                          ? "border-[var(--accent-border)] bg-[var(--accent-soft)] font-medium text-[var(--accent-text)]"
                          : "border-[var(--border-subtle)] bg-[var(--bg-subtle)] text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                      }`}
                    >
                      {host}
                    </button>
                  );
                })}
              </div>
            )}
          </div>
        )}

        {/* Connectivity & Speed Test Strip */}
        <div className="flex flex-col gap-2.5 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)]/70 p-3">
          <div className="flex flex-wrap items-center justify-between gap-2">
            <span className="inline-flex items-center gap-1.5 text-xs font-medium text-[var(--text-primary)]">
              <Globe className="h-3.5 w-3.5 text-[var(--text-muted)]" strokeWidth={1.5} />
              连通性与速度检测
            </span>
            <div className="flex items-center gap-1.5">
              <Button
                size="sm"
                variant="secondary"
                disabled={busy}
                loading={testingConn}
                leftIcon={<Wifi className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() => void handleTestConnection()}
              >
                测试连接
              </Button>
              <Button
                size="sm"
                variant="secondary"
                disabled={busy}
                loading={testingSpeed}
                leftIcon={<Gauge className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() => void handleSpeedTest()}
              >
                测速
              </Button>
            </div>
          </div>

          {speedMetric && speedResult && (
            <div className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-2 text-xs">
              <span className="text-[var(--text-secondary)]">
                {speedResult.resolved_host
                  ? `节点：${speedResult.resolved_host}`
                  : "实测结果"}
              </span>
              <Badge tone={speedMetric.tone}>{speedMetric.label}</Badge>
            </div>
          )}

          {connFeedback && (
            <div
              role="status"
              className={`flex items-center justify-between gap-2 text-xs leading-relaxed ${
                connFeedback.tone === "live"
                  ? "text-[var(--status-live-text)]"
                  : connFeedback.tone === "danger"
                    ? "text-[var(--status-danger-text)]"
                    : "text-[var(--text-secondary)]"
              }`}
            >
              <span className="flex min-w-0 items-start gap-2">
                {connFeedback.tone === "live" ? (
                  <CheckCircle2 className="mt-0.5 h-3.5 w-3.5 shrink-0" strokeWidth={1.6} />
                ) : (
                  <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" strokeWidth={1.6} />
                )}
                <span className="break-words">{connFeedback.text}</span>
              </span>
              {connFeedback.latencyMs !== undefined && (
                <Badge
                  tone={
                    connFeedback.latencyMs < 500
                      ? "live"
                      : connFeedback.latencyMs < 1500
                        ? "warn"
                        : "danger"
                  }
                  className="kl-font-mono shrink-0"
                >
                  {connFeedback.latencyMs} ms
                </Badge>
              )}
            </div>
          )}
        </div>
      </div>
    </Dialog>
  );
}
