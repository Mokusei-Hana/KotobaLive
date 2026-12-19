import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import { Theme } from "@astryxdesign/core/theme";
import { stoneTheme } from "@astryxdesign/theme-stone";
import type { WordLookupSavePayload } from "@/components";
import { Button, Toast, broadcastThemePreview, useThemeSync } from "@/design-system";
import {
  type AppConfig,
  type ConfigPatch,
  type LlmProviderEndpoint,
  type OverlaySettingsPatch,
  type ScenePreset,
  type ShortcutSettings,
  type ShortcutUpdateResult,
  type SubtitleDisplayMode,
  type ThemeMode,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { useAppStore } from "@/stores/appStore";
import { useMediaRuntime } from "@/stores/mediaComponentStore";
import { useUpdateStore } from "@/stores/updateStore";
import {
  AppShell,
  FALLBACK_APP_CONFIG,
  type MainNavTab,
  isTauriRuntime,
  useWorkbenchRuntime,
} from "./layout";
import {
  LiveSessionView,
  type LiveSessionViewProps,
  ProcessLoopbackFallbackDialog,
} from "./live";
import { LocalMediaView } from "./media";
import { OnboardingFlow } from "./onboarding";
import { PresetsCenterView } from "./presets";
import { ReviewCenterView } from "./review";
import { SettingsCenterView, type SettingsSectionId } from "./settings";

export interface MainAppProps {
  /** Optional due-review badge count for Review tab (T12 / T14a). */
  dueReviewCount?: number;
  /** Optional vocabulary save handler for Live view WordLookupPopover (T12). */
  onSaveVocab?: LiveSessionViewProps["onSaveVocab"];
  /** Optional saved-vocabulary checker for Live view WordLookupPopover (T12). */
  isSavedVocab?: LiveSessionViewProps["isSavedVocab"];
  /** Optional Review tab view slot (T14a). */
  reviewView?: ReactNode;
  /** Optional Settings tab view slot (T14b). */
  settingsView?: ReactNode;
}

const THEME_CYCLE_ORDER: readonly ThemeMode[] = ["system", "light", "dark"];

function applyOverlayPatchLocally(
  overlay: AppConfig["overlay"],
  patch: OverlaySettingsPatch,
): AppConfig["overlay"] {
  return {
    ...overlay,
    ...(patch.display_mode !== undefined
      ? { display_mode: patch.display_mode }
      : {}),
    ...(patch.show_furigana !== undefined
      ? { show_furigana: patch.show_furigana }
      : {}),
    ...(patch.click_through_locked !== undefined
      ? { click_through_locked: patch.click_through_locked }
      : {}),
    ...(patch.opacity !== undefined
      ? { opacity: Math.max(0, Math.min(1, patch.opacity)) }
      : {}),
    ...(patch.max_lines !== undefined
      ? { max_lines: Math.max(1, Math.min(3, patch.max_lines)) }
      : {}),
    ...(patch.font_size !== undefined
      ? { font_size: Math.max(14, Math.min(48, patch.font_size)) }
      : {}),
    ...(patch.ruby_size !== undefined
      ? { ruby_size: Math.max(8, Math.min(24, patch.ruby_size)) }
      : {}),
    ...(patch.font_family !== undefined
      ? { font_family: patch.font_family?.trim() || null }
      : {}),
    ...(patch.original_color !== undefined
      ? { original_color: patch.original_color?.trim() || null }
      : {}),
    ...(patch.translation_color !== undefined
      ? { translation_color: patch.translation_color?.trim() || null }
      : {}),
    ...(patch.use_accent_highlight !== undefined
      ? { use_accent_highlight: patch.use_accent_highlight }
      : {}),
  };
}

function applyConfigPatchLocally(
  base: AppConfig,
  patch: ConfigPatch,
): AppConfig {
  return {
    ...base,
    ...(patch.theme !== undefined ? { theme: patch.theme } : {}),
    ...(patch.appearance !== undefined
      ? { appearance: { ...base.appearance, ...patch.appearance } }
      : {}),
    ...(patch.asr !== undefined
      ? { asr: { ...base.asr, ...patch.asr } }
      : {}),
    ...(patch.translation !== undefined
      ? { translation: { ...base.translation, ...patch.translation } }
      : {}),
    ...(patch.overlay !== undefined
      ? { overlay: applyOverlayPatchLocally(base.overlay, patch.overlay) }
      : {}),
    ...(patch.storage !== undefined
      ? { storage: { ...base.storage, ...patch.storage } }
      : {}),
    ...(patch.minimize_to_tray !== undefined
      ? { minimize_to_tray: patch.minimize_to_tray }
      : {}),
    ...(patch.github ? { github: patch.github } : {}),
    ...(patch.model_mirror !== undefined
      ? { model_mirror: patch.model_mirror }
      : {}),
    ...(patch.custom_mirror_url !== undefined
      ? { custom_mirror_url: patch.custom_mirror_url?.trim() || null }
      : {}),
    ...(patch.proxy_mode !== undefined ? { proxy_mode: patch.proxy_mode } : {}),
    ...(patch.custom_proxy_url !== undefined
      ? { custom_proxy_url: patch.custom_proxy_url?.trim() || null }
      : {}),
  };
}

export function MainApp({
  dueReviewCount,
  onSaveVocab,
  isSavedVocab,
  reviewView,
  settingsView,
}: MainAppProps = {}) {
  const {
    health,
    config,
    configLoaded,
    bootstrapError,
    overlayVisible,
    overlayLocked,
    profiles,
    selectedProfileId,
    entries,
    vocabStats,
    statusMessage,
    errorMessage,
    bootstrap,
    applyRemoteConfig,
    applyRemoteOverlayVisible,
    applyRemoteOverlayLocked,
    refreshVocabStats,
    refreshProfiles,
    selectProfile,
    setOverlayVisible,
    setOverlayLocked,
    saveConfig,
    patchConfigAtomic,
    setThemeAtomic,
    patchOverlayAtomic,
    setTranslationModeAtomic,
    upsertScenePresetAtomic,
    deleteScenePresetAtomic,
    upsertTranslationProviderAtomic,
    deleteTranslationProviderAtomic,
    completeOnboardingAtomic,
    updateShortcutsAtomic,
    setNotice,
  } = useAppStore();

  const [activeTab, setActiveTab] = useState<MainNavTab>("live");
  const mediaReady = useMediaRuntime(setNotice);
  useEffect(() => {
    if (!mediaReady && activeTab === "media") setActiveTab("live");
  }, [activeTab, mediaReady]);

  const [settingsSection, setSettingsSection] =
    useState<SettingsSectionId>("appearance");
  const [onboardingOpen, setOnboardingOpen] = useState(false);
  const onboardingAutoCheckedRef = useRef(false);
  const [localConfig, setLocalConfig] = useState<AppConfig>(FALLBACK_APP_CONFIG);
  const localConfigRef = useRef(localConfig);
  localConfigRef.current = localConfig;

  const tauriMode = isTauriRuntime();
  const canWriteConfig = !tauriMode || configLoaded;
  const effectiveConfig = config ?? localConfig;
  const effectiveDueReviewCount = dueReviewCount ?? vocabStats?.due_count;

  const refreshDueReviewCount = useCallback(async () => {
    if (dueReviewCount !== undefined || !isTauriRuntime()) {
      return;
    }
    await refreshVocabStats();
  }, [dueReviewCount, refreshVocabStats]);

  const handleRemoteConfig = useCallback(
    (next: AppConfig) => {
      applyRemoteConfig(next);
      const confirmed = useAppStore.getState().config;
      if (confirmed) {
        setLocalConfig(confirmed);
      }
    },
    [applyRemoteConfig],
  );

  const { resolvedMode } = useThemeSync(
    {
      theme: effectiveConfig.theme,
      appearance: effectiveConfig.appearance,
      configRevision: effectiveConfig.config_revision,
    },
    handleRemoteConfig,
  );

  // Sync store config into local fallback state & trigger first-run onboarding once real config loads.
  useEffect(() => {
    if (config) {
      setLocalConfig(config);
      if (!onboardingAutoCheckedRef.current) {
        onboardingAutoCheckedRef.current = true;
        if (!config.appearance.onboarding_completed) {
          setOnboardingOpen(true);
        }
      }
    }
  }, [config]);

  // Initial bootstrap and Tauri overlay state listeners (disposed-guarded against mount races).
  useEffect(() => {
    void bootstrap();
    void refreshDueReviewCount();
    if (!isTauriRuntime()) {
      return;
    }

    let disposed = false;

    const unlistenVis = ipc
      .onOverlayVisibility((visible) => {
        if (!disposed) {
          applyRemoteOverlayVisible(visible);
        }
      })
      .then((fn) => {
        if (disposed) {
          fn();
          return () => {};
        }
        return fn;
      })
      .catch(() => () => {});

    const unlistenLock = ipc
      .onOverlayLockState((event) => {
        if (disposed) return;
        applyRemoteOverlayLocked(event.locked);
        setLocalConfig((prev) => ({
          ...prev,
          overlay: { ...prev.overlay, click_through_locked: event.locked },
        }));
      })
      .then((fn) => {
        if (disposed) {
          fn();
          return () => {};
        }
        return fn;
      })
      .catch(() => () => {});

    const unlistenOpenSettings = ipc
      .onMainOpenSettingsSection((section) => {
        if (disposed) return;
        const valid: SettingsSectionId[] = [
          "appearance",
          "asr",
          "translation",
          "dictionaries",
          "system",
        ];
        const target = valid.includes(section as SettingsSectionId)
          ? (section as SettingsSectionId)
          : "translation";
        setSettingsSection(target);
        setActiveTab("settings");
      })
      .then((fn) => {
        if (disposed) {
          fn();
          return () => {};
        }
        return fn;
      })
      .catch(() => () => {});

    const unlistenUpdate = useUpdateStore
      .getState()
      .observe()
      .then((fn) => {
        if (disposed) {
          fn();
          return () => {};
        }
        return fn;
      })
      .catch(() => () => {});

    return () => {
      disposed = true;
      void unlistenVis.then((fn) => fn());
      void unlistenLock.then((fn) => fn());
      void unlistenOpenSettings.then((fn) => fn());
      void unlistenUpdate.then((fn) => fn());
    };
  }, [
    applyRemoteOverlayLocked,
    applyRemoteOverlayVisible,
    bootstrap,
    refreshDueReviewCount,
  ]);

  // Refresh due-review count when returning to Live (or custom reviewView);
  // default ReviewCenterView shares the same versioned store and refreshes on mount.
  useEffect(() => {
    if (
      activeTab === "live" ||
      (activeTab === "review" && reviewView !== undefined)
    ) {
      void refreshDueReviewCount();
    }
  }, [activeTab, refreshDueReviewCount, reviewView]);

  // Auto-dismiss transient toast notifications.
  useEffect(() => {
    if (!statusMessage && !errorMessage) return;
    const timer = window.setTimeout(
      () => setNotice(null, null),
      errorMessage ? 4800 : 2800,
    );
    return () => window.clearTimeout(timer);
  }, [errorMessage, setNotice, statusMessage]);

  const ensureConfigWritable = useCallback(() => {
    if (isTauriRuntime() && !useAppStore.getState().configLoaded) {
      const errMsg = "配置尚未加载完成，已拦截写入以保护磁盘配置；请稍候或点击重试加载。";
      setNotice(null, errMsg);
      throw new Error(errMsg);
    }
  }, [setNotice]);

  const persistConfig = useCallback(
    async (next: AppConfig) => {
      ensureConfigWritable();
      const fallbackPrev = useAppStore.getState().config ?? localConfigRef.current;
      broadcastThemePreview({
        theme: next.theme,
        appearance: next.appearance,
      });
      if (isTauriRuntime()) {
        try {
          const saved = await saveConfig(next);
          setLocalConfig(saved);
        } catch (err) {
          // Roll back theme preview to the latest confirmed store config (never stale pre-request snapshot).
          const latest = useAppStore.getState().config ?? fallbackPrev;
          setLocalConfig(latest);
          broadcastThemePreview({
            theme: latest.theme,
            appearance: latest.appearance,
          });
          throw err;
        }
      } else {
        setLocalConfig(next);
        useAppStore.setState({ config: next });
      }
    },
    [ensureConfigWritable, saveConfig],
  );

  const handlePatchConfig = useCallback(
    async (patch: ConfigPatch): Promise<AppConfig> => {
      ensureConfigWritable();
      const base = useAppStore.getState().config ?? localConfigRef.current;
      const affectsTheme =
        patch.theme !== undefined || patch.appearance !== undefined;
      if (affectsTheme) {
        broadcastThemePreview({
          theme: patch.theme ?? base.theme,
          appearance: { ...base.appearance, ...patch.appearance },
        });
      }
      if (isTauriRuntime()) {
        try {
          const saved = await patchConfigAtomic(patch);
          setLocalConfig(saved);
          return saved;
        } catch (err) {
          if (affectsTheme) {
            const latest = useAppStore.getState().config ?? base;
            broadcastThemePreview({
              theme: latest.theme,
              appearance: latest.appearance,
            });
          }
          throw err;
        }
      }
      const next = applyConfigPatchLocally(base, patch);
      setLocalConfig(next);
      useAppStore.setState({ config: next });
      return next;
    },
    [ensureConfigWritable, patchConfigAtomic],
  );

  const handleSetTheme = useCallback(
    async (theme: ThemeMode): Promise<AppConfig> => {
      ensureConfigWritable();
      const base = useAppStore.getState().config ?? localConfigRef.current;
      broadcastThemePreview({
        theme,
        appearance: base.appearance,
      });
      if (isTauriRuntime()) {
        try {
          const saved = await setThemeAtomic(theme);
          setLocalConfig(saved);
          return saved;
        } catch (err) {
          const latest = useAppStore.getState().config ?? base;
          broadcastThemePreview({
            theme: latest.theme,
            appearance: latest.appearance,
          });
          throw err;
        }
      }
      const next: AppConfig = { ...base, theme };
      setLocalConfig(next);
      useAppStore.setState({ config: next });
      return next;
    },
    [ensureConfigWritable, setThemeAtomic],
  );

  const handlePatchOverlay = useCallback(
    async (patch: OverlaySettingsPatch): Promise<AppConfig> => {
      ensureConfigWritable();
      if (isTauriRuntime()) {
        const saved = await patchOverlayAtomic(patch);
        setLocalConfig(saved);
        return saved;
      }
      const base = useAppStore.getState().config ?? localConfigRef.current;
      const next: AppConfig = {
        ...base,
        overlay: applyOverlayPatchLocally(base.overlay, patch),
      };
      setLocalConfig(next);
      useAppStore.setState({ config: next });
      return next;
    },
    [ensureConfigWritable, patchOverlayAtomic],
  );

  const handleUpsertTranslationProvider = useCallback(
    async (endpoint: LlmProviderEndpoint): Promise<AppConfig> => {
      ensureConfigWritable();
      if (isTauriRuntime()) {
        const saved = await upsertTranslationProviderAtomic(endpoint);
        setLocalConfig(saved);
        return saved;
      }
      const base = useAppStore.getState().config ?? localConfigRef.current;
      const exists = base.translation.providers.some((p) => p.id === endpoint.id);
      const nextProviders = exists
        ? base.translation.providers.map((p) =>
            p.id === endpoint.id ? endpoint : p,
          )
        : [...base.translation.providers, endpoint];
      const next: AppConfig = {
        ...base,
        translation: { ...base.translation, providers: nextProviders },
      };
      setLocalConfig(next);
      useAppStore.setState({ config: next });
      return next;
    },
    [ensureConfigWritable, upsertTranslationProviderAtomic],
  );

  const handleDeleteTranslationProvider = useCallback(
    async (id: string): Promise<AppConfig> => {
      ensureConfigWritable();
      if (isTauriRuntime()) {
        const saved = await deleteTranslationProviderAtomic(id);
        setLocalConfig(saved);
        return saved;
      }
      const base = useAppStore.getState().config ?? localConfigRef.current;
      const next: AppConfig = {
        ...base,
        translation: {
          ...base.translation,
          providers: base.translation.providers.filter((p) => p.id !== id),
        },
        scene_presets: base.scene_presets.map((preset) =>
          preset.translation_provider_override === id
            ? { ...preset, translation_provider_override: null }
            : preset,
        ),
      };
      setLocalConfig(next);
      useAppStore.setState({ config: next });
      return next;
    },
    [deleteTranslationProviderAtomic, ensureConfigWritable],
  );

  const handleUpdateShortcuts = useCallback(
    async (shortcuts: ShortcutSettings): Promise<ShortcutUpdateResult> => {
      ensureConfigWritable();
      if (isTauriRuntime()) {
        const res = await updateShortcutsAtomic(shortcuts);
        setLocalConfig(res.config);
        return res;
      }
      const base = useAppStore.getState().config ?? localConfigRef.current;
      const next: AppConfig = { ...base, shortcuts };
      setLocalConfig(next);
      useAppStore.setState({ config: next });
      return { config: next, failures: [] };
    },
    [ensureConfigWritable, updateShortcutsAtomic],
  );

  const handleUpsertScenePreset = useCallback(
    async (preset: ScenePreset, activate: boolean): Promise<AppConfig> => {
      ensureConfigWritable();
      if (isTauriRuntime()) {
        const saved = await upsertScenePresetAtomic(preset, activate);
        setLocalConfig(saved);
        return saved;
      }
      const base = useAppStore.getState().config ?? localConfig;
      const exists = base.scene_presets.some((p) => p.id === preset.id);
      const nextPresets = exists
        ? base.scene_presets.map((p) => (p.id === preset.id ? preset : p))
        : [...base.scene_presets, preset];
      const shouldActivate = activate || base.active_scene_preset_id === preset.id;
      const next: AppConfig = {
        ...base,
        scene_presets: nextPresets,
        active_scene_preset_id: shouldActivate
          ? preset.id
          : base.active_scene_preset_id,
        translation: shouldActivate
          ? { ...base.translation, enabled: preset.translation_enabled }
          : base.translation,
        overlay: shouldActivate
          ? {
              ...base.overlay,
              display_mode: preset.display_mode,
              show_furigana: preset.show_furigana,
              opacity: preset.overlay_opacity,
              max_lines: preset.overlay_max_lines,
              font_size: preset.overlay_font_size,
            }
          : base.overlay,
      };
      setLocalConfig(next);
      useAppStore.setState({ config: next });
      return next;
    },
    [ensureConfigWritable, localConfig, upsertScenePresetAtomic],
  );

  const handleDeleteScenePreset = useCallback(
    async (id: string): Promise<AppConfig> => {
      ensureConfigWritable();
      if (isTauriRuntime()) {
        const saved = await deleteScenePresetAtomic(id);
        setLocalConfig(saved);
        return saved;
      }
      const base = useAppStore.getState().config ?? localConfig;
      const remaining = base.scene_presets.filter((p) => p.id !== id);
      const fallback =
        remaining.find((p) => p.id === "idol_live") ?? remaining[0];
      if (!fallback) {
        throw new Error("至少需保留一个场景预设");
      }
      const wasActive = base.active_scene_preset_id === id;
      const next: AppConfig = {
        ...base,
        scene_presets: remaining,
        active_scene_preset_id: wasActive
          ? fallback.id
          : base.active_scene_preset_id,
        translation: wasActive
          ? { ...base.translation, enabled: fallback.translation_enabled }
          : base.translation,
        overlay: wasActive
          ? {
              ...base.overlay,
              display_mode: fallback.display_mode,
              show_furigana: fallback.show_furigana,
              opacity: fallback.overlay_opacity,
              max_lines: fallback.overlay_max_lines,
              font_size: fallback.overlay_font_size,
            }
          : base.overlay,
      };
      setLocalConfig(next);
      useAppStore.setState({ config: next });
      return next;
    },
    [deleteScenePresetAtomic, ensureConfigWritable, localConfig],
  );

  const runtime = useWorkbenchRuntime({
    config: effectiveConfig,
    configLoaded: canWriteConfig,
    persistConfig,
    upsertScenePreset: handleUpsertScenePreset,
    refreshGlossaryProfiles: refreshProfiles,
    setOverlayLocked,
    onNotice: setNotice,
  });

  const handleCycleTheme = useCallback(() => {
    if (!canWriteConfig) {
      setNotice(null, "配置尚未加载完成，请稍候再切换主题");
      return;
    }
    const base = useAppStore.getState().config ?? localConfig;
    const idx = THEME_CYCLE_ORDER.indexOf(base.theme);
    const nextTheme =
      THEME_CYCLE_ORDER[(idx + 1) % THEME_CYCLE_ORDER.length] ?? "system";
    broadcastThemePreview({
      theme: nextTheme,
      appearance: base.appearance,
    });
    if (isTauriRuntime()) {
      void setThemeAtomic(nextTheme)
        .then((saved) => setLocalConfig(saved))
        .catch(() => {
          const rollback = useAppStore.getState().config ?? base;
          broadcastThemePreview({
            theme: rollback.theme,
            appearance: rollback.appearance,
          });
        });
    } else {
      const next = { ...base, theme: nextTheme };
      setLocalConfig(next);
      useAppStore.setState({ config: next });
    }
  }, [canWriteConfig, localConfig, setNotice, setThemeAtomic]);

  const handleToggleFurigana = useCallback(() => {
    if (!canWriteConfig) {
      setNotice(null, "配置尚未加载完成，请稍候再切换假名显示");
      return;
    }
    const base = useAppStore.getState().config ?? localConfig;
    const nextFurigana = !base.overlay.show_furigana;
    if (isTauriRuntime()) {
      void patchOverlayAtomic({ show_furigana: nextFurigana })
        .then((saved) => setLocalConfig(saved))
        .catch(() => {
          // Error already surfaced via store notice.
        });
    } else {
      const next: AppConfig = {
        ...base,
        overlay: { ...base.overlay, show_furigana: nextFurigana },
      };
      setLocalConfig(next);
      useAppStore.setState({ config: next });
    }
  }, [canWriteConfig, localConfig, patchOverlayAtomic, setNotice]);

  const handleDisplayModeChange = useCallback(
    (display_mode: SubtitleDisplayMode) => {
      if (!canWriteConfig) {
        setNotice(null, "配置尚未加载完成，请稍候再切换字幕模式");
        return;
      }
      if (isTauriRuntime()) {
        void setTranslationModeAtomic(display_mode)
          .then((saved) => setLocalConfig(saved))
          .catch(() => {
            // Error already surfaced via store notice.
          });
      } else {
        const base = useAppStore.getState().config ?? localConfigRef.current;
        const next: AppConfig = {
          ...base,
          translation: {
            ...base.translation,
            enabled: display_mode !== "original_only",
          },
          overlay: {
            ...base.overlay,
            display_mode,
          },
        };
        setLocalConfig(next);
        useAppStore.setState({ config: next });
      }
    },
    [canWriteConfig, setNotice, setTranslationModeAtomic],
  );

  const handleSetOverlayVisible = useCallback(
    async (visible: boolean) => {
      if (!isTauriRuntime()) {
        useAppStore.setState({ overlayVisible: visible });
        return;
      }
      await setOverlayVisible(visible);
    },
    [setOverlayVisible],
  );

  const handleToggleOverlayVisible = useCallback(() => {
    void handleSetOverlayVisible(!overlayVisible);
  }, [handleSetOverlayVisible, overlayVisible]);

  const { syncActivatedScenePreset } = runtime;

  const handleCompleteOnboarding = useCallback(
    async (scenePresetId: string | null, forceOriginalOnly: boolean) => {
      ensureConfigWritable();
      let saved: AppConfig;
      if (isTauriRuntime()) {
        saved = await completeOnboardingAtomic(scenePresetId, forceOriginalOnly);
        setLocalConfig(saved);
      } else {
        const base = useAppStore.getState().config ?? localConfigRef.current;
        const target = scenePresetId
          ? (base.scene_presets.find((p) => p.id === scenePresetId) ?? null)
          : null;
        const next: AppConfig = {
          ...base,
          appearance: {
            ...base.appearance,
            onboarding_completed: true,
          },
          active_scene_preset_id: target
            ? target.id
            : base.active_scene_preset_id,
          translation: {
            ...base.translation,
            enabled: forceOriginalOnly
              ? false
              : target
                ? target.translation_enabled
                : base.translation.enabled,
          },
          overlay: target
            ? {
                ...base.overlay,
                show_furigana: target.show_furigana,
                opacity: target.overlay_opacity,
                max_lines: target.overlay_max_lines,
                font_size: target.overlay_font_size,
                display_mode: forceOriginalOnly
                  ? "original_only"
                  : target.display_mode,
              }
            : forceOriginalOnly
              ? { ...base.overlay, display_mode: "original_only" }
              : base.overlay,
        };
        setLocalConfig(next);
        useAppStore.setState({ config: next });
        saved = next;
      }

      if (scenePresetId) {
        const activated = saved.scene_presets.find((p) => p.id === scenePresetId);
        if (activated) {
          await syncActivatedScenePreset(activated);
        }
      }
    },
    [completeOnboardingAtomic, ensureConfigWritable, syncActivatedScenePreset],
  );

  const handleToggleOverlayLocked = useCallback(() => {
    if (!isTauriRuntime()) {
      useAppStore.setState({ overlayLocked: !overlayLocked });
      return;
    }
    void setOverlayLocked(!overlayLocked);
  }, [overlayLocked, setOverlayLocked]);

  const handleDefaultSaveVocab = useCallback(
    async (payload: WordLookupSavePayload): Promise<boolean> => {
      if (!isTauriRuntime()) {
        setNotice(`已收藏「${payload.token.lemma || payload.token.surface}」`, null);
        return true;
      }
      const lemma = payload.token.lemma || payload.token.surface;
      try {
        await ipc.vocabAdd({
          lemma,
          surface: payload.token.surface,
          reading: payload.token.reading,
          pos: payload.token.pos,
          meaning_summary: payload.primaryMeaning,
          ai_note: payload.aiExplanation ?? null,
          example_sentence_ja: payload.sentenceContext.textJa,
          example_translation: payload.sentenceContext.translation ?? null,
          source_utterance_id: payload.sentenceContext.utteranceId,
          duplicate_strategy: "update_existing",
        });
        setNotice(`已收藏生词「${lemma}」`, null);
        void refreshDueReviewCount();
        return true;
      } catch (err) {
        setNotice(null, `收藏生词失败：${parseAppError(err).message}`);
        throw err;
      }
    },
    [refreshDueReviewCount, setNotice],
  );

  const handlePickSavePath = useCallback(
    async (opts: { defaultName: string; extension: string }) => {
      if (!isTauriRuntime()) return null;
      return ipc.dialogPickSaveFile(opts.defaultName, opts.extension);
    },
    [],
  );

  const handlePickOpenFile = useCallback(
    async (opts: { title: string; extensions: string[] }) => {
      if (!isTauriRuntime()) return null;
      return ipc.dialogPickOpenFile(opts.title, opts.extensions);
    },
    [],
  );

  const handleOpenDataDir = useCallback(async () => {
    if (!isTauriRuntime()) {
      setNotice("浏览器预览模式无法调用系统资源管理器。", null);
      return;
    }
    await ipc.systemOpenDataDir();
  }, [setNotice]);

  const handleTestProviderEndpoint = useCallback(
    async (endpoint: LlmProviderEndpoint) => {
      return ipc.translateTestEndpoint(endpoint);
    },
    [],
  );

  const openSettingsSection = useCallback((section: SettingsSectionId) => {
    setSettingsSection(section);
    setActiveTab("settings");
  }, []);

  const toastMessage = errorMessage ?? statusMessage;
  const toastTone = errorMessage ? "danger" : "info";

  return (
    <Theme theme={stoneTheme} mode={resolvedMode}>
      {tauriMode && !configLoaded && bootstrapError && (
        <div
          role="alert"
          className="flex items-center justify-between gap-3 border-b border-[var(--status-danger)]/30 bg-[var(--status-danger-bg)] px-4 py-2 text-xs text-[var(--status-danger-text)]"
        >
          <span className="truncate">
            配置加载失败（已暂停配置写入以保护原配置文件）：{bootstrapError}
          </span>
          <Button
            size="sm"
            variant="secondary"
            onClick={() => void bootstrap()}
          >
            重试加载
          </Button>
        </div>
      )}

      <AppShell
        activeTab={activeTab}
        onTabChange={setActiveTab}
        config={effectiveConfig}
        configReady={canWriteConfig}
        resolvedThemeMode={resolvedMode}
        onCycleTheme={handleCycleTheme}
        onToggleFurigana={handleToggleFurigana}
        onDisplayModeChange={handleDisplayModeChange}
        overlayVisible={overlayVisible}
        overlayLocked={overlayLocked}
        onToggleOverlayVisible={handleToggleOverlayVisible}
        onToggleOverlayLocked={handleToggleOverlayLocked}
        runtime={runtime}
        dueReviewCount={effectiveDueReviewCount}
        onOpenUpdateSettings={() => openSettingsSection("system")}
        onNotice={setNotice}
        liveView={
          <LiveSessionView
            config={effectiveConfig}
            runtime={runtime}
            onToggleFurigana={handleToggleFurigana}
            onDisplayModeChange={handleDisplayModeChange}
            onNavigatePresets={() => setActiveTab("presets")}
            onNavigateSettings={() => openSettingsSection("appearance")}
            onNavigateTranslationSettings={() =>
              openSettingsSection("translation")
            }
            onNavigateDictionarySettings={() =>
              openSettingsSection("dictionaries")
            }
            onSaveVocab={onSaveVocab ?? handleDefaultSaveVocab}
            isSavedVocab={isSavedVocab}
          />
        }
        mediaView={mediaReady && (
          <LocalMediaView
            config={effectiveConfig}
            occluded={onboardingOpen || runtime.fallbackDialog.open}
            onToggleFurigana={handleToggleFurigana}
            onNavigateAsrSettings={() => openSettingsSection("asr")}
            onNavigateTranslationSettings={() =>
              openSettingsSection("translation")
            }
            onNavigateDictionarySettings={() =>
              openSettingsSection("dictionaries")
            }
            onVocabMutated={refreshDueReviewCount}
            onNotice={setNotice}
          />
        )}
        presetsView={
          <PresetsCenterView
            config={effectiveConfig}
            profiles={profiles}
            selectedProfileId={selectedProfileId}
            entries={entries}
            onSaveConfig={persistConfig}
            onUpsertScenePreset={handleUpsertScenePreset}
            onDeleteScenePreset={handleDeleteScenePreset}
            onApplyPreset={runtime.applyScenePreset}
            onSelectProfile={selectProfile}
            onRefreshProfiles={refreshProfiles}
            onNotice={setNotice}
          />
        }
        reviewView={
          reviewView ?? (
            <ReviewCenterView
              config={effectiveConfig}
              appDataDir={health?.app_data_dir}
              onNavigateSettings={() => openSettingsSection("dictionaries")}
              onNotice={setNotice}
              onPickSavePath={handlePickSavePath}
            />
          )
        }
        settingsView={
          settingsView ?? (
            <SettingsCenterView
              config={effectiveConfig}
              resolvedThemeMode={resolvedMode}
              appDataDir={health?.app_data_dir}
              isPortable={health?.is_portable}
              isCaptureRunning={
                runtime.audioStatus.running || runtime.captureBusy
              }
              initialSection={settingsSection}
              onPatchConfig={handlePatchConfig}
              onSetTheme={handleSetTheme}
              onPatchOverlay={handlePatchOverlay}
              onUpsertTranslationProvider={handleUpsertTranslationProvider}
              onDeleteTranslationProvider={handleDeleteTranslationProvider}
              onUpdateShortcuts={handleUpdateShortcuts}
              onReopenOnboarding={() => setOnboardingOpen(true)}
              onNotice={setNotice}
              onPickOpenFile={handlePickOpenFile}
              onOpenDataDir={handleOpenDataDir}
              onTestProviderEndpoint={handleTestProviderEndpoint}
            />
          )
        }
      />

      {/* First-Run 3-Step Light Onboarding (T14b) */}
      <OnboardingFlow
        open={onboardingOpen}
        config={effectiveConfig}
        resolvedThemeMode={resolvedMode}
        overlayVisible={overlayVisible}
        onPatchConfig={handlePatchConfig}
        onPatchOverlay={handlePatchOverlay}
        onCompleteOnboarding={handleCompleteOnboarding}
        onSetOverlayVisible={handleSetOverlayVisible}
        onClose={() => setOnboardingOpen(false)}
        onNotice={setNotice}
        onPickOpenFile={handlePickOpenFile}
      />

      {/* Win10 Process Loopback Informed Fallback Dialog (works in both Standard & Companion modes) */}
      <ProcessLoopbackFallbackDialog
        dialog={runtime.fallbackDialog}
        onClose={runtime.closeFallbackDialog}
        onConfirmFallback={() => void runtime.confirmDegradeToSystem()}
      />

      <Toast
        message={toastMessage}
        tone={toastTone}
        onDismiss={() => setNotice(null, null)}
      />
    </Theme>
  );
}
