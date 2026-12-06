import { useEffect, useState } from "react";
import { Cloud, Cpu, Sparkles } from "lucide-react";
import { type LlmPreset, ipc } from "@/lib/ipc";
import { isTauriRuntime } from "../../layout";
import { FALLBACK_LLM_PRESETS } from "../types";

export interface LlmPresetQuickFillProps {
  onSelectPreset: (preset: LlmPreset) => void;
  selectedPresetId?: string | null;
  label?: string;
  compact?: boolean;
}

export function LlmPresetQuickFill({
  onSelectPreset,
  selectedPresetId = null,
  label = "快捷填充主流服务商预设",
  compact = false,
}: LlmPresetQuickFillProps) {
  const [presets, setPresets] = useState<readonly LlmPreset[]>(
    FALLBACK_LLM_PRESETS,
  );

  useEffect(() => {
    if (!isTauriRuntime()) return;
    let active = true;
    void ipc
      .translateListPresets()
      .then((list) => {
        if (active && list.length > 0) {
          setPresets(list);
        }
      })
      .catch(() => {
        // Retain clean built-in fallback list.
      });
    return () => {
      active = false;
    };
  }, []);

  return (
    <div className="flex flex-col gap-1.5">
      {label && (
        <div className="flex items-center gap-1.5 text-xs font-medium text-[var(--text-secondary)]">
          <Sparkles className="h-3.5 w-3.5 text-[var(--accent-text)]" strokeWidth={1.5} />
          <span>{label}</span>
        </div>
      )}
      <div className="flex flex-wrap gap-1.5">
        {presets.map((preset) => {
          const active = selectedPresetId === preset.id;
          return (
            <button
              key={preset.id}
              type="button"
              title={`${preset.description} · ${preset.base_url}`}
              onClick={() => onSelectPreset(preset)}
              className={`inline-flex items-center gap-1.5 rounded-[var(--radius-control)] border px-2.5 ${
                compact ? "h-7 text-xs" : "h-8 text-xs"
              } font-medium transition-[background-color,border-color,color] duration-[130ms] cursor-pointer ${
                active
                  ? "border-[var(--accent-border)] bg-[var(--accent-soft)] text-[var(--accent-text)]"
                  : "border-[var(--border-subtle)] bg-[var(--bg-surface)] text-[var(--text-primary)] hover:border-[var(--border-strong)] hover:bg-[var(--bg-subtle)]"
              }`}
            >
              {preset.is_local ? (
                <Cpu className="h-3 w-3 text-[var(--text-muted)]" strokeWidth={1.5} />
              ) : (
                <Cloud className="h-3 w-3 text-[var(--text-muted)]" strokeWidth={1.5} />
              )}
              <span>{preset.name}</span>
            </button>
          );
        })}
      </div>
    </div>
  );
}
