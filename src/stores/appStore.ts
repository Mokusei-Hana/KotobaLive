import { create } from "zustand";
import {
  type AppConfig,
  type AppHealthInfo,
  type GlossaryEntry,
  type GlossaryProfile,
  ipc,
} from "@/lib/ipc";

interface AppStoreState {
  health: AppHealthInfo | null;
  config: AppConfig | null;
  overlayVisible: boolean;
  overlayLocked: boolean;
  profiles: GlossaryProfile[];
  selectedProfileId: string | null;
  entries: GlossaryEntry[];
  statusMessage: string | null;
  errorMessage: string | null;
  bootstrap: () => Promise<void>;
  refreshProfiles: (preferredProfileId?: string | null) => Promise<void>;
  selectProfile: (profileId: string | null) => Promise<void>;
  setOverlayVisible: (visible: boolean) => Promise<void>;
  setOverlayLocked: (locked: boolean) => Promise<void>;
  saveConfig: (config: AppConfig) => Promise<void>;
  setNotice: (status: string | null, error?: string | null) => void;
}

function formatError(err: unknown): string {
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && "message" in err) {
    return String((err as { message: unknown }).message);
  }
  return String(err);
}

export const useAppStore = create<AppStoreState>((set, get) => ({
  health: null,
  config: null,
  overlayVisible: false,
  overlayLocked: false,
  profiles: [],
  selectedProfileId: null,
  entries: [],
  statusMessage: null,
  errorMessage: null,

  bootstrap: async () => {
    if (typeof window !== "undefined" && !("__TAURI_INTERNALS__" in window)) {
      return;
    }
    try {
      const [health, config, profiles, overlayState] = await Promise.all([
        ipc.appPing(),
        ipc.configGet(),
        ipc.glossaryListProfiles(),
        ipc.overlayGetState(),
      ]);
      const initialProfile =
        profiles.find((p) => p.is_active)?.id ?? profiles[0]?.id ?? null;
      const entries = initialProfile ? await ipc.glossaryListEntries(initialProfile) : [];
      set({
        health,
        config,
        overlayVisible: overlayState.visible,
        overlayLocked: overlayState.locked,
        profiles,
        selectedProfileId: initialProfile,
        entries,
        errorMessage: null,
      });
    } catch (err) {
      set({ errorMessage: formatError(err) });
    }
  },

  refreshProfiles: async (preferredProfileId) => {
    try {
      const profiles = await ipc.glossaryListProfiles();
      const targetId =
        preferredProfileId !== undefined
          ? preferredProfileId
          : get().selectedProfileId;
      const validId =
        targetId && profiles.some((p) => p.id === targetId)
          ? targetId
          : (profiles.find((p) => p.is_active)?.id ?? profiles[0]?.id ?? null);
      const entries = validId ? await ipc.glossaryListEntries(validId) : [];
      set({ profiles, selectedProfileId: validId, entries, errorMessage: null });
    } catch (err) {
      set({ errorMessage: formatError(err) });
    }
  },

  selectProfile: async (profileId) => {
    try {
      const entries = profileId ? await ipc.glossaryListEntries(profileId) : [];
      set({ selectedProfileId: profileId, entries, errorMessage: null });
    } catch (err) {
      set({ errorMessage: formatError(err) });
    }
  },

  setOverlayVisible: async (visible) => {
    try {
      const actual = await ipc.overlayToggleVisibility(visible);
      set({
        overlayVisible: actual,
        statusMessage: actual ? "悬浮窗已显示" : "悬浮窗已隐藏",
        errorMessage: null,
      });
    } catch (err) {
      set({ errorMessage: formatError(err) });
    }
  },

  setOverlayLocked: async (locked) => {
    try {
      const actual = await ipc.overlaySetLocked(locked);
      set({
        overlayLocked: actual,
        statusMessage: actual ? "悬浮窗已锁定全穿透" : "悬浮窗已恢复智能悬停",
        errorMessage: null,
      });
    } catch (err) {
      set({ errorMessage: formatError(err) });
    }
  },

  saveConfig: async (config) => {
    try {
      const saved = await ipc.configUpdate(config);
      set({
        config: saved,
        overlayLocked: saved.overlay.click_through_locked,
        statusMessage: "配置已持久化保存",
        errorMessage: null,
      });
    } catch (err) {
      set({ errorMessage: formatError(err) });
    }
  },

  setNotice: (status, error = null) => set({ statusMessage: status, errorMessage: error }),
}));
