import { type KeyboardEvent, type ReactNode, useRef, useState } from "react";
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
  disabled?: boolean;
  className?: string;
  "aria-label"?: string;
}

export function SegmentedTabs<T extends string = string>({
  items,
  value,
  onChange,
  variant = "pill",
  disabled = false,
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

  const tabRefs = useRef<Array<HTMLButtonElement | null>>([]);
  const activeIdx = items.findIndex((item) => item.value === value);
  const focusableIdx = activeIdx >= 0 ? activeIdx : 0;

  const handleTabKeyDown = (
    event: KeyboardEvent<HTMLButtonElement>,
    idx: number,
  ) => {
    if (disabled || items.length === 0) return;
    let nextIdx: number | null = null;
    if (event.key === "ArrowRight") {
      nextIdx = (idx + 1) % items.length;
    } else if (event.key === "ArrowLeft") {
      nextIdx = (idx - 1 + items.length) % items.length;
    } else if (event.key === "Home") {
      nextIdx = 0;
    } else if (event.key === "End") {
      nextIdx = items.length - 1;
    }
    if (nextIdx === null) return;
    const target = items[nextIdx];
    if (!target) return;
    event.preventDefault();
    onChange(target.value);
    tabRefs.current[nextIdx]?.focus();
  };

  return (
    <div
      role="tablist"
      aria-label={ariaLabel}
      className={`inline-flex items-center gap-0.5 border border-[var(--border-subtle)] bg-[var(--bg-subtle)] ${trackRadius} ${className}`}
    >
      {items.map((item, idx) => {
        const active = item.value === value;
        return (
          <button
            key={item.value}
            ref={(el) => {
              tabRefs.current[idx] = el;
            }}
            type="button"
            role="tab"
            disabled={disabled}
            aria-selected={active}
            tabIndex={disabled ? -1 : idx === focusableIdx ? 0 : -1}
            onClick={() => {
              if (!disabled) onChange(item.value);
            }}
            onKeyDown={(event) => handleTabKeyDown(event, idx)}
            className={`inline-flex items-center gap-1.5 whitespace-nowrap text-xs font-medium transition-[background-color,color,box-shadow] duration-[150ms] ${
              disabled ? "cursor-not-allowed opacity-60" : "cursor-pointer"
            } ${itemRadius} ${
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
        className={`flex w-full items-center justify-between gap-3 px-3.5 py-2.5 text-left transition-colors duration-[130ms] hover:bg-[var(--bg-subtle)] focus-visible:outline-offset-[-2px] cursor-pointer ${
          isOpen
            ? "rounded-t-[calc(var(--radius-panel)-1px)]"
            : "rounded-[calc(var(--radius-panel)-1px)]"
        }`}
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
