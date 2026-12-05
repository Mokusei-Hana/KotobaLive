import { type ReactNode, useState } from "react";
import { ChevronDown } from "lucide-react";

export interface SegmentedTabItem<T extends string = string> {
  value: T;
  label: string;
  icon?: ReactNode;
  badge?: string | number;
}

export interface SegmentedTabsProps<T extends string = string> {
  items: readonly SegmentedTabItem<T>[];
  value: T;
  onChange: (value: T) => void;
  variant?: "pill" | "control";
  className?: string;
  "aria-label"?: string;
}

export function SegmentedTabs<T extends string = string>({
  items,
  value,
  onChange,
  variant = "pill",
  className = "",
  "aria-label": ariaLabel,
}: SegmentedTabsProps<T>) {
  const trackRadius =
    variant === "pill"
      ? "rounded-full p-[3px]"
      : "rounded-[var(--radius-control)] p-[2px]";
  const itemRadius =
    variant === "pill"
      ? "rounded-full px-3 h-7"
      : "rounded-[calc(var(--radius-control)-2px)] px-2.5 h-[26px]";

  return (
    <div
      role="tablist"
      aria-label={ariaLabel}
      className={`inline-flex items-center gap-0.5 border border-[var(--border-subtle)] bg-[var(--bg-subtle)] ${trackRadius} ${className}`}
    >
      {items.map((item) => {
        const active = item.value === value;
        return (
          <button
            key={item.value}
            type="button"
            role="tab"
            aria-selected={active}
            onClick={() => onChange(item.value)}
            className={`inline-flex items-center gap-1.5 whitespace-nowrap text-xs font-medium transition-[background-color,color,box-shadow] duration-[150ms] cursor-pointer ${itemRadius} ${
              active
                ? "bg-[var(--accent-soft)] text-[var(--accent-text)] shadow-[inset_0_0_0_1px_var(--accent-border)]"
                : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
            }`}
          >
            {item.icon}
            <span>{item.label}</span>
            {item.badge !== undefined && (
              <span className="kl-tabular rounded-full bg-[var(--bg-surface)] px-1.5 py-0.5 text-[10.5px] leading-none text-[var(--text-muted)]">
                {item.badge}
              </span>
            )}
          </button>
        );
      })}
    </div>
  );
}

export interface CollapsibleProps {
  title: string;
  subtitle?: string;
  badge?: ReactNode;
  defaultOpen?: boolean;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
  children: ReactNode;
  className?: string;
}

export function Collapsible({
  title,
  subtitle,
  badge,
  defaultOpen = false,
  open: controlledOpen,
  onOpenChange,
  children,
  className = "",
}: CollapsibleProps) {
  const [internalOpen, setInternalOpen] = useState(defaultOpen);
  const isOpen = controlledOpen ?? internalOpen;

  const toggle = () => {
    const next = !isOpen;
    if (controlledOpen === undefined) {
      setInternalOpen(next);
    }
    onOpenChange?.(next);
  };

  return (
    <div
      className={`overflow-hidden rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] ${className}`}
    >
      <button
        type="button"
        aria-expanded={isOpen}
        onClick={toggle}
        className="flex w-full items-center justify-between gap-3 px-3.5 py-2.5 text-left transition-colors duration-[130ms] hover:bg-[var(--bg-subtle)] cursor-pointer"
      >
        <span className="flex min-w-0 items-center gap-2">
          <span className="text-[13px] font-medium text-[var(--text-primary)]">
            {title}
          </span>
          {badge}
          {subtitle && (
            <span className="truncate text-xs text-[var(--text-muted)]">
              {subtitle}
            </span>
          )}
        </span>
        <ChevronDown
          className={`h-4 w-4 shrink-0 text-[var(--text-muted)] transition-transform duration-[160ms] ${
            isOpen ? "rotate-180" : ""
          }`}
          strokeWidth={1.5}
        />
      </button>
      {isOpen && (
        <div className="border-t border-[var(--border-subtle)] px-3.5 py-3">
          {children}
        </div>
      )}
    </div>
  );
}
