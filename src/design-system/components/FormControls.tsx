import type {
  InputHTMLAttributes,
  ReactNode,
  SelectHTMLAttributes,
} from "react";
import { ChevronDown } from "lucide-react";

export interface InputProps extends InputHTMLAttributes<HTMLInputElement> {
  label?: string;
  error?: string | null;
  leading?: ReactNode;
  trailing?: ReactNode;
}

export function Input({
  label,
  error,
  leading,
  trailing,
  className = "",
  id,
  ...rest
}: InputProps) {
  return (
    <label className="flex flex-col gap-1.5 text-xs">
      {label && (
        <span className="font-medium text-[var(--text-secondary)]">{label}</span>
      )}
      <span
        className={`flex h-8 items-center gap-2 rounded-[var(--radius-control)] border bg-[var(--bg-surface)] px-2.5 transition-[border-color,box-shadow] duration-[130ms] focus-within:border-[var(--accent-border)] focus-within:ring-2 focus-within:ring-[var(--accent-ring)] ${
          error
            ? "border-[var(--status-danger)]"
            : "border-[var(--border-subtle)] hover:border-[var(--border-strong)]"
        }`}
      >
        {leading && <span className="text-[var(--text-muted)]">{leading}</span>}
        <input
          id={id}
          className={`w-full bg-transparent text-[13px] text-[var(--text-primary)] placeholder:text-[var(--text-muted)] focus:outline-none disabled:opacity-50 ${className}`}
          {...rest}
        />
        {trailing && (
          <span className="text-[var(--text-muted)]">{trailing}</span>
        )}
      </span>
      {error && (
        <span className="text-[11px] text-[var(--status-danger)]">{error}</span>
      )}
    </label>
  );
}

export interface SelectOption {
  value: string;
  label: string;
  disabled?: boolean;
}

export interface SelectProps
  extends Omit<SelectHTMLAttributes<HTMLSelectElement>, "children"> {
  label?: string;
  options: SelectOption[];
}

export function Select({
  label,
  options,
  className = "",
  ...rest
}: SelectProps) {
  return (
    <label className="flex flex-col gap-1.5 text-xs">
      {label && (
        <span className="font-medium text-[var(--text-secondary)]">{label}</span>
      )}
      <span className="relative inline-flex items-center">
        <select
          style={{ appearance: "none", WebkitAppearance: "none" }}
          className={`h-8 w-full appearance-none rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] pl-2.5 pr-7 text-[12.5px] font-medium text-[var(--text-primary)] transition-[border-color] duration-[130ms] hover:border-[var(--border-strong)] focus:border-[var(--accent-border)] focus:outline-none disabled:opacity-50 cursor-pointer ${className}`}
          {...rest}
        >
          {options.map((opt) => (
            <option
              key={opt.value}
              value={opt.value}
              disabled={opt.disabled}
              className="bg-[var(--bg-elevated)] text-[var(--text-primary)]"
            >
              {opt.label}
            </option>
          ))}
        </select>
        <ChevronDown
          className="pointer-events-none absolute right-2 h-3.5 w-3.5 text-[var(--text-muted)]"
          strokeWidth={1.5}
        />
      </span>
    </label>
  );
}

export interface SwitchProps {
  checked: boolean;
  onChange: (checked: boolean) => void;
  label?: string;
  description?: string;
  disabled?: boolean;
  "aria-label"?: string;
  "aria-labelledby"?: string;
}

export function Switch({
  checked,
  onChange,
  label,
  description,
  disabled = false,
  "aria-label": ariaLabel,
  "aria-labelledby": ariaLabelledBy,
}: SwitchProps) {
  return (
    <button
      type="button"
      role="switch"
      aria-checked={checked}
      aria-label={ariaLabel}
      aria-labelledby={ariaLabelledBy}
      disabled={disabled}
      onClick={() => onChange(!checked)}
      className="group inline-flex items-center gap-2.5 text-left disabled:pointer-events-none disabled:opacity-45 cursor-pointer"
    >
      <span
        className={`relative inline-flex h-5 w-9 shrink-0 items-center rounded-full border transition-colors duration-[160ms] ${
          checked
            ? "border-transparent bg-[var(--accent-solid)]"
            : "border-[var(--border-strong)] bg-[var(--bg-subtle)]"
        }`}
      >
        <span
          className={`inline-block h-3.5 w-3.5 rounded-full transition-transform duration-[160ms] ${
            checked
              ? "translate-x-[17px] bg-[var(--accent-on-solid)]"
              : "translate-x-[2px] bg-[var(--text-muted)]"
          }`}
        />
      </span>
      {(label || description) && (
        <span className="flex flex-col">
          {label && (
            <span className="text-[13px] font-medium text-[var(--text-primary)]">
              {label}
            </span>
          )}
          {description && (
            <span className="text-[11.5px] text-[var(--text-muted)]">
              {description}
            </span>
          )}
        </span>
      )}
    </button>
  );
}
