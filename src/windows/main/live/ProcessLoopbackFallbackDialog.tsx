import { AlertTriangle } from "lucide-react";
import { Button, Dialog } from "@/design-system";
import type { FallbackDialogState } from "../layout";

export interface ProcessLoopbackFallbackDialogProps {
  dialog: FallbackDialogState;
  onClose: () => void;
  onConfirmFallback: () => void;
}

export function ProcessLoopbackFallbackDialog({
  dialog,
  onClose,
  onConfirmFallback,
}: ProcessLoopbackFallbackDialogProps) {
  return (
    <Dialog
      open={dialog.open}
      onClose={onClose}
      title="无法启用单应用进程音频回环"
      description={dialog.reason}
      footer={
        <>
          <Button variant="ghost" onClick={onClose}>
            取消（保持不捕获）
          </Button>
          <Button variant="primary" onClick={onConfirmFallback}>
            确认切换至整机系统音频回环
          </Button>
        </>
      }
    >
      <div className="flex flex-col gap-2.5">
        <div className="flex items-start gap-2 rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-warn)_32%,transparent)] bg-[color-mix(in_srgb,var(--status-warn)_10%,transparent)] px-3 py-2.5 text-xs text-[var(--text-primary)]">
          <AlertTriangle
            className="mt-0.5 h-4 w-4 shrink-0 text-[var(--status-warn)]"
            strokeWidth={1.6}
          />
          <p className="leading-relaxed">{dialog.notice}</p>
        </div>
        <p className="text-xs leading-relaxed text-[var(--text-muted)]">
          KotobaLive 不会在未经确认的情况下静默扩大音频捕获范围。确认后主控台将持续显示「整机回环（已降级）」状态徽标。
        </p>
      </div>
    </Dialog>
  );
}
