import type { HTMLAttributes, ReactNode } from "react";
import {
  Badge as AstryxBadge,
  type BadgeVariant as AstryxBadgeVariant,
} from "@astryxdesign/core/Badge";
import { Card as AstryxCard } from "@astryxdesign/core/Card";

export type BadgeTone = "neutral" | "accent" | "live" | "warn" | "danger";

export interface BadgeProps {
  tone?: BadgeTone;
  icon?: ReactNode;
  children: ReactNode;
  className?: string;
}

const BADGE_VARIANT_MAP: Record<BadgeTone, AstryxBadgeVariant> = {
  neutral: "neutral",
  accent: "purple",
  live: "green",
  warn: "yellow",
  danger: "red",
};

export function Badge({
  tone = "neutral",
  icon,
  children,
  className = "",
}: BadgeProps) {
  return (
    <AstryxBadge
      variant={BADGE_VARIANT_MAP[tone]}
      icon={icon}
      label={children}
      className={`kl-tabular ${className}`}
    />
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
    <AstryxCard
      padding={6}
      className={`kl-astryx-empty-card flex flex-col items-center justify-center gap-2.5 !rounded-[16px] text-center ${className}`}
    >
      {icon && (
        <div className="flex h-11 w-11 items-center justify-center rounded-2xl border border-[var(--accent-border)] bg-[var(--accent-soft)] text-[var(--accent-text)] shadow-[0_6px_16px_-6px_var(--accent-soft-strong)]">
          {icon}
        </div>
      )}
      <p className="text-[14px] font-semibold tracking-tight text-[var(--text-primary)]">
        {title}
      </p>
      {description && (
        <p className="max-w-sm text-xs leading-relaxed text-[var(--text-secondary)]">
          {description}
        </p>
      )}
      {action && <div className="mt-1.5">{action}</div>}
    </AstryxCard>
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
