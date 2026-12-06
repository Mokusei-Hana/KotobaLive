import { type ReactNode, useCallback, useEffect, useRef, useState } from "react";
import type { WordLookupSavePayload } from "@/components";
import { Toast, broadcastThemePreview, useThemeSync } from "@/design-system";
import {
  type AppConfig,
  type LlmProviderEndpoint,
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
    overlayVisible,
    overlayLocked,
    profiles,
    selectedProfileId,
    entries,
    statusMessage,
    errorMessage,
    bootstrap,
    refreshProfiles,
    selectProfile,
    setOverlayVisible,
    setOverlayLocked,
    saveConfig,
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

  const handleRemoteConfig = useCallback((next: AppConfig) => {
    setLocalConfig(next);
    useAppStore.setState({
      config: next,
      overlayLocked: next.overlay.click_through_locked,
    });
  }, []);

  const { resolvedMode } = useThemeSync(
    {
      theme: effectiveConfig.theme,
      appearance: effectiveConfig.appearance,
    },
    handleRemoteConfig,
  );

  // Sync store config into local fallback state & trigger first-run onboarding once config loads.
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

  // Initial bootstrap and Tauri overlay state listeners.
  useEffect(() => {
    void bootstrap();
    void refreshDueReviewCount();
    if (!isTauriRuntime()) {
      return;
    }

    const unlistenVis = ipc
      .onOverlayVisibility((visible) => {
        useAppStore.setState({ overlayVisible: visible });
      })
      .catch(() => () => {});

    const unlistenLock = ipc
      .onOverlayLockState((event) => {
        useAppStore.setState({ overlayLocked: event.locked });
        setLocalConfig((prev) => ({
          ...prev,
          overlay: { ...prev.overlay, click_through_locked: event.locked },
        }));
      })
      .catch(() => () => {});

    return () => {
      void unlistenVis.then((fn) => fn());
      void unlistenLock.then((fn) => fn());
    };
  }, [bootstrap, refreshDueReviewCount]);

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

  const persistConfig = useCallback(
    async (next: AppConfig) => {
      setLocalConfig(next);
      broadcastThemePreview({
        theme: next.theme,
        appearance: next.appearance,
      });
      if (isTauriRuntime()) {
        await saveConfig(next);
      } else {
        useAppStore.setState({ config: next });
      }
    },
    [saveConfig],
  );

  const runtime = useWorkbenchRuntime({
    config: effectiveConfig,
    persistConfig,
    refreshGlossaryProfiles: refreshProfiles,
    setOverlayLocked,
    onNotice: setNotice,
  });

  const handleCycleTheme = useCallback(() => {
    const idx = THEME_CYCLE_ORDER.indexOf(effectiveConfig.theme);
    const nextTheme =
      THEME_CYCLE_ORDER[(idx + 1) % THEME_CYCLE_ORDER.length] ?? "system";
    void persistConfig({ ...effectiveConfig, theme: nextTheme });
  }, [effectiveConfig, persistConfig]);

  const handleToggleFurigana = useCallback(() => {
    void persistConfig({
      ...effectiveConfig,
      overlay: {
        ...effectiveConfig.overlay,
        show_furigana: !effectiveConfig.overlay.show_furigana,
      },
    });
  }, [effectiveConfig, persistConfig]);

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
        return false;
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
      <AppShell
        activeTab={activeTab}
        onTabChange={setActiveTab}
        config={effectiveConfig}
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
