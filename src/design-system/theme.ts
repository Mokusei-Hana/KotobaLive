import { useEffect, useRef, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import type { AppConfig, AppearanceSettings, ThemeMode } from "@/lib/ipc";
import {
  type AccentPalette,
  type ResolvedThemeMode,
  deriveAccentPalette,
} from "./accent";

export interface ThemeSyncInput {
  theme: ThemeMode;
  appearance: Pick<
    AppearanceSettings,
    "accent_preset" | "accent_custom_hex" | "reduced_motion"
  >;
  configRevision?: number;
}

const THEME_BROADCAST_CHANNEL = "kotobalive:theme-sync";

export function resolveThemeMode(theme: ThemeMode): ResolvedThemeMode {
  if (theme === "light" || theme === "dark") {
    return theme;
  }
  if (
    typeof window !== "undefined" &&
    window.matchMedia("(prefers-color-scheme: dark)").matches
  ) {
    return "dark";
  }
  return "light";
}

export function applyThemeTokens(input: ThemeSyncInput): {
  resolvedMode: ResolvedThemeMode;
  palette: AccentPalette;
} {
  const resolvedMode = resolveThemeMode(input.theme);
  const palette = deriveAccentPalette({
    presetId: input.appearance.accent_preset || "shiro",
    customHex: input.appearance.accent_custom_hex || "#E0759A",
    mode: resolvedMode,
  });

  if (typeof document !== "undefined") {
    const root = document.documentElement;
    root.dataset.mode = resolvedMode;
    root.dataset.reducedMotion = String(Boolean(input.appearance.reduced_motion));
    root.classList.toggle("dark", resolvedMode === "dark");

    const style = root.style;
    style.setProperty("--accent-solid", palette.solid);
    style.setProperty("--accent-hover", palette.hover);
    style.setProperty("--accent-on-solid", palette.onSolid);
    style.setProperty("--accent-text", palette.text);
    style.setProperty("--accent-soft", palette.soft);
    style.setProperty("--accent-soft-strong", palette.softStrong);
    style.setProperty("--accent-border", palette.border);
    style.setProperty("--accent-ring", palette.ring);
    style.setProperty("--overlay-accent", palette.overlayAccent);
    style.setProperty("--overlay-soft", palette.overlaySoft);
  }

  return { resolvedMode, palette };
}

export function broadcastThemePreview(input: ThemeSyncInput): void {
  if (typeof BroadcastChannel === "undefined") return;
  try {
    const ch = new BroadcastChannel(THEME_BROADCAST_CHANNEL);
    ch.postMessage(input);
    ch.close();
  } catch {
    // Non-fatal in restricted webviews; Tauri event channel handles cross-window sync.
  }
}

export function useThemeSync(
  input: ThemeSyncInput | null,
  onRemoteConfig?: (config: AppConfig) => void,
): { resolvedMode: ResolvedThemeMode; palette: AccentPalette } {
  const [applied, setApplied] = useState<{
    resolvedMode: ResolvedThemeMode;
    palette: AccentPalette;
  }>(() =>
    applyThemeTokens(
      input ?? {
        theme: "system",
        appearance: {
          accent_preset: "shiro",
          accent_custom_hex: "#E0759A",
          reduced_motion: false,
        },
      },
    ),
  );

  const theme = input?.theme ?? "system";
  const accentPreset = input?.appearance.accent_preset ?? "shiro";
  const accentCustomHex = input?.appearance.accent_custom_hex ?? "#E0759A";
  const reducedMotion = input?.appearance.reduced_motion ?? false;
  const configRevision = input?.configRevision;

  const latestInputRef = useRef<ThemeSyncInput>({
    theme,
    appearance: {
      accent_preset: accentPreset,
      accent_custom_hex: accentCustomHex,
      reduced_motion: reducedMotion,
    },
  });
  const onRemoteConfigRef = useRef(onRemoteConfig);
  onRemoteConfigRef.current = onRemoteConfig;
  const latestRemoteRevRef = useRef(
    typeof configRevision === "number" && configRevision > 0
      ? configRevision
      : 0,
  );

  useEffect(() => {
    if (
      typeof configRevision === "number" &&
      configRevision > latestRemoteRevRef.current
    ) {
      latestRemoteRevRef.current = configRevision;
    }
  }, [configRevision]);

  useEffect(() => {
    const nextInput: ThemeSyncInput = {
      theme,
      appearance: {
        accent_preset: accentPreset,
        accent_custom_hex: accentCustomHex,
        reduced_motion: reducedMotion,
      },
    };
    latestInputRef.current = nextInput;
    setApplied(applyThemeTokens(nextInput));
  }, [theme, accentPreset, accentCustomHex, reducedMotion]);

  useEffect(() => {
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const handleMediaChange = () => {
      const current = latestInputRef.current;
      if (current.theme === "system") {
        setApplied(applyThemeTokens(current));
      }
    };
    media.addEventListener("change", handleMediaChange);
    return () => media.removeEventListener("change", handleMediaChange);
  }, []);

  useEffect(() => {
    let active = true;
    let unlisten: (() => void) | undefined;

    listen<AppConfig>("config:updated", (event) => {
      if (!active) return;
      const cfg = event.payload;
      const rev = cfg.config_revision;
      if (typeof rev === "number" && rev > 0) {
        if (rev < latestRemoteRevRef.current) {
          return;
        }
        latestRemoteRevRef.current = rev;
      }
      const remoteInput: ThemeSyncInput = {
        theme: cfg.theme,
        appearance: cfg.appearance,
      };
      latestInputRef.current = remoteInput;
      setApplied(applyThemeTokens(remoteInput));
      onRemoteConfigRef.current?.(cfg);
    })
      .then((fn) => {
        if (active) {
          unlisten = fn;
        } else {
          fn();
        }
      })
      .catch(() => {
        // Pure browser dev preview without Tauri runtime.
      });

    let channel: BroadcastChannel | null = null;
    if (typeof BroadcastChannel !== "undefined") {
      try {
        channel = new BroadcastChannel(THEME_BROADCAST_CHANNEL);
        channel.onmessage = (msg: MessageEvent<ThemeSyncInput>) => {
          if (!active || !msg.data) return;
          latestInputRef.current = msg.data;
          setApplied(applyThemeTokens(msg.data));
        };
      } catch {
        channel = null;
      }
    }

    return () => {
      active = false;
      unlisten?.();
      channel?.close();
    };
  }, []);

  return applied;
}
