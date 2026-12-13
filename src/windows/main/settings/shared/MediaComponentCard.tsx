import { useState } from "react";
import { Film, Globe, Pause, Play, RefreshCw, Trash2, Wrench } from "lucide-react";
import { Badge, Button, Dialog, Switch } from "@/design-system";
import {
  type AppConfig,
  type ConfigPatch,
  type GithubNetwork,
  type MediaComponentAction,
  parseAppError,
} from "@/lib/ipc";
import { mediaAction, useMediaComponent } from "@/stores/mediaComponentStore";
import { formatBytes } from "../types";
import { GithubNetworkDialog } from "./GithubNetworkDialog";

interface Props {
  compact?: boolean;
  github?: GithubNetwork;
  onPatchConfig: (patch: ConfigPatch) => Promise<AppConfig>;
  onNotice: (message: string | null, error?: string | null) => void;
}

export function MediaComponentCard({ compact, github, onPatchConfig, onNotice }: Props) {
  const status = useMediaComponent((s) => s.status);
  const [networkOpen, setNetworkOpen] = useState(false);
  const [removeOpen, setRemoveOpen] = useState(false);
  if (!status) return null;

  const { phase, enabled, installed_version: installed, restart_required: restart, error, retry } = status;
  const transfer = phase === "downloading" || phase === "paused";
  const paused = phase === "paused";
  const busy = phase !== "idle" && phase !== "failed";
  const percent = Math.min(100, Math.round(100 * status.downloaded / status.bytes));
  const label = {
    idle: restart ? "待重启" : enabled ? "已启用" : installed ? "已禁用" : "可选",
    checking: "正在检查",
    downloading: "下载中",
    paused: "已暂停",
    installing: "校验并安装中",
    removing: "正在停用",
    failed: "操作失败",
  }[phase];

  function run(action: MediaComponentAction) {
    void mediaAction(action).catch((e) => {
      // Download/installation failures are already persisted in the shared snapshot.
      if (!useMediaComponent.getState().status?.error) onNotice(null, parseAppError(e).message);
    });
  }

  return (
    <section className="rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)]">
      <div className="flex flex-wrap items-center justify-between gap-3 px-4 py-3">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-center gap-2">
            <Film className="h-4 w-4 text-[var(--accent-text)]" strokeWidth={1.6} />
            <h2 className="text-sm font-semibold text-[var(--text-primary)]">本地媒体</h2>
            <Badge tone={error ? "danger" : restart || paused ? "warn" : busy ? "accent" : enabled ? "live" : "neutral"}>
              {label}
            </Badge>
            {installed && <Badge tone="neutral" className="kl-font-mono">v{installed}</Badge>}
          </div>
          <p className="mt-1 text-xs leading-relaxed text-[var(--text-muted)]">
            播放本地音视频，使用本地 Whisper 生成字幕。
            {!installed && !restart && <span className="font-medium text-[var(--text-secondary)]">额外下载 {formatBytes(status.bytes)}。</span>}
            {compact && !enabled && !restart && "也可稍后在设置中启用。"}
          </p>
        </div>
        <Switch
          aria-label="启用本地媒体"
          checked={enabled}
          disabled={(busy && !(enabled && transfer)) || (restart && !enabled)}
          onChange={(value) => run(value ? "enable" : "disable")}
        />
      </div>

      {(busy || error || restart || !compact) && (
        <div className="flex flex-col gap-2.5 border-t border-[var(--border-subtle)] px-4 py-3">
          {transfer && (
            <div role="status" className="flex flex-col gap-2">
              <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-[var(--text-secondary)]">
                <span className="kl-tabular kl-font-mono">
                  {formatBytes(status.downloaded)} / {formatBytes(status.bytes)} · {percent}%
                </span>
                <Button
                  variant="secondary"
                  size="sm"
                  leftIcon={paused ? <Play className="h-3 w-3" /> : <Pause className="h-3 w-3" />}
                  onClick={() => run(paused ? "resume" : "pause")}
                >
                  {paused ? "继续下载" : "暂停下载"}
                </Button>
              </div>
              <div
                role="progressbar"
                aria-label="本地媒体组件下载进度"
                aria-valuenow={percent}
                className="h-2 w-full overflow-hidden rounded-full bg-[var(--bg-subtle)]"
              >
                <div
                  className={`h-full rounded-full transition-[width] duration-300 ease-out ${paused ? "bg-[var(--status-warn)]" : "kl-progress-shimmer bg-[var(--accent-solid)]"}`}
                  style={{ width: `${percent}%` }}
                />
              </div>
            </div>
          )}
          {phase === "failed" && error && <p role="alert" className="break-words text-xs text-[var(--status-danger)]">{error}</p>}
          <div className="flex flex-wrap items-center justify-between gap-2">
            <p className="min-w-0 flex-1 text-xs leading-relaxed text-[var(--text-muted)]">
              {busy ? "后台处理期间可继续使用实时字幕。" : status.message || "FFmpeg、FFprobe 与 libmpv 独立安装。禁用后保留组件。"}
            </p>
            <div className="flex flex-wrap items-center gap-1.5">
              {!busy && !restart && (
                <Button size="sm" variant="ghost" leftIcon={<Globe className="h-3.5 w-3.5" />} onClick={() => setNetworkOpen(true)}>
                  下载网络
                </Button>
              )}
              {retry && (
                <Button size="sm" variant="secondary" leftIcon={<RefreshCw className="h-3.5 w-3.5" />}
                  onClick={() => retry === "remove" ? setRemoveOpen(true) : run(retry)}>
                  重试
                </Button>
              )}
              {!compact && installed && !busy && !restart && (
                <>
                  <Button size="sm" variant="secondary" leftIcon={<RefreshCw className="h-3.5 w-3.5" />} onClick={() => run("update")}>
                    检查并更新
                  </Button>
                  <Button size="sm" variant="secondary" leftIcon={<Wrench className="h-3.5 w-3.5" />} onClick={() => run("repair")}>
                    修复
                  </Button>
                </>
              )}
              {!compact && status.has_files && !busy && !restart && retry !== "remove" && (
                <Button size="sm" variant="ghost" leftIcon={<Trash2 className="h-3.5 w-3.5" />} onClick={() => setRemoveOpen(true)}>
                  卸载
                </Button>
              )}
            </div>
          </div>
        </div>
      )}

      <GithubNetworkDialog
        open={networkOpen}
        onClose={() => setNetworkOpen(false)}
        value={github ?? { mode: "direct" }}
        onSave={async (next) => { await onPatchConfig({ github: next }); }}
      />
      <Dialog
        open={removeOpen}
        onClose={() => setRemoveOpen(false)}
        title="卸载本地媒体组件？"
        footer={
          <>
            <Button size="sm" variant="secondary" onClick={() => setRemoveOpen(false)}>取消</Button>
            <Button size="sm" variant="danger" onClick={() => { setRemoveOpen(false); run("remove"); }}>确认卸载</Button>
          </>
        }
      >
        播放会停止，转写任务会暂停。只删除下载的媒体组件，保留原文件、字幕、历史记录和配置。
      </Dialog>
    </section>
  );
}
