import type { ButtonHTMLAttributes, ReactNode } from "react";
import { Loader2 } from "lucide-react";

export type ButtonVariant = "primary" | "secondary" | "ghost" | "danger";
export type ButtonSize = "sm" | "md";

export interface ButtonProps extends ButtonHTMLAttributes<HTMLButtonElement> {
  variant?: ButtonVariant;
  size?: ButtonSize;
  active?: boolean;
  loading?: boolean;
  leftIcon?: ReactNode;
}

const VARIANT_STYLES: Record<ButtonVariant, string> = {
  primary:
    "bg-[var(--accent-solid)] text-[var(--accent-on-solid)] border border-transparent hover:bg-[var(--accent-hover)] shadow-[0_2px_8px_-2px_color-mix(in_srgb,var(--accent-solid)_42%,transparent)] font-semibold",
  secondary:
    "bg-[var(--bg-surface)] text-[var(--text-primary)] border border-[var(--border-subtle)] hover:border-[var(--border-strong)] hover:bg-[var(--bg-subtle)] shadow-[0_1px_2px_rgba(15,23,42,0.04)] font-medium",
  ghost:
    "bg-transparent text-[var(--text-secondary)] border border-transparent hover:bg-[var(--bg-subtle)] hover:text-[var(--text-primary)] font-medium",
  danger:
    "bg-[color-mix(in_srgb,var(--status-danger)_12%,transparent)] text-[var(--status-danger)] border border-[color-mix(in_srgb,var(--status-danger)_32%,transparent)] hover:bg-[color-mix(in_srgb,var(--status-danger)_20%,transparent)] font-medium",
};

const SIZE_STYLES: Record<ButtonSize, string> = {
  sm: "h-7 px-2.5 text-xs gap-1.5 rounded-[var(--radius-control)]",
  md: "h-8 px-3.5 text-[13px] gap-1.5 rounded-[var(--radius-control)]",
};

export function Button({
  variant = "secondary",
  size = "md",
  active = false,
  loading = false,
  leftIcon,
  className = "",
  disabled,
  type = "button",
  children,
  ...rest
}: ButtonProps) {
  const activeStyle =
    active && variant !== "primary"
      ? "!bg-[var(--accent-soft)] !border-[var(--accent-border)] !text-[var(--accent-text)]"
      : "";

  return (
    <button
      type={type}
      disabled={disabled || loading}
      className={`inline-flex items-center justify-center whitespace-nowrap transition-[background-color,border-color,color,transform] duration-[130ms] active:scale-[0.985] disabled:pointer-events-none disabled:opacity-45 cursor-pointer ${VARIANT_STYLES[variant]} ${SIZE_STYLES[size]} ${activeStyle} ${className}`}
      {...rest}
    >
      {loading ? (
        <Loader2 className="h-3.5 w-3.5 animate-spin" strokeWidth={1.5} />
      ) : (
        leftIcon
      )}
      {children}
    </button>
  );
}

export interface IconButtonProps
  extends ButtonHTMLAttributes<HTMLButtonElement> {
  "aria-label": string;
  size?: "sm" | "md";
  active?: boolean;
  subtle?: boolean;
}

export function IconButton({
  size = "md",
  active = false,
  subtle = false,
  className = "",
  type = "button",
  children,
  ...rest
}: IconButtonProps) {
  const dim = size === "sm" ? "h-7 w-7" : "h-8 w-8";
  const baseBg = subtle
    ? "bg-[var(--bg-surface)] border border-[var(--border-subtle)] hover:border-[var(--border-strong)]"
    : "bg-transparent border border-transparent hover:bg-[var(--bg-subtle)]";
  const activeStyle = active
    ? "!bg-[var(--accent-soft)] !border-[var(--accent-border)] !text-[var(--accent-text)]"
    : "text-[var(--text-secondary)] hover:text-[var(--text-primary)]";

  return (
    <button
      type={type}
      className={`inline-flex shrink-0 items-center justify-center rounded-[var(--radius-control)] transition-[background-color,border-color,color] duration-[130ms] disabled:pointer-events-none disabled:opacity-45 cursor-pointer ${dim} ${baseBg} ${activeStyle} ${className}`}
      {...rest}
    >
      {children}
    </button>
  );
}
