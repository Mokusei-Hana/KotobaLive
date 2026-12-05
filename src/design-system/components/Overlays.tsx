import { type ReactNode, useEffect, useRef } from "react";
import { CheckCircle2, AlertTriangle, Info, X } from "lucide-react";
import { IconButton } from "./Button";

export interface PopoverProps {
  open: boolean;
  onClose: () => void;
  trigger: ReactNode;
  children: ReactNode;
  align?: "left" | "right";
  className?: string;
}

export function Popover({
  open,
  onClose,
  trigger,
  children,
  align = "left",
  className = "",
}: PopoverProps) {
  const containerRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    if (!open) return;
    const onPointerDown = (event: MouseEvent) => {
      if (!containerRef.current?.contains(event.target as Node)) {
        onClose();
      }
    };
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open, onClose]);

  return (
    <div ref={containerRef} className="relative inline-block">
      {trigger}
      {open && (
        <div
          className={`kl-pop-in absolute top-[calc(100%+6px)] z-50 min-w-[260px] rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] p-3.5 shadow-[var(--shadow-popover)] ${
            align === "right" ? "right-0" : "left-0"
          } ${className}`}
        >
          {children}
        </div>
      )}
    </div>
  );
}

export interface DialogProps {
  open: boolean;
  onClose: () => void;
  title: string;
  description?: string;
  children: ReactNode;
  footer?: ReactNode;
}

export function Dialog({
  open,
  onClose,
  title,
  description,
  children,
  footer,
}: DialogProps) {
  useEffect(() => {
    if (!open) return;
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") onClose();
    };
    document.addEventListener("keydown", onKeyDown);
    return () => document.removeEventListener("keydown", onKeyDown);
  }, [open, onClose]);

  if (!open) return null;

  return (
    <div
      className="fixed inset-0 z-50 flex items-center justify-center bg-black/45 p-4 backdrop-blur-[2px]"
      onMouseDown={(e) => {
        if (e.target === e.currentTarget) onClose();
      }}
    >
      <div
        role="dialog"
        aria-modal="true"
        aria-label={title}
        className="kl-pop-in w-full max-w-md overflow-hidden rounded-[var(--radius-window)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] shadow-[var(--shadow-popover)]"
      >
        <div className="flex items-start justify-between gap-3 border-b border-[var(--border-subtle)] px-4 py-3.5">
          <div>
            <h2 className="text-sm font-semibold text-[var(--text-primary)]">
              {title}
            </h2>
            {description && (
              <p className="mt-0.5 text-xs text-[var(--text-secondary)]">
                {description}
              </p>
            )}
          </div>
          <IconButton aria-label="关闭对话框" size="sm" onClick={onClose}>
            <X className="h-3.5 w-3.5" strokeWidth={1.5} />
          </IconButton>
        </div>
        <div className="px-4 py-3.5 text-[13px] text-[var(--text-secondary)]">
          {children}
        </div>
        {footer && (
          <div className="flex items-center justify-end gap-2 border-t border-[var(--border-subtle)] bg-[var(--bg-surface)] px-4 py-3">
            {footer}
          </div>
        )}
      </div>
    </div>
  );
}

export type ToastTone = "info" | "success" | "danger";

export interface ToastProps {
  message: string | null;
  tone?: ToastTone;
  onDismiss?: () => void;
}

export function Toast({ message, tone = "info", onDismiss }: ToastProps) {
  if (!message) return null;

  const icon =
    tone === "success" ? (
      <CheckCircle2
        className="h-3.5 w-3.5 shrink-0 text-[var(--status-live)]"
        strokeWidth={1.5}
      />
    ) : tone === "danger" ? (
      <AlertTriangle
        className="h-3.5 w-3.5 shrink-0 text-[var(--status-danger)]"
        strokeWidth={1.5}
      />
    ) : (
      <Info
        className="h-3.5 w-3.5 shrink-0 text-[var(--accent-text)]"
        strokeWidth={1.5}
      />
    );

  return (
    <div
      role="status"
      aria-live="polite"
      className="kl-pop-in fixed right-5 bottom-5 z-50 inline-flex max-w-md items-center gap-2 rounded-[var(--radius-control)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-3.5 py-2.5 text-xs text-[var(--text-primary)] shadow-[var(--shadow-popover)]"
    >
      {icon}
      <span className="leading-snug">{message}</span>
      {onDismiss && (
        <button
          type="button"
          aria-label="关闭提示"
          onClick={onDismiss}
          className="ml-1 rounded p-0.5 text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
        >
          <X className="h-3 w-3" strokeWidth={1.5} />
        </button>
      )}
    </div>
  );
}
