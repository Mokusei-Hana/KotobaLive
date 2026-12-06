import { type ReactNode, useCallback, useEffect, useState } from "react";
import { Toast, broadcastThemePreview, useThemeSync } from "@/design-system";
import { type AppConfig, type ThemeMode, ipc } from "@/lib/ipc";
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
import { PresetsCenterView } from "./presets";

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

  // Sync store config into local fallback state whenever bootstrapped or updated.
  useEffect(() => {
    if (config) {
      setLocalConfig(config);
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
            onNavigateSettings={() => setActiveTab("settings")}
            onSaveVocab={onSaveVocab}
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
        reviewView={reviewView}
        settingsView={settingsView}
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
