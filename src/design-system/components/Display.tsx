import type { HTMLAttributes, ReactNode } from "react";

export type BadgeTone = "neutral" | "accent" | "live" | "warn" | "danger";

export interface BadgeProps {
  tone?: BadgeTone;
  icon?: ReactNode;
  children: ReactNode;
  className?: string;
}

const BADGE_STYLES: Record<BadgeTone, string> = {
  neutral:
    "bg-[var(--bg-subtle)] text-[var(--text-secondary)] border-[var(--border-subtle)]",
  accent:
    "bg-[var(--accent-soft)] text-[var(--accent-text)] border-[var(--accent-border)]",
  live: "bg-[color-mix(in_srgb,var(--status-live)_13%,transparent)] text-[var(--status-live-text)] border-[color-mix(in_srgb,var(--status-live)_30%,transparent)]",
  warn: "bg-[color-mix(in_srgb,var(--status-warn)_13%,transparent)] text-[var(--status-warn-text)] border-[color-mix(in_srgb,var(--status-warn)_30%,transparent)]",
  danger:
    "bg-[color-mix(in_srgb,var(--status-danger)_13%,transparent)] text-[var(--status-danger-text)] border-[color-mix(in_srgb,var(--status-danger)_30%,transparent)]",
};

export function Badge({
  tone = "neutral",
  icon,
  children,
  className = "",
}: BadgeProps) {
  return (
    <span
      className={`kl-tabular inline-flex items-center gap-1 rounded-full border px-2.5 py-0.5 text-[11.5px] font-medium leading-tight ${BADGE_STYLES[tone]} ${className}`}
    >
      {icon}
      {children}
    </span>
  );
}

export interface ScrollAreaProps extends HTMLAttributes<HTMLDivElement> {
  fadeTop?: boolean;
  children: ReactNode;
}

export function ScrollArea({
  fadeTop = false,
  className = "",
  children,
  ...rest
}: ScrollAreaProps) {
  return (
    <div
      className={`overflow-y-auto ${fadeTop ? "kl-scroll-fade-top" : ""} ${className}`}
      {...rest}
    >
      {children}
    </div>
  );
}

export function Kbd({
  children,
  className = "",
}: {
  children: ReactNode;
  className?: string;
}) {
  return (
    <kbd
      className={`kl-font-mono kl-tabular inline-flex items-center rounded-[5px] border border-[var(--border-strong)] bg-[var(--bg-subtle)] px-1.5 py-0.5 text-[11px] font-medium leading-none text-[var(--text-secondary)] ${className}`}
    >
      {children}
    </kbd>
  );
}

export interface EmptyStateProps {
  icon?: ReactNode;
  title: string;
  description?: string;
  action?: ReactNode;
  className?: string;
}

export function EmptyState({
  icon,
  title,
  description,
  action,
  className = "",
}: EmptyStateProps) {
  return (
    <div
      className={`flex flex-col items-center justify-center gap-2 rounded-[var(--radius-panel)] border border-dashed border-[var(--border-strong)] bg-[var(--bg-surface)] px-6 py-8 text-center ${className}`}
    >
      {icon && (
        <div className="flex h-9 w-9 items-center justify-center rounded-full bg-[var(--bg-subtle)] text-[var(--text-muted)]">
          {icon}
        </div>
      )}
      <p className="text-[13px] font-medium text-[var(--text-primary)]">
        {title}
      </p>
      {description && (
        <p className="max-w-sm text-xs text-[var(--text-secondary)]">
          {description}
        </p>
      )}
      {action && <div className="mt-1">{action}</div>}
    </div>
  );
}

export interface LiveDotProps {
  active?: boolean;
  label?: string;
  className?: string;
}

export function LiveDot({
  active = true,
  label,
  className = "",
}: LiveDotProps) {
  return (
    <span className={`inline-flex items-center gap-1.5 ${className}`}>
      <span
        aria-hidden="true"
        className={`inline-block h-[7px] w-[7px] shrink-0 rounded-full ${
          active
            ? "kl-live-breath bg-[var(--status-live)]"
            : "bg-[var(--text-muted)] opacity-60"
        }`}
      />
      {label && (
        <span className="text-xs font-medium text-[var(--text-secondary)]">
          {label}
        </span>
      )}
    </span>
  );
}
