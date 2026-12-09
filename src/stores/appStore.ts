import { create } from "zustand";
import {
  type AppConfig,
  type AppHealthInfo,
  type GlossaryEntry,
  type GlossaryProfile,
  type OverlaySettingsPatch,
  type ScenePreset,
  type ThemeMode,
  type VocabStats,
  ipc,
  parseAppError,
} from "@/lib/ipc";

function isTauriEnv(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

// Monotonic sequence gates prevent stale async responses (bootstrap, profile switch)
// from overwriting fresher real-time events (`config:updated`, overlay events, newer clicks).
let configVersion = 0;
let overlayVisVersion = 0;
let overlayLockVersion = 0;
let profileRequestSeq = 0;
let vocabStatsVersion = 0;

interface AppStoreState {
  health: AppHealthInfo | null;
  config: AppConfig | null;
  configLoaded: boolean;
  bootstrapError: string | null;
  overlayVisible: boolean;
  overlayLocked: boolean;
  profiles: GlossaryProfile[];
  selectedProfileId: string | null;
  entries: GlossaryEntry[];
  vocabStats: VocabStats | null;
  statusMessage: string | null;
  errorMessage: string | null;
  bootstrap: () => Promise<void>;
  applyRemoteConfig: (config: AppConfig) => void;
  applyRemoteOverlayVisible: (visible: boolean) => void;
  applyRemoteOverlayLocked: (locked: boolean) => void;
  refreshVocabStats: () => Promise<VocabStats | null>;
  applyVocabStats: (stats: VocabStats) => void;
  invalidateVocabStats: () => void;
  refreshProfiles: (preferredProfileId?: string | null) => Promise<void>;
  selectProfile: (profileId: string | null) => Promise<void>;
  setOverlayVisible: (visible: boolean) => Promise<void>;
  setOverlayLocked: (locked: boolean) => Promise<void>;
  saveConfig: (config: AppConfig) => Promise<AppConfig>;
  setThemeAtomic: (theme: ThemeMode) => Promise<AppConfig>;
  patchOverlayAtomic: (patch: OverlaySettingsPatch) => Promise<AppConfig>;
  upsertScenePresetAtomic: (
    preset: ScenePreset,
    activate: boolean,
  ) => Promise<AppConfig>;
  deleteScenePresetAtomic: (id: string) => Promise<AppConfig>;
  setNotice: (status: string | null, error?: string | null) => void;
}

function formatError(err: unknown): string {
  const parsed = parseAppError(err);
  if (parsed.message) return parsed.message;
  if (typeof err === "string") return err;
  if (err && typeof err === "object" && "message" in err) {
    return String((err as { message: unknown }).message);
  }
  return String(err);
}

export const useAppStore = create<AppStoreState>((set, get) => ({
  health: null,
  config: null,
  configLoaded: !isTauriEnv(),
  bootstrapError: null,
  overlayVisible: false,
  overlayLocked: false,
  profiles: [],
  selectedProfileId: null,
  entries: [],
  vocabStats: null,
  statusMessage: null,
  errorMessage: null,

  applyRemoteConfig: (config) => {
    configVersion += 1;
    overlayLockVersion += 1;
    set({
      config,
      configLoaded: true,
      bootstrapError: null,
      overlayLocked: config.overlay.click_through_locked,
    });
  },

  applyRemoteOverlayVisible: (visible) => {
    overlayVisVersion += 1;
    set({ overlayVisible: visible });
  },

  applyRemoteOverlayLocked: (locked) => {
    overlayLockVersion += 1;
    set((state) => ({
      overlayLocked: locked,
      config: state.config
        ? {
            ...state.config,
            overlay: {
              ...state.config.overlay,
              click_through_locked: locked,
            },
          }
        : state.config,
    }));
  },

  applyVocabStats: (stats) => {
    vocabStatsVersion += 1;
    set({ vocabStats: stats });
  },

  invalidateVocabStats: () => {
    vocabStatsVersion += 1;
  },

  refreshVocabStats: async () => {
    if (!isTauriEnv()) return null;
    const reqVer = ++vocabStatsVersion;
    try {
      const stats = await ipc.vocabGetStats();
      if (reqVer !== vocabStatsVersion) return null;
      set({ vocabStats: stats });
      return stats;
    } catch {
      return null;
    }
  },

  bootstrap: async () => {
    if (!isTauriEnv()) {
      set({ configLoaded: true, bootstrapError: null });
      return;
    }
    const cfgVerBefore = configVersion;
    const visVerBefore = overlayVisVersion;
    const lockVerBefore = overlayLockVersion;
    const reqSeq = ++profileRequestSeq;

    try {
      const [health, config, profiles, overlayState] = await Promise.all([
        ipc.appPing(),
        ipc.configGet(),
        ipc.glossaryListProfiles(),
        ipc.overlayGetState(),
      ]);

      // Commit config, health, and overlay state immediately (before slow glossary entries fetch),
      // while guarding each domain against fresher real-time events that arrived during bootstrap.
      const initialProfile =
        profiles.find((p) => p.is_active)?.id ?? profiles[0]?.id ?? null;

      set((state) => {
        const next: Partial<AppStoreState> = {
          health,
          bootstrapError: null,
          errorMessage: null,
        };
        if (configVersion === cfgVerBefore) {
          configVersion += 1;
          next.config = config;
          next.configLoaded = true;
        } else if (state.config !== null) {
          next.configLoaded = true;
        }
        if (overlayVisVersion === visVerBefore) {
          overlayVisVersion += 1;
          next.overlayVisible = overlayState.visible;
        }
        if (overlayLockVersion === lockVerBefore) {
          overlayLockVersion += 1;
          next.overlayLocked = overlayState.locked;
        }
        if (reqSeq === profileRequestSeq) {
          next.profiles = profiles;
          next.selectedProfileId = initialProfile;
        }
        return next;
      });

      const entries = initialProfile
        ? await ipc.glossaryListEntries(initialProfile)
        : [];
      if (reqSeq === profileRequestSeq) {
        set({ selectedProfileId: initialProfile, entries });
      }
    } catch (err) {
      const msg = formatError(err);
      set({ bootstrapError: msg, errorMessage: msg });
    }
  },

  refreshProfiles: async (preferredProfileId) => {
    const reqSeq = ++profileRequestSeq;
    try {
      const profiles = await ipc.glossaryListProfiles();
      if (reqSeq !== profileRequestSeq) return;
      const targetId =
        preferredProfileId !== undefined
          ? preferredProfileId
          : get().selectedProfileId;
      const validId =
        targetId && profiles.some((p) => p.id === targetId)
          ? targetId
          : (profiles.find((p) => p.is_active)?.id ?? profiles[0]?.id ?? null);
      const entries = validId ? await ipc.glossaryListEntries(validId) : [];
      if (reqSeq !== profileRequestSeq) return;
      set({ profiles, selectedProfileId: validId, entries, errorMessage: null });
    } catch (err) {
      if (reqSeq === profileRequestSeq) {
        set({ errorMessage: formatError(err) });
      }
    }
  },

  selectProfile: async (profileId) => {
    const reqSeq = ++profileRequestSeq;
    set({ selectedProfileId: profileId });
    try {
      const entries = profileId ? await ipc.glossaryListEntries(profileId) : [];
      if (reqSeq !== profileRequestSeq) return;
      set({ selectedProfileId: profileId, entries, errorMessage: null });
    } catch (err) {
      if (reqSeq === profileRequestSeq) {
        set({ errorMessage: formatError(err) });
      }
    }
  },

  setOverlayVisible: async (visible) => {
    try {
      const actual = await ipc.overlayToggleVisibility(visible);
      overlayVisVersion += 1;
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
      overlayLockVersion += 1;
      set((state) => ({
        overlayLocked: actual,
        config: state.config
          ? {
              ...state.config,
              overlay: {
                ...state.config.overlay,
                click_through_locked: actual,
              },
            }
          : state.config,
        statusMessage: actual ? "悬浮窗已锁定全穿透" : "悬浮窗已恢复智能悬停",
        errorMessage: null,
      }));
    } catch (err) {
      set({ errorMessage: formatError(err) });
    }
  },

  saveConfig: async (config) => {
    try {
      const saved = await ipc.configUpdate(config);
      configVersion += 1;
      overlayLockVersion += 1;
      set({
        config: saved,
        configLoaded: true,
        bootstrapError: null,
        overlayLocked: saved.overlay.click_through_locked,
        statusMessage: "配置已持久化保存",
        errorMessage: null,
      });
      return saved;
    } catch (err) {
      const msg = formatError(err);
      set({ errorMessage: msg });
      throw err;
    }
  },

  setThemeAtomic: async (theme) => {
    try {
      const saved = await ipc.configSetTheme(theme);
      configVersion += 1;
      set({
        config: saved,
        configLoaded: true,
        errorMessage: null,
      });
      return saved;
    } catch (err) {
      const msg = formatError(err);
      set({ errorMessage: msg });
      throw err;
    }
  },

  patchOverlayAtomic: async (patch) => {
    try {
      const saved = await ipc.overlayPatchSettings(patch);
      configVersion += 1;
      overlayLockVersion += 1;
      set({
        config: saved,
        configLoaded: true,
        overlayLocked: saved.overlay.click_through_locked,
        errorMessage: null,
      });
      return saved;
    } catch (err) {
      const msg = formatError(err);
      set({ errorMessage: msg });
      throw err;
    }
  },

  upsertScenePresetAtomic: async (preset, activate) => {
    try {
      const saved = await ipc.scenePresetUpsert(preset, activate);
      configVersion += 1;
      set({
        config: saved,
        configLoaded: true,
        errorMessage: null,
      });
      return saved;
    } catch (err) {
      const msg = formatError(err);
      set({ errorMessage: msg });
      throw err;
    }
  },

  deleteScenePresetAtomic: async (id) => {
    try {
      const saved = await ipc.scenePresetDelete(id);
      configVersion += 1;
      set({
        config: saved,
        configLoaded: true,
        errorMessage: null,
      });
      return saved;
    } catch (err) {
      const msg = formatError(err);
      set({ errorMessage: msg });
      throw err;
    }
  },

  setNotice: (status, error = null) => set({ statusMessage: status, errorMessage: error }),
}));
