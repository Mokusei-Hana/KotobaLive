import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import type { WordLookupSavePayload } from "@/components";
import { Button, Toast, broadcastThemePreview, useThemeSync } from "@/design-system";
import {
  type AppConfig,
  type LlmProviderEndpoint,
  type ScenePreset,
  type ThemeMode,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { useAppStore } from "@/stores/appStore";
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
    statusMessage,
    errorMessage,
    bootstrap,
    applyRemoteConfig,
    applyRemoteOverlayVisible,
    applyRemoteOverlayLocked,
    refreshProfiles,
    selectProfile,
    setOverlayVisible,
    setOverlayLocked,
    saveConfig,
    setThemeAtomic,
    patchOverlayAtomic,
    upsertScenePresetAtomic,
    deleteScenePresetAtomic,
    setNotice,
  } = useAppStore();

  const [activeTab, setActiveTab] = useState<MainNavTab>("live");
  const [settingsSection, setSettingsSection] =
    useState<SettingsSectionId>("appearance");
  const [onboardingOpen, setOnboardingOpen] = useState(false);
  const onboardingAutoCheckedRef = useRef(false);
  const [localConfig, setLocalConfig] = useState<AppConfig>(FALLBACK_APP_CONFIG);
  const [fetchedDueCount, setFetchedDueCount] = useState<number | undefined>(
    undefined,
  );

  const tauriMode = isTauriRuntime();
  const canWriteConfig = !tauriMode || configLoaded;
  const effectiveConfig = config ?? localConfig;
  const effectiveDueReviewCount = dueReviewCount ?? fetchedDueCount;

  const refreshDueReviewCount = useCallback(async () => {
    if (dueReviewCount !== undefined || !isTauriRuntime()) {
      return;
    }
    try {
      const stats = await ipc.vocabGetStats();
      setFetchedDueCount(stats.due_count);
    } catch {
      // Non-blocking badge fetch; ignore transient startup errors.
    }
  }, [dueReviewCount]);

  const handleRemoteConfig = useCallback(
    (next: AppConfig) => {
      setLocalConfig(next);
      applyRemoteConfig(next);
    },
    [applyRemoteConfig],
  );

  const { resolvedMode } = useThemeSync(
    {
      theme: effectiveConfig.theme,
      appearance: effectiveConfig.appearance,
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

    return () => {
      disposed = true;
      void unlistenVis.then((fn) => fn());
      void unlistenLock.then((fn) => fn());
    };
  }, [
    applyRemoteOverlayLocked,
    applyRemoteOverlayVisible,
    bootstrap,
    refreshDueReviewCount,
  ]);

  // Refresh due-review count when returning to Live or Review tabs.
  useEffect(() => {
    if (activeTab === "live" || activeTab === "review") {
      void refreshDueReviewCount();
    }
  }, [activeTab, refreshDueReviewCount]);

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
      const prev = useAppStore.getState().config ?? localConfig;
      setLocalConfig(next);
      broadcastThemePreview({
        theme: next.theme,
        appearance: next.appearance,
      });
      if (isTauriRuntime()) {
        try {
          const saved = await saveConfig(next);
          setLocalConfig(saved);
        } catch (err) {
          // Roll back optimistic local preview on persistence failure and propagate error.
          setLocalConfig(prev);
          broadcastThemePreview({
            theme: prev.theme,
            appearance: prev.appearance,
          });
          throw err;
        }
      } else {
        useAppStore.setState({ config: next });
      }
    },
    [ensureConfigWritable, localConfig, saveConfig],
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

  const handleToggleOverlayVisible = useCallback(() => {
    if (!isTauriRuntime()) {
      useAppStore.setState({ overlayVisible: !overlayVisible });
      return;
    }
    void setOverlayVisible(!overlayVisible);
  }, [overlayVisible, setOverlayVisible]);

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
    <>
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
        overlayVisible={overlayVisible}
        overlayLocked={overlayLocked}
        onToggleOverlayVisible={handleToggleOverlayVisible}
        onToggleOverlayLocked={handleToggleOverlayLocked}
        runtime={runtime}
        dueReviewCount={effectiveDueReviewCount}
        liveView={
          <LiveSessionView
            config={effectiveConfig}
            glossaryProfiles={profiles}
            runtime={runtime}
            overlayVisible={overlayVisible}
            overlayLocked={overlayLocked}
            onToggleOverlayVisible={handleToggleOverlayVisible}
            onToggleOverlayLocked={handleToggleOverlayLocked}
            onToggleFurigana={handleToggleFurigana}
            onNavigatePresets={() => setActiveTab("presets")}
            onNavigateSettings={() => openSettingsSection("appearance")}
            onNavigateDictionarySettings={() =>
              openSettingsSection("dictionaries")
            }
            onSaveVocab={onSaveVocab ?? handleDefaultSaveVocab}
            isSavedVocab={isSavedVocab}
          />
        }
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
              onDueReviewCountChange={setFetchedDueCount}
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
              initialSection={settingsSection}
              onSaveConfig={persistConfig}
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
        onSaveConfig={persistConfig}
        onApplyPreset={runtime.applyScenePreset}
        onToggleOverlayVisible={handleToggleOverlayVisible}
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
    </>
  );
}
