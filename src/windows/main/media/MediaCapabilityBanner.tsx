import {
  AlertTriangle,
  CheckCircle2,
  FolderOpen,
  RefreshCw,
  Settings,
  XCircle,
} from "lucide-react";
import { Badge, Button } from "@/design-system";
import type { MediaCapabilities } from "@/lib/ipc";

export interface MediaCapabilityBannerProps {
  capabilities: MediaCapabilities | null;
  loading: boolean;
  isCloudAsrSelected: boolean;
  onRefresh: () => void;
  onNavigateAsrSettings: () => void;
  onOpenDataDir?: () => void;
}

export function MediaCapabilityBanner({
  capabilities,
  loading,
  isCloudAsrSelected,
  onRefresh,
  onNavigateAsrSettings,
}: MediaCapabilityBannerProps) {
  if (!capabilities) return null;

  const missingAny =
    !capabilities.ffprobe || !capabilities.ffmpeg || !capabilities.libmpv;

  if (!missingAny && !isCloudAsrSelected) {
    return null;
  }

  return (
    <div className="flex shrink-0 flex-col gap-2 border-b border-[var(--border-subtle)] bg-[var(--bg-surface)] px-4 py-2.5">
      {missingAny && (
        <div className="flex flex-wrap items-center justify-between gap-2 text-xs">
          <div className="flex min-w-0 flex-wrap items-center gap-2">
            <AlertTriangle
              className="h-3.5 w-3.5 shrink-0 text-[var(--status-warn)]"
              strokeWidth={1.7}
            />
            <span className="font-medium text-[var(--text-primary)]">
              本地媒体组件未完整配置
            </span>
            <div className="flex flex-wrap items-center gap-1.5">
              {(
                [
                  { key: "ffprobe.exe", ok: capabilities.ffprobe },
                  { key: "ffmpeg.exe", ok: capabilities.ffmpeg },
                  { key: "libmpv-2.dll", ok: capabilities.libmpv },
                ] as const
              ).map((item) => (
                <Badge
                  key={item.key}
                  tone={item.ok ? "live" : "danger"}
                  icon={
                    item.ok ? (
                      <CheckCircle2 className="h-3 w-3" strokeWidth={1.7} />
                    ) : (
                      <XCircle className="h-3 w-3" strokeWidth={1.7} />
                    )
                  }
                >
                  <span className="kl-font-mono text-[11px]">{item.key}</span>
                </Badge>
              ))}
            </div>
            <span className="text-[var(--text-secondary)]">
              请将匹配架构的二进制与依赖 DLL 放入程序同级{" "}
              <code className="rounded bg-[var(--bg-subtle)] px-1 py-0.5 text-[11px] text-[var(--text-primary)]">
                media/
              </code>{" "}
              目录或 PATH；缺失时仍可浏览已保存的字幕与任务。
            </span>
          </div>
          <Button
            size="sm"
            variant="secondary"
            loading={loading}
            leftIcon={<RefreshCw className="h-3 w-3" strokeWidth={1.6} />}
            onClick={onRefresh}
          >
            重新检测
          </Button>
        </div>
      )}

      {isCloudAsrSelected && (
        <div className="flex flex-wrap items-center justify-between gap-2 text-xs text-[var(--text-secondary)]">
          <div className="flex min-w-0 items-center gap-2">
            <FolderOpen
              className="h-3.5 w-3.5 shrink-0 text-[var(--text-muted)]"
              strokeWidth={1.6}
            />
            <span>
              当前实时模式使用云端语音识别，本地媒体任务仍固定使用本地 Whisper
              模型（不会上传本地音频）。
            </span>
          </div>
          <Button
            size="sm"
            variant="ghost"
            leftIcon={<Settings className="h-3 w-3" strokeWidth={1.6} />}
            onClick={onNavigateAsrSettings}
          >
            检查本地模型
          </Button>
        </div>
      )}
    </div>
  );
}
