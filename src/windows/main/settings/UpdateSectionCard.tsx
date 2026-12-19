import { useEffect, useMemo, useState } from "react";
import {
  AlertTriangle,
  ArrowDownToLine,
  CheckCircle2,
  Clock,
  Globe,
  Loader2,
  Package,
  RefreshCw,
  RotateCcw,
  RotateCw,
  ShieldAlert,
  Sparkles,
  Trash2,
} from "lucide-react";
import {
  Badge,
  type BadgeTone,
  Button,
  Collapsible,
  Dialog,
  SegmentedTabs,
  type SegmentedTabItem,
  Switch,
} from "@/design-system";
import type {
  GithubNetwork,
  UpdateChannel,
  UpdatePhase,
} from "@/lib/ipc";
import {
  buildSelectableComponents,
  formatGithubNetworkSummary,
  hasPendingUpdatePlan,
  isUpdateBusyPhase,
  isUpdateDowngrade,
} from "@/lib/updateUtils";
import { useUpdateStore } from "@/stores/updateStore";
import { GithubNetworkDialog } from "./shared/GithubNetworkDialog";
import { formatBytes } from "./types";

export interface UpdateSectionCardProps {
  githubNetwork?: GithubNetwork;
  isCaptureRunning?: boolean;
  onNotice: (status: string | null, error?: string | null) => void;
  onSaveGithubNetwork: (network: GithubNetwork) => Promise<void>;
}

const CHANNEL_ITEMS: readonly SegmentedTabItem<UpdateChannel>[] = [
  { value: "stable", label: "正式版 (Stable)" },
  { value: "beta", label: "测试版 (Beta)" },
];

function getPhaseBadge(
  phase: UpdatePhase,
  configured: boolean,
  downgrade: boolean,
  target: string | null,
): { label: string; tone: BadgeTone } {
  if (!configured) {
    return { label: "未启用在线更新", tone: "neutral" };
  }
  switch (phase) {
    case "checking":
      return { label: "正在检查…", tone: "accent" };
    case "feed_unavailable":
      return { label: "暂无更新清单", tone: "neutral" };
    case "current":
      return { label: "已是最新", tone: "live" };
    case "available":
      return downgrade
        ? { label: `可回退 v${target ?? ""}`, tone: "warn" }
        : { label: `发现 v${target ?? ""}`, tone: "accent" };
    case "downloading":
      return { label: "正在下载", tone: "accent" };
    case "ready":
      return { label: "更新已就绪", tone: "live" };
    case "deferred":
      return { label: "待重启安装", tone: "warn" };
    case "restarting":
      return { label: "正在重启更新", tone: "accent" };
    case "applied":
      return { label: "已应用更新", tone: "live" };
    case "rolled_back":
      return { label: "更新已回滚", tone: "danger" };
    case "failed":
      return { label: "更新失败", tone: "danger" };
    case "idle":
    default:
      return { label: "未检查", tone: "neutral" };
  }
}

export function UpdateSectionCard({
  githubNetwork,
  isCaptureRunning = false,
  onNotice,
  onSaveGithubNetwork,
}: UpdateSectionCardProps) {
  const status = useUpdateStore((s) => s.status);
  const busyAction = useUpdateStore((s) => s.busyAction);
  const configure = useUpdateStore((s) => s.configure);
  const check = useUpdateStore((s) => s.check);
  const download = useUpdateStore((s) => s.download);
  const defer = useUpdateStore((s) => s.defer);
  const restart = useUpdateStore((s) => s.restart);
  const discard = useUpdateStore((s) => s.discard);

  const [selectedIds, setSelectedIds] = useState<string[]>(["app"]);
  const [downgradeDialogOpen, setDowngradeDialogOpen] = useState(false);
  const [networkDialogOpen, setNetworkDialogOpen] = useState(false);
  const [pendingChannelSwitch, setPendingChannelSwitch] =
    useState<UpdateChannel | null>(null);

  const selectableComponents = useMemo(
    () => buildSelectableComponents(status.changes, status.target),
    [status.changes, status.target],
  );

  // Sync default component selection whenever target or available changes refresh.
  const componentKey = useMemo(
    () =>
      `${status.target ?? ""}:${selectableComponents.map((c) => `${c.id}@${c.version}`).join(",")}`,
    [selectableComponents, status.target],
  );

  useEffect(() => {
    const defaults = selectableComponents
      .filter((c) => c.defaultSelected)
      .map((c) => c.id);
    if (defaults.length > 0) {
      setSelectedIds(defaults);
    } else if (selectableComponents.length > 0) {
      setSelectedIds([selectableComponents[0]!.id]);
    } else {
      setSelectedIds([]);
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [componentKey]);

  const isBusy = isUpdateBusyPhase(status.phase) || busyAction !== null;
  const hasPending = hasPendingUpdatePlan(status.phase);
  const isDowngrade = isUpdateDowngrade(status.current, status.target);
  const badge = getPhaseBadge(
    status.phase,
    status.configured,
    isDowngrade,
    status.target,
  );
  const networkSummary = useMemo(
    () => formatGithubNetworkSummary(githubNetwork),
    [githubNetwork],
  );

  const selectedComponents = useMemo(
    () => selectableComponents.filter((c) => selectedIds.includes(c.id)),
    [selectableComponents, selectedIds],
  );
  const selectedTotalBytes = useMemo(
    () => selectedComponents.reduce((sum, c) => sum + c.size, 0),
    [selectedComponents],
  );
  const onlyResourcesSelected =
    selectedComponents.length > 0 &&
    selectedComponents.every((c) => c.kind === "app" && c.resourceOnly);
  const cudaWithoutApp =
    selectedIds.includes("cuda") &&
    !selectedIds.includes("app") &&
    selectableComponents.some((c) => c.id === "app");

  const toggleComponent = (id: string) => {
    setSelectedIds((prev) =>
      prev.includes(id) ? prev.filter((item) => item !== id) : [...prev, id],
    );
  };

  const applyChannelSwitch = async (nextChannel: UpdateChannel) => {
    try {
      const next = await configure(nextChannel, status.settings.automatic, true);
      if (next.phase === "available") {
        onNotice(
          `已切换至 ${nextChannel === "beta" ? "测试版 (Beta)" : "正式版 (Stable)"}，发现版本 v${next.target ?? ""}`,
        );
      } else if (next.phase === "feed_unavailable") {
        onNotice(`已切换更新通道。${next.message}`);
      } else if (next.phase === "current") {
        onNotice(
          `已切换至 ${nextChannel === "beta" ? "测试版 (Beta)" : "正式版 (Stable)"}，当前已是最新`,
        );
      } else {
        onNotice(
          `已切换更新通道为 ${nextChannel === "beta" ? "测试版 (Beta)" : "正式版 (Stable)"}`,
        );
      }
    } catch (err) {
      const switched = useUpdateStore.getState().status.settings.channel === nextChannel;
      const reason = switched ? "已切换更新通道，但检查更新失败" : "切换更新通道失败";
      onNotice(null, `${reason}：${(err as Error).message}`);
    }
  };

  const handleChannelChange = (nextChannel: UpdateChannel) => {
    if (nextChannel === status.settings.channel || isBusy) return;
    if (hasPending) {
      setPendingChannelSwitch(nextChannel);
      return;
    }
    void applyChannelSwitch(nextChannel);
  };

  const handleToggleAutomatic = async (automatic: boolean) => {
    try {
      await configure(status.settings.channel, automatic, false);
      onNotice(automatic ? "已开启自动检查更新" : "已关闭自动检查更新");
    } catch (err) {
      onNotice(null, `保存自动更新设置失败：${(err as Error).message}`);
    }
  };

  const handleCheck = async () => {
    try {
      const next = await check();
      if (next.phase === "feed_unavailable") {
        onNotice(next.message);
      } else if (next.phase === "current") {
        onNotice(`当前已是最新版本（v${next.current}）`);
      } else if (next.phase === "available") {
        onNotice(
          isUpdateDowngrade(next.current, next.target)
            ? `检测到可回退的正式版本 v${next.target ?? ""}`
            : `发现新版本 v${next.target ?? ""}`,
        );
      }
    } catch (err) {
      onNotice(null, `检查更新失败：${(err as Error).message}`);
    }
  };

  const runDownload = async (allowDowngrade: boolean) => {
    if (selectedIds.length === 0) {
      onNotice(null, "请至少选择一项要更新的组件");
      return;
    }
    try {
      const next = await download(selectedIds, allowDowngrade);
      if (next.phase === "applied") {
        onNotice("随附文档与资源已更新完成，无需重启");
      } else if (next.phase === "ready") {
        onNotice(`v${next.target ?? ""} 已下载并校验完成，可随时重启安装`);
      }
    } catch (err) {
      onNotice(null, `下载更新失败：${(err as Error).message}`);
    }
  };

  const handleClickDownload = () => {
    if (selectedIds.length === 0) {
      onNotice(null, "请至少选择一项要更新的组件");
      return;
    }
    if (isDowngrade) {
      setDowngradeDialogOpen(true);
      return;
    }
    void runDownload(false);
  };

  const handleDefer = async () => {
    try {
      await defer();
      onNotice("已推迟重启，稍后可在系统设置中随时完成安装");
    } catch (err) {
      onNotice(null, `操作失败：${(err as Error).message}`);
    }
  };

  const handleRestart = async () => {
    if (isCaptureRunning) {
      onNotice(null, "当前正在运行实时字幕，请先停止实时字幕后再重启更新");
      return;
    }
    try {
      await restart();
    } catch (err) {
      onNotice(null, `重启更新失败：${(err as Error).message}`);
    }
  };

  const handleDiscard = async () => {
    try {
      await discard();
      onNotice("已取消当前更新计划（已下载的缓存可复用）");
    } catch (err) {
      onNotice(null, `取消更新计划失败：${(err as Error).message}`);
    }
  };

  const hasDownloadTotal = status.total > 0;
  const downloadPct = hasDownloadTotal
    ? Math.min(100, (status.downloaded / status.total) * 100)
    : 0;
  const downloadPctLabel =
    downloadPct > 0 && downloadPct < 1
      ? `${downloadPct.toFixed(1)}%`
      : `${Math.round(downloadPct)}%`;
  const downloadFillWidth = hasDownloadTotal
    ? status.downloaded > 0
      ? Math.max(2.5, downloadPct)
      : 0
    : 0;

  const stagedTotalBytes = useMemo(
    () => status.changes.reduce((sum, item) => sum + item.size, 0),
    [status.changes],
  );

  return (
    <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
      {/* Header */}
      <div className="flex flex-wrap items-center justify-between gap-3 border-b border-[var(--border-subtle)] px-4 py-3.5">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <h2 className="text-sm font-semibold text-[var(--text-primary)]">
              软件更新
            </h2>
            <Badge tone={badge.tone}>{badge.label}</Badge>
            <Badge tone="neutral" className="kl-font-mono">
              v{status.current}
            </Badge>
            <Badge tone="neutral">
              {status.portable ? "便携版" : "安装版"}
            </Badge>
          </div>
          <p className="mt-1 text-xs text-[var(--text-muted)]">
            检查并安装新版本，下载过程不会中断正在运行的字幕。
          </p>
        </div>

        <div className="flex shrink-0 flex-wrap items-center gap-2">
          <Button
            size="sm"
            variant="secondary"
            leftIcon={<Globe className="h-3.5 w-3.5" strokeWidth={1.5} />}
            onClick={() => setNetworkDialogOpen(true)}
            title="配置软件更新、CUDA 和本地媒体组件的下载网络、镜像或代理"
          >
            下载网络 · {networkSummary}
          </Button>
          {status.configured && !hasPending && (
            <Button
              size="sm"
              variant="primary"
              disabled={isBusy}
              loading={
                status.phase === "checking" || busyAction === "check"
              }
              leftIcon={
                <RefreshCw className="h-3.5 w-3.5" strokeWidth={1.5} />
              }
              onClick={() => void handleCheck()}
            >
              检查更新
            </Button>
          )}
          {hasPending && (
            <Button
              size="sm"
              variant="primary"
              disabled={isCaptureRunning || isBusy}
              loading={
                status.phase === "restarting" || busyAction === "restart"
              }
              leftIcon={
                <RotateCw className="h-3.5 w-3.5" strokeWidth={1.5} />
              }
              onClick={() => void handleRestart()}
              title={
                isCaptureRunning
                  ? "请先停止实时字幕后再重启更新"
                  : "重启应用并完成更新安装"
              }
            >
              立即重启并安装
            </Button>
          )}
        </div>
      </div>

      {/* Body */}
      <div className="flex flex-col gap-3.5 px-4 py-3.5">
        {!status.configured && (
          <div className="flex items-start gap-2.5 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-3.5 py-2.5 text-xs text-[var(--text-secondary)]">
            <ShieldAlert
              className="mt-0.5 h-4 w-4 shrink-0 text-[var(--text-muted)]"
              strokeWidth={1.5}
            />
            <div>
              <p className="font-medium text-[var(--text-primary)]">
                当前构建未启用在线更新
              </p>
              <p className="mt-0.5 text-[var(--text-muted)]">
                本地开发或自行编译的版本暂不支持自动在线更新，如需体验请使用官方发布的正式版或测试版。
              </p>
            </div>
          </div>
        )}

        {/* Channel & Automatic Check Controls */}
        <div className="flex flex-wrap items-center justify-between gap-3 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)]/65 px-3.5 py-2.5">
          <div className="flex flex-wrap items-center gap-2.5">
            <span className="text-xs font-medium text-[var(--text-secondary)]">
              更新通道
            </span>
            <SegmentedTabs<UpdateChannel>
              aria-label="选择软件更新通道"
              variant="control"
              value={status.settings.channel}
              onChange={handleChannelChange}
              disabled={!status.configured || isBusy}
              items={CHANNEL_ITEMS}
            />
          </div>

          <Switch
            checked={status.settings.automatic}
            disabled={!status.configured || isBusy}
            onChange={(checked) => void handleToggleAutomatic(checked)}
            label="自动检查并后台暂存主程序"
            description="不主动重启，也不自动下载 CUDA、模型或降级"
          />
        </div>

        {/* Phase: Checking */}
        {status.phase === "checking" && (
          <div
            role="status"
            className="flex items-center gap-2.5 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-subtle)] px-3.5 py-3 text-xs text-[var(--text-secondary)]"
          >
            <Loader2
              className="h-4 w-4 shrink-0 animate-spin text-[var(--accent-text)]"
              strokeWidth={1.75}
            />
            <span>
              正在检查{" "}
              {status.settings.channel === "beta"
                ? "Beta 测试版"
                : "Stable 正式版"}{" "}
              是否有可用更新…
            </span>
          </div>
        )}

        {status.phase === "feed_unavailable" && (
          <p role="status" className="text-xs text-[var(--text-secondary)]">
            {status.message}
          </p>
        )}

        {/* Phase: Current */}
        {status.phase === "current" && (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-live)_25%,transparent)] bg-[color-mix(in_srgb,var(--status-live)_7%,transparent)] px-3.5 py-2.5 text-xs">
            <span className="inline-flex items-center gap-2 text-[var(--status-live-text)]">
              <CheckCircle2 className="h-4 w-4 shrink-0" strokeWidth={1.6} />
              <span>
                当前已是最新版本
                {status.target ? `（通道最新：v${status.target}）` : ""}
              </span>
            </span>
          </div>
        )}

        {/* Phase: Applied */}
        {status.phase === "applied" && (
          <div className="flex flex-wrap items-center justify-between gap-2 rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-live)_28%,transparent)] bg-[color-mix(in_srgb,var(--status-live)_8%,transparent)] px-3.5 py-2.5 text-xs">
            <span className="inline-flex items-center gap-2 text-[var(--status-live-text)]">
              <Sparkles className="h-4 w-4 shrink-0" strokeWidth={1.6} />
              <span>
                更新已安装完成，当前版本{" "}
                <strong className="kl-font-mono">v{status.current}</strong>。
              </span>
            </span>
          </div>
        )}

        {/* Phase: Rolled Back */}
        {status.phase === "rolled_back" && (
          <div
            role="alert"
            className="flex flex-col gap-2.5 rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-danger)_32%,transparent)] bg-[color-mix(in_srgb,var(--status-danger)_8%,transparent)] px-3.5 py-3 text-xs"
          >
            <div className="flex items-start gap-2 text-[var(--status-danger-text)]">
              <AlertTriangle
                className="mt-0.5 h-4 w-4 shrink-0"
                strokeWidth={1.7}
              />
              <div className="min-w-0 flex-1">
                <p className="font-medium">
                  上次更新启动验证失败，已自动回滚至 v{status.current}
                </p>
                {status.message && (
                  <p className="mt-1 break-words text-[var(--text-secondary)]">
                    原因：{status.message}
                  </p>
                )}
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              <Button
                size="sm"
                variant="secondary"
                disabled={isBusy}
                leftIcon={
                  <RefreshCw className="h-3.5 w-3.5" strokeWidth={1.5} />
                }
                onClick={() => void handleCheck()}
              >
                重新检查更新
              </Button>
              <Button
                size="sm"
                variant="ghost"
                disabled={isBusy}
                onClick={() => void handleDiscard()}
              >
                清除提示
              </Button>
            </div>
          </div>
        )}

        {/* Phase: Failed */}
        {status.phase === "failed" && (
          <div
            role="alert"
            className="flex flex-col gap-2.5 rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-danger)_32%,transparent)] bg-[color-mix(in_srgb,var(--status-danger)_8%,transparent)] px-3.5 py-3 text-xs"
          >
            <div className="flex items-start gap-2 text-[var(--status-danger-text)]">
              <AlertTriangle
                className="mt-0.5 h-4 w-4 shrink-0"
                strokeWidth={1.7}
              />
              <div className="min-w-0 flex-1">
                <p className="font-medium">更新检查或下载未完成</p>
                {status.message && (
                  <p className="mt-1 break-words text-[var(--text-secondary)]">
                    {status.message}
                  </p>
                )}
              </div>
            </div>
            <div className="flex flex-wrap items-center gap-2">
              {status.target && selectableComponents.length > 0 && (
                <Button
                  size="sm"
                  variant="primary"
                  disabled={isBusy}
                  leftIcon={
                    <ArrowDownToLine
                      className="h-3.5 w-3.5"
                      strokeWidth={1.5}
                    />
                  }
                  onClick={handleClickDownload}
                >
                  重试下载
                </Button>
              )}
              <Button
                size="sm"
                variant="secondary"
                disabled={isBusy}
                leftIcon={
                  <RefreshCw className="h-3.5 w-3.5" strokeWidth={1.5} />
                }
                onClick={() => void handleCheck()}
              >
                重新检查
              </Button>
              <Button
                size="sm"
                variant="ghost"
                disabled={isBusy}
                leftIcon={
                  <RotateCcw className="h-3.5 w-3.5" strokeWidth={1.5} />
                }
                onClick={() => void handleDiscard()}
              >
                取消并重置
              </Button>
            </div>
          </div>
        )}

        {/* Phase: Available (or Failed with cached available list) */}
        {status.phase === "available" && status.target && (
          <div className="flex flex-col gap-3 rounded-[var(--radius-control)] border border-[var(--border-strong)] bg-[var(--bg-subtle)]/40 p-3.5">
            <div className="flex flex-wrap items-center justify-between gap-2">
              <div className="flex flex-wrap items-center gap-2">
                <Package
                  className="h-4 w-4 shrink-0 text-[var(--accent-text)]"
                  strokeWidth={1.6}
                />
                <span className="text-[13px] font-semibold text-[var(--text-primary)]">
                  {isDowngrade ? "回退至正式版本" : "新版本可用"}
                </span>
                <span className="kl-font-mono text-xs text-[var(--text-secondary)]">
                  v{status.current} → v{status.target}
                </span>
              </div>
              <Badge tone={status.settings.channel === "beta" ? "warn" : "accent"}>
                {status.settings.channel === "beta" ? "Beta" : "Stable"}
              </Badge>
            </div>

            {isDowngrade && (
              <div className="flex items-start gap-2 rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-warn)_30%,transparent)] bg-[color-mix(in_srgb,var(--status-warn)_10%,transparent)] px-3 py-2 text-xs text-[var(--status-warn-text)]">
                <AlertTriangle
                  className="mt-0.5 h-3.5 w-3.5 shrink-0"
                  strokeWidth={1.7}
                />
                <span>
                  目标正式版（v{status.target}）低于当前预发布版（v
                  {status.current}
                  ）。仅当您希望退出测试通道回到正式版时才应下载，点击下载后将再次向您确认。
                </span>
              </div>
            )}

            {/* Untrusted Release Notes (Plain Text) */}
            {status.notes.trim().length > 0 && (
              <div className="flex flex-col gap-1">
                <span className="text-[11.5px] font-medium text-[var(--text-secondary)]">
                  版本说明
                </span>
                <div className="max-h-40 overflow-y-auto rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-3 py-2.5 text-xs leading-relaxed whitespace-pre-wrap break-words text-[var(--text-secondary)]">
                  {status.notes}
                </div>
              </div>
            )}

            {/* Selectable Components */}
            {selectableComponents.length > 0 && (
              <div className="flex flex-col gap-1.5">
                <span className="text-[11.5px] font-medium text-[var(--text-secondary)]">
                  选择要下载的组件（仅列出与本机有差异的项）
                </span>
                <div className="divide-y divide-[var(--border-subtle)] overflow-hidden rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
                  {selectableComponents.map((item) => {
                    const checked = selectedIds.includes(item.id);
                    return (
                      <label
                        key={item.id}
                        className="flex cursor-pointer items-start gap-2.5 px-3 py-2.5 transition-colors hover:bg-[var(--bg-subtle)]/60"
                      >
                        <input
                          type="checkbox"
                          checked={checked}
                          disabled={isBusy}
                          onChange={() => toggleComponent(item.id)}
                          className="mt-0.5 h-3.5 w-3.5 shrink-0 accent-[var(--accent-solid)]"
                        />
                        <div className="min-w-0 flex-1">
                          <div className="flex flex-wrap items-center justify-between gap-2">
                            <span className="text-xs font-medium text-[var(--text-primary)]">
                              {item.label}
                            </span>
                            <span className="kl-tabular kl-font-mono text-[11px] text-[var(--text-secondary)]">
                              v{item.version} · {formatBytes(item.size)}
                            </span>
                          </div>
                          <p className="mt-0.5 text-[11.5px] text-[var(--text-muted)]">
                            {item.description}
                          </p>
                        </div>
                      </label>
                    );
                  })}
                </div>
                {cudaWithoutApp && (
                  <p className="text-[11.5px] text-[var(--status-warn-text)]">
                    提示：若新版本 CUDA 运行库与当前主程序版本不匹配，需要同时勾选「主程序与随附资源」。
                  </p>
                )}
              </div>
            )}

            {/* Download Action Row */}
            <div className="flex flex-wrap items-center justify-between gap-2 pt-0.5">
              <span className="kl-tabular text-xs text-[var(--text-muted)]">
                已选 {selectedComponents.length} 项 · 预计下载{" "}
                <strong className="kl-font-mono text-[var(--text-secondary)]">
                  {formatBytes(selectedTotalBytes)}
                </strong>
              </span>
              <Button
                size="sm"
                variant={isDowngrade ? "danger" : "primary"}
                disabled={isBusy || selectedIds.length === 0}
                loading={busyAction === "download"}
                leftIcon={
                  <ArrowDownToLine className="h-3.5 w-3.5" strokeWidth={1.6} />
                }
                onClick={handleClickDownload}
              >
                {isDowngrade
                  ? `回退并下载 v${status.target}`
                  : onlyResourcesSelected
                    ? "下载并立即应用"
                    : "下载所选更新"}
              </Button>
            </div>
          </div>
        )}

        {/* Phase: Downloading */}
        {status.phase === "downloading" && (
          <div
            role="status"
            className="flex flex-col gap-2.5 rounded-[var(--radius-control)] border border-[var(--border-strong)] bg-[var(--bg-subtle)]/50 px-3.5 py-3"
          >
            <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
              <span className="inline-flex min-w-0 items-center gap-2 font-medium text-[var(--text-primary)]">
                <Loader2
                  className="h-3.5 w-3.5 shrink-0 animate-spin text-[var(--accent-text)]"
                  strokeWidth={1.8}
                />
                <span className="truncate">
                  正在下载{" "}
                  <span className="kl-font-mono">
                    {status.file || "更新文件"}
                  </span>
                </span>
                {status.fallback && (
                  <Badge tone="warn">已切换完整包下载</Badge>
                )}
              </span>

              <span className="kl-tabular kl-font-mono flex shrink-0 items-center gap-1.5 text-[11.5px] text-[var(--text-secondary)]">
                <span>
                  {formatBytes(status.downloaded)} /{" "}
                  {hasDownloadTotal ? formatBytes(status.total) : "—"}
                </span>
                {hasDownloadTotal && (
                  <span className="rounded-full bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10.5px] font-semibold text-[var(--accent-text)]">
                    {downloadPctLabel}
                  </span>
                )}
              </span>
            </div>

            <div className="h-1.5 w-full overflow-hidden rounded-full bg-[var(--bg-surface)]">
              {hasDownloadTotal ? (
                <div
                  className="kl-progress-shimmer h-full rounded-full bg-[var(--accent-solid)] transition-[width] duration-150"
                  style={{ width: `${downloadFillWidth}%` }}
                />
              ) : (
                <div className="kl-progress-indeterminate h-full rounded-full bg-[var(--accent-solid)]" />
              )}
            </div>

            <p className="text-[11.5px] text-[var(--text-muted)]">
              下载完成后会自动校验文件完整性，不会影响正在进行的字幕识别。
            </p>
          </div>
        )}

        {/* Phase: Ready / Deferred */}
        {hasPending && (
          <div className="flex flex-col gap-3 rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-live)_30%,transparent)] bg-[color-mix(in_srgb,var(--status-live)_6%,transparent)] p-3.5">
            <div className="flex flex-wrap items-start justify-between gap-2">
              <div className="flex items-start gap-2">
                {status.phase === "deferred" ? (
                  <Clock
                    className="mt-0.5 h-4 w-4 shrink-0 text-[var(--status-warn)]"
                    strokeWidth={1.6}
                  />
                ) : (
                  <CheckCircle2
                    className="mt-0.5 h-4 w-4 shrink-0 text-[var(--status-live)]"
                    strokeWidth={1.6}
                  />
                )}
                <div>
                  <p className="text-[13px] font-semibold text-[var(--text-primary)]">
                    {status.phase === "deferred"
                      ? `已推迟的更新 v${status.target ?? ""} 等待安装`
                      : `更新 v${status.target ?? ""} 已校验就绪`}
                  </p>
                  <p className="mt-0.5 text-xs text-[var(--text-secondary)]">
                    已准备好 {status.changes.length} 项更新文件（共{" "}
                    <span className="kl-font-mono">
                      {formatBytes(stagedTotalBytes)}
                    </span>
                    ），重启应用后将自动完成替换并重新打开。
                  </p>
                </div>
              </div>
            </div>

            {isCaptureRunning && (
              <div className="flex items-start gap-2 rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-warn)_32%,transparent)] bg-[color-mix(in_srgb,var(--status-warn)_11%,transparent)] px-3 py-2 text-xs text-[var(--status-warn-text)]">
                <AlertTriangle
                  className="mt-0.5 h-3.5 w-3.5 shrink-0"
                  strokeWidth={1.7}
                />
                <span>
                  当前正在运行实时字幕，已启用重启保护。请先在实时页面手动停止字幕，再重启安装更新。
                </span>
              </div>
            )}

            {status.notes.trim().length > 0 && (
              <Collapsible title="查看更新说明" defaultOpen={false}>
                <div className="max-h-40 overflow-y-auto text-xs leading-relaxed whitespace-pre-wrap break-words text-[var(--text-secondary)]">
                  {status.notes}
                </div>
              </Collapsible>
            )}

            <div className="flex flex-wrap items-center justify-end gap-2">
              <Button
                size="sm"
                variant="ghost"
                disabled={isBusy}
                loading={busyAction === "discard"}
                leftIcon={<Trash2 className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() => void handleDiscard()}
              >
                取消此更新
              </Button>
              {status.phase === "ready" && (
                <Button
                  size="sm"
                  variant="secondary"
                  disabled={isBusy}
                  loading={busyAction === "defer"}
                  leftIcon={
                    <Clock className="h-3.5 w-3.5" strokeWidth={1.5} />
                  }
                  onClick={() => void handleDefer()}
                >
                  稍后重启
                </Button>
              )}
              <Button
                size="sm"
                variant="primary"
                disabled={isCaptureRunning || isBusy}
                loading={busyAction === "restart"}
                leftIcon={
                  <RotateCw className="h-3.5 w-3.5" strokeWidth={1.5} />
                }
                onClick={() => void handleRestart()}
              >
                立即重启并安装
              </Button>
            </div>
          </div>
        )}

        {/* Phase: Restarting */}
        {status.phase === "restarting" && (
          <div
            role="status"
            className="flex items-center gap-2.5 rounded-[var(--radius-control)] border border-[var(--accent-border)] bg-[var(--accent-soft)] px-3.5 py-3 text-xs text-[var(--accent-text)]"
          >
            <Loader2
              className="h-4 w-4 shrink-0 animate-spin"
              strokeWidth={1.8}
            />
            <span>正在退出并启动更新安装，请稍候…</span>
          </div>
        )}
      </div>

      {/* Download Network & Proxy Dialog (inline, no tab jump) */}
      <GithubNetworkDialog
        open={networkDialogOpen}
        onClose={() => setNetworkDialogOpen(false)}
        value={githubNetwork ?? { mode: "direct" }}
        onSave={async (nextNetwork) => {
          await onSaveGithubNetwork(nextNetwork);
          onNotice("已保存下载网络设置");
        }}
      />

      {/* Downgrade Confirmation Dialog */}
      <Dialog
        open={downgradeDialogOpen}
        onClose={() => setDowngradeDialogOpen(false)}
        title="确认回退至正式版？"
        description={`将从当前预发布版 v${status.current} 回退到 Stable 正式版 v${status.target ?? ""}。`}
        footer={
          <>
            <Button
              size="sm"
              variant="ghost"
              onClick={() => setDowngradeDialogOpen(false)}
            >
              取消
            </Button>
            <Button
              size="sm"
              variant="danger"
              loading={busyAction === "download"}
              onClick={() => {
                setDowngradeDialogOpen(false);
                void runDownload(true);
              }}
            >
              确认回退并下载
            </Button>
          </>
        }
      >
        <p className="leading-relaxed">
          下载完成后不会立即强制重启，仍需您手动确认重启安装。本地词典、生词本与配置文件保持向后兼容，但测试版新增的实验性功能在正式版中可能不可用。
        </p>
      </Dialog>

      {/* Channel Switch Discard Pending Confirmation Dialog */}
      <Dialog
        open={pendingChannelSwitch !== null}
        onClose={() => setPendingChannelSwitch(null)}
        title="切换更新通道并取消已暂存更新？"
        description={`当前已有待安装的更新 v${status.target ?? ""}。`}
        footer={
          <>
            <Button
              size="sm"
              variant="ghost"
              onClick={() => setPendingChannelSwitch(null)}
            >
              保留当前更新
            </Button>
            <Button
              size="sm"
              variant="primary"
              loading={busyAction === "configure"}
              onClick={() => {
                const targetChannel = pendingChannelSwitch;
                setPendingChannelSwitch(null);
                if (targetChannel) {
                  void applyChannelSwitch(targetChannel);
                }
              }}
            >
              切换并重新检查
            </Button>
          </>
        }
      >
        <p className="leading-relaxed">
          切换至{" "}
          <strong>
            {pendingChannelSwitch === "beta"
              ? "测试版 (Beta)"
              : "正式版 (Stable)"}
          </strong>{" "}
          通道会撤销当前待重启计划，并自动检查新通道的可用版本。
        </p>
      </Dialog>
    </section>
  );
}
