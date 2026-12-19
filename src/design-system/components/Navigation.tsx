import { type ReactNode, useState } from "react";
import {
  SegmentedControl as AstryxSegmentedControl,
  SegmentedControlItem as AstryxSegmentedControlItem,
} from "@astryxdesign/core/SegmentedControl";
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
  return (
    <AstryxSegmentedControl
      label={ariaLabel ?? "切换标签"}
      size="sm"
      value={value}
      isDisabled={disabled}
      onChange={(nextValue) => {
        if (!disabled) onChange(nextValue as T);
      }}
      className={`kl-astryx-segmented ${
        variant === "pill" ? "kl-astryx-segmented-pill" : ""
      } ${className}`}
    >
      {items.map((item) => (
        <AstryxSegmentedControlItem
          key={item.value}
          value={item.value}
          icon={item.icon}
          label={
            item.badge !== undefined
              ? `${item.label} (${item.badge})`
              : item.label
          }
        />
      ))}
    </AstryxSegmentedControl>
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
