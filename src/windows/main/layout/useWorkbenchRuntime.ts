import { useCallback, useEffect, useRef, useState } from "react";
import {
  type ActiveBackendInfo,
  type AppConfig,
  type AsrConnectionStatusEvent,
  type AudioCaptureCapabilities,
  type AudioInputDevice,
  type AudioLevelEvent,
  type AudioOutputDevice,
  type AudioProcessSession,
  type AudioRuntimeStatus,
  type AudioSourceMode,
  type ScenePreset,
  type SubtitleEvent,
  type TranslationDeltaEvent,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import {
  type AudioSourceKind,
  isTauriRuntime,
  preferredAudioModeToSourceKind,
} from "./types";

const MAX_WORKBENCH_UTTERANCES = 2000;
export const DEFAULT_DEVICE_OPTION = "__default__";

export interface FallbackDialogState {
  open: boolean;
  reason: string;
  notice: string;
}

export interface WorkbenchRuntimeOptions {
  config: AppConfig;
  persistConfig: (next: AppConfig) => Promise<void>;
  refreshGlossaryProfiles: (preferredProfileId?: string | null) => Promise<void>;
  setOverlayLocked: (locked: boolean) => Promise<void>;
  onNotice: (status: string | null, error?: string | null) => void;
}

export interface WorkbenchRuntime {
  capabilities: AudioCaptureCapabilities | null;
  outputDevices: AudioOutputDevice[];
  inputDevices: AudioInputDevice[];
  processes: AudioProcessSession[];
  audioStatus: AudioRuntimeStatus;
  audioLevel: AudioLevelEvent;
  sourceKind: AudioSourceKind;
  setSourceKind: (kind: AudioSourceKind) => void;
  selectedOutputId: string;
  setSelectedOutputId: (id: string) => void;
  selectedInputId: string;
  setSelectedInputId: (id: string) => void;
  selectedPid: string;
  setSelectedPid: (pid: string) => void;
  refreshingInventory: boolean;
  refreshInventory: () => Promise<void>;
  captureBusy: boolean;
  startCapture: () => Promise<void>;
  stopCapture: () => Promise<void>;
  toggleCapture: () => Promise<void>;
  fallbackDialog: FallbackDialogState;
  closeFallbackDialog: () => void;
  confirmDegradeToSystem: () => Promise<void>;
  asrConnection: AsrConnectionStatusEvent | null;
  asrBackend: ActiveBackendInfo | null;
  subtitles: SubtitleEvent[];
  clearSubtitles: () => void;
  playingUtteranceId: string | null;
  togglePlayAudioClip: (utteranceId: string) => Promise<void>;
  applyScenePreset: (
    preset: ScenePreset,
    configBase?: AppConfig,
  ) => Promise<void>;
}

function isTranslationDeltaEvent(
  payload: TranslationDeltaEvent | SubtitleEvent,
): payload is TranslationDeltaEvent {
  return "full_text" in payload && "is_done" in payload;
}

function upsertWorkbenchSubtitle(
  items: SubtitleEvent[],
  incoming: SubtitleEvent,
): SubtitleEvent[] {
  const existingIdx = items.findIndex(
    (item) => item.utterance_id === incoming.utterance_id,
  );
  const prev = existingIdx >= 0 ? items[existingIdx] : undefined;
  if (prev) {
    const merged: SubtitleEvent = {
      ...incoming,
      translation: incoming.translation ?? prev.translation,
      translation_streaming:
        incoming.translation !== null
          ? incoming.translation_streaming
          : prev.translation_streaming,
      has_audio_clip: incoming.has_audio_clip || prev.has_audio_clip,
    };
    const next = items.slice();
    next[existingIdx] = merged;
    return next;
  }

  const next = [...items, incoming];
  if (next.length > MAX_WORKBENCH_UTTERANCES) {
    return next.slice(next.length - MAX_WORKBENCH_UTTERANCES);
  }
  return next;
}

function applyWorkbenchTranslation(
  items: SubtitleEvent[],
  payload: TranslationDeltaEvent | SubtitleEvent,
): SubtitleEvent[] {
  if (!isTranslationDeltaEvent(payload)) {
    return upsertWorkbenchSubtitle(items, payload);
  }

  const existingIdx = items.findIndex(
    (item) => item.utterance_id === payload.utterance_id,
  );
  const prev = existingIdx >= 0 ? items[existingIdx] : undefined;
  if (!prev) {
    return items;
  }
  const nextTranslation = payload.full_text
    ? payload.full_text
    : prev.translation;
  const nextStage =
    payload.is_done && !payload.error && nextTranslation
      ? "translated"
      : prev.stage;

  const next = items.slice();
  next[existingIdx] = {
    ...prev,
    stage: nextStage,
    translation: nextTranslation,
    translation_streaming: !payload.is_done && !payload.error,
  };
  return next;
}

export function useWorkbenchRuntime({
  config,
  persistConfig,
  refreshGlossaryProfiles,
  setOverlayLocked,
  onNotice,
}: WorkbenchRuntimeOptions): WorkbenchRuntime {
  const [capabilities, setCapabilities] =
    useState<AudioCaptureCapabilities | null>(null);
  const [outputDevices, setOutputDevices] = useState<AudioOutputDevice[]>([]);
  const [inputDevices, setInputDevices] = useState<AudioInputDevice[]>([]);
  const [processes, setProcesses] = useState<AudioProcessSession[]>([]);
  const [audioStatus, setAudioStatus] = useState<AudioRuntimeStatus>({
    running: false,
    active_mode: null,
    degraded_from_process: false,
    target_label: null,
    rms_level: 0,
  });
  const [audioLevel, setAudioLevel] = useState<AudioLevelEvent>({
    rms: 0,
    peak: 0,
  });

  const [sourceKind, setSourceKind] =
    useState<AudioSourceKind>("process_loopback");
  const [selectedOutputId, setSelectedOutputId] = useState(
    DEFAULT_DEVICE_OPTION,
  );
  const [selectedInputId, setSelectedInputId] = useState(DEFAULT_DEVICE_OPTION);
  const [selectedPid, setSelectedPid] = useState("");
  const [refreshingInventory, setRefreshingInventory] = useState(false);
  const [captureBusy, setCaptureBusy] = useState(false);

  const [fallbackDialog, setFallbackDialog] = useState<FallbackDialogState>({
    open: false,
    reason: "",
    notice: "",
  });

  const [asrConnection, setAsrConnection] =
    useState<AsrConnectionStatusEvent | null>(null);
  const [asrBackend, setAsrBackend] = useState<ActiveBackendInfo | null>(null);
  const [subtitles, setSubtitles] = useState<SubtitleEvent[]>([]);
  const [playingUtteranceId, setPlayingUtteranceId] = useState<string | null>(
    null,
  );

  // Monotonic sequence prevents stale invoke responses from clobbering fresher events.
  const statusEventSeqRef = useRef(0);
  const audioStatusRef = useRef(audioStatus);
  audioStatusRef.current = audioStatus;
  const captureBusyRef = useRef(captureBusy);
  captureBusyRef.current = captureBusy;
  const configRef = useRef(config);
  configRef.current = config;
  const capabilitiesRef = useRef(capabilities);
  capabilitiesRef.current = capabilities;
  const sourceKindRef = useRef(sourceKind);
  sourceKindRef.current = sourceKind;
  const selectedOutputIdRef = useRef(selectedOutputId);
  selectedOutputIdRef.current = selectedOutputId;
  const selectedInputIdRef = useRef(selectedInputId);
  selectedInputIdRef.current = selectedInputId;
  const selectedPidRef = useRef(selectedPid);
  selectedPidRef.current = selectedPid;

  const refreshInventory = useCallback(async () => {
    if (!isTauriRuntime()) {
      return;
    }
    setRefreshingInventory(true);
    try {
      const [capsRes, outputsRes, inputsRes, procsRes] =
        await Promise.allSettled([
          ipc.audioGetCapabilities(),
          ipc.audioListDevices(),
          ipc.audioListInputDevices(),
          ipc.audioListProcesses(),
        ]);

      const errors: string[] = [];
      if (capsRes.status === "fulfilled") {
        setCapabilities(capsRes.value);
      } else {
        errors.push(parseAppError(capsRes.reason).message);
      }
      if (outputsRes.status === "fulfilled") {
        setOutputDevices(outputsRes.value);
      } else {
        errors.push(parseAppError(outputsRes.reason).message);
      }
      if (inputsRes.status === "fulfilled") {
        setInputDevices(inputsRes.value);
      } else {
        errors.push(parseAppError(inputsRes.reason).message);
      }
      if (procsRes.status === "fulfilled") {
        const procs = procsRes.value;
        setProcesses(procs);
        const firstProc = procs[0];
        if (firstProc) {
          setSelectedPid((prev) =>
            prev && procs.some((p) => String(p.pid) === prev)
              ? prev
              : String(firstProc.pid),
          );
        } else {
          setSelectedPid("");
        }
      } else {
        errors.push(parseAppError(procsRes.reason).message);
      }

      if (errors.length > 0) {
        onNotice(null, errors[0] ?? "刷新音频设备列表失败");
      }
    } finally {
      setRefreshingInventory(false);
    }
  }, [onNotice]);

  // Initial sync of preferred audio mode from active scene preset on boot
  const presetSyncedRef = useRef(false);
  useEffect(() => {
    if (presetSyncedRef.current) return;
    const activePreset = config.scene_presets.find(
      (p) => p.id === config.active_scene_preset_id,
    );
    const preferred = preferredAudioModeToSourceKind(
      activePreset?.preferred_audio_mode,
    );
    if (preferred) {
      setSourceKind(preferred);
    }
    presetSyncedRef.current = true;
  }, [config.active_scene_preset_id, config.scene_presets]);

  const buildSelectedSource = useCallback((): AudioSourceMode | null => {
    const kind = sourceKindRef.current;
    if (kind === "system_device") {
      const id = selectedOutputIdRef.current;
      return {
        mode: "system_device",
        device_id: id === DEFAULT_DEVICE_OPTION ? null : id,
      };
    }
    if (kind === "microphone") {
      const id = selectedInputIdRef.current;
      return {
        mode: "microphone",
        device_id: id === DEFAULT_DEVICE_OPTION ? null : id,
      };
    }
    const pid = Number.parseInt(selectedPidRef.current, 10);
    if (!Number.isFinite(pid) || pid <= 0) {
      return null;
    }
    return { mode: "process_loopback", pid };
  }, []);

  const startCapture = useCallback(async () => {
    if (captureBusyRef.current) return;

    if (!isTauriRuntime()) {
      onNotice("浏览器预览模式无法调用原生 WASAPI 音频捕获");
      return;
    }

    const caps = capabilitiesRef.current;
    if (
      sourceKindRef.current === "process_loopback" &&
      caps &&
      !caps.supports_process_loopback
    ) {
      setFallbackDialog({
        open: true,
        reason: `当前 Windows 版本（Build ${caps.os_build}）不支持单应用进程音频回环（需 Windows 10 Build 20348 及以上）。`,
        notice:
          caps.fallback_notice ??
          "确认后将切换为「整机系统音频回环」，捕获范围将扩展为所选输出设备的全部系统音频（含浏览器、播放器与系统提示音）。",
      });
      return;
    }

    const source = buildSelectedSource();
    if (!source) {
      onNotice(null, "请先选择一个可捕获的应用进程，或切换至整机音频 / 麦克风");
      return;
    }

    setCaptureBusy(true);
    const seqBefore = statusEventSeqRef.current;
    try {
      const next = await ipc.audioStartCapture(source, false);
      if (statusEventSeqRef.current === seqBefore) {
        setAudioStatus(next);
      }

      const activePreset = configRef.current.scene_presets.find(
        (p) => p.id === configRef.current.active_scene_preset_id,
      );
      if (activePreset?.lock_click_through_on_start) {
        void setOverlayLocked(true);
      }

      const overrideProvider = activePreset?.asr_provider_override ?? null;
      try {
        const provider = await ipc.asrStart(overrideProvider);
        onNotice(
          `实时字幕已启动（${provider}）· ${next.target_label ?? source.mode}`,
        );
      } catch (asrErr) {
        const parsedAsr = parseAppError(asrErr);
        onNotice(
          null,
          `音频捕获已启动，但识别引擎未就绪：${parsedAsr.message}`,
        );
      }
    } catch (err) {
      const parsed = parseAppError(err);
      if (
        parsed.code === "PROCESS_LOOPBACK_UNSUPPORTED" ||
        parsed.code === "PROCESS_LOOPBACK_FAILED"
      ) {
        setFallbackDialog({
          open: true,
          reason: parsed.message,
          notice:
            parsed.fallback_notice ??
            "确认后将降级为「整机系统音频回环」，捕获范围将扩展为所选输出设备的全部系统音频。",
        });
      } else {
        onNotice(null, parsed.message);
      }
    } finally {
      setCaptureBusy(false);
    }
  }, [buildSelectedSource, onNotice, setOverlayLocked]);

  const confirmDegradeToSystem = useCallback(async () => {
    setFallbackDialog((prev) => ({ ...prev, open: false }));
    if (!isTauriRuntime()) return;

    setCaptureBusy(true);
    const seqBefore = statusEventSeqRef.current;
    try {
      const id = selectedOutputIdRef.current;
      const source: AudioSourceMode = {
        mode: "system_device",
        device_id: id === DEFAULT_DEVICE_OPTION ? null : id,
      };
      const next = await ipc.audioStartCapture(source, true);
      setSourceKind("system_device");
      if (statusEventSeqRef.current === seqBefore) {
        setAudioStatus(next);
      }

      const activePreset = configRef.current.scene_presets.find(
        (p) => p.id === configRef.current.active_scene_preset_id,
      );
      if (activePreset?.lock_click_through_on_start) {
        void setOverlayLocked(true);
      }

      try {
        await ipc.asrStart(activePreset?.asr_provider_override ?? null);
      } catch (asrErr) {
        const parsedAsr = parseAppError(asrErr);
        onNotice(
          null,
          `已降级至整机回环，但识别引擎未就绪：${parsedAsr.message}`,
        );
        return;
      }

      onNotice(
        `已按确认降级至整机系统回环 · ${next.target_label ?? "默认输出设备"}`,
      );
    } catch (err) {
      const parsed = parseAppError(err);
      onNotice(null, parsed.message);
    } finally {
      setCaptureBusy(false);
    }
  }, [onNotice, setOverlayLocked]);

  const stopCapture = useCallback(async () => {
    if (captureBusyRef.current) return;
    if (!isTauriRuntime()) return;

    setCaptureBusy(true);
    const seqBefore = statusEventSeqRef.current;
    try {
      await ipc.asrStop().catch(() => {});
      const next = await ipc.audioStopCapture();
      if (statusEventSeqRef.current === seqBefore) {
        setAudioStatus(next);
      }
      setAudioLevel({ rms: 0, peak: 0 });
      onNotice("实时捕获与识别已停止");
    } catch (err) {
      const parsed = parseAppError(err);
      onNotice(null, parsed.message);
    } finally {
      setCaptureBusy(false);
    }
  }, [onNotice]);

  const toggleCapture = useCallback(async () => {
    if (audioStatusRef.current.running) {
      await stopCapture();
    } else {
      await startCapture();
    }
  }, [startCapture, stopCapture]);

  useEffect(() => {
    void refreshInventory();
    if (!isTauriRuntime()) {
      return;
    }

    let disposed = false;

    const unlistenLevel = ipc
      .onAudioLevel((ev) => {
        if (!disposed) setAudioLevel(ev);
      })
      .catch(() => () => {});

    const unlistenStatus = ipc
      .onAudioStatus((next) => {
        if (disposed) return;
        statusEventSeqRef.current += 1;
        setAudioStatus(next);
        if (!next.running) {
          setAudioLevel({ rms: 0, peak: 0 });
        }
      })
      .catch(() => () => {});

    const unlistenAsrConn = ipc
      .onAsrConnectionStatus((ev) => {
        if (!disposed) setAsrConnection(ev);
      })
      .catch(() => () => {});

    const unlistenAsrBackend = ipc
      .onAsrBackendStatus((info) => {
        if (!disposed) setAsrBackend(info);
      })
      .catch(() => () => {});

    const unlistenSubtitle = ipc
      .onSubtitleUpdate((ev) => {
        if (!disposed) {
          setSubtitles((prev) => upsertWorkbenchSubtitle(prev, ev));
        }
      })
      .catch(() => () => {});

    const unlistenTranslation = ipc
      .onSubtitleTranslation((ev) => {
        if (!disposed) {
          setSubtitles((prev) => applyWorkbenchTranslation(prev, ev));
        }
      })
      .catch(() => () => {});

    const unlistenShortcutToggle = ipc
      .onShortcutToggleCapture(() => {
        if (!disposed) {
          void toggleCapture();
        }
      })
      .catch(() => () => {});

    const unlistenTrayPreset = ipc
      .onTrayScenePresetApplied((presetId) => {
        if (disposed) return;
        const preset = configRef.current.scene_presets.find(
          (p) => p.id === presetId,
        );
        const preferred = preferredAudioModeToSourceKind(
          preset?.preferred_audio_mode,
        );
        if (preferred && !audioStatusRef.current.running) {
          setSourceKind(preferred);
        }
        void refreshGlossaryProfiles();
        if (preset) {
          onNotice(`已通过托盘切换至「${preset.name}」场景预设`);
        }
      })
      .catch(() => () => {});

    const seqBeforeInitial = statusEventSeqRef.current;
    void ipc
      .audioGetStatus()
      .then((initial) => {
        if (!disposed && statusEventSeqRef.current === seqBeforeInitial) {
          setAudioStatus(initial);
          if (initial.active_mode) {
            setSourceKind(initial.active_mode.mode);
          }
        }
      })
      .catch(() => {});

    void ipc
      .asrGetBackendInfo()
      .then((info) => {
        if (!disposed) setAsrBackend(info);
      })
      .catch(() => {});

    return () => {
      disposed = true;
      void unlistenLevel.then((fn) => fn());
      void unlistenStatus.then((fn) => fn());
      void unlistenAsrConn.then((fn) => fn());
      void unlistenAsrBackend.then((fn) => fn());
      void unlistenSubtitle.then((fn) => fn());
      void unlistenTranslation.then((fn) => fn());
      void unlistenShortcutToggle.then((fn) => fn());
      void unlistenTrayPreset.then((fn) => fn());
    };
  }, [onNotice, refreshGlossaryProfiles, refreshInventory, toggleCapture]);

  const clearSubtitles = useCallback(() => {
    setSubtitles([]);
  }, []);

  const togglePlayAudioClip = useCallback(
    async (utteranceId: string) => {
      if (!isTauriRuntime()) {
        onNotice("浏览器预览模式不支持音频切片回放");
        return;
      }
      try {
        if (playingUtteranceId === utteranceId) {
          await ipc.historyStopAudioClip();
          setPlayingUtteranceId(null);
          return;
        }
        setPlayingUtteranceId(utteranceId);
        await ipc.historyPlayAudioClip(utteranceId);
        // Playback command returns once clip finishes or starts; clear indicator after short guard if finished
        setPlayingUtteranceId((current) =>
          current === utteranceId ? null : current,
        );
      } catch (err) {
        setPlayingUtteranceId(null);
        const parsed = parseAppError(err);
        onNotice(null, parsed.message || "原声切片回放失败");
      }
    },
    [onNotice, playingUtteranceId],
  );

  const applyScenePreset = useCallback(
    async (preset: ScenePreset, configBase?: AppConfig) => {
      const base = configBase ?? configRef.current;
      const existingPresets = base.scene_presets.some((p) => p.id === preset.id)
        ? base.scene_presets.map((p) => (p.id === preset.id ? preset : p))
        : [...base.scene_presets, preset];

      const nextConfig: AppConfig = {
        ...base,
        active_scene_preset_id: preset.id,
        scene_presets: existingPresets,
        translation: {
          ...base.translation,
          enabled: preset.translation_enabled,
        },
        overlay: {
          ...base.overlay,
          display_mode: preset.display_mode,
          show_furigana: preset.show_furigana,
          opacity: preset.overlay_opacity,
          max_lines: preset.overlay_max_lines,
          font_size: preset.overlay_font_size,
          click_through_locked: preset.lock_click_through_on_start,
        },
      };

      await persistConfig(nextConfig);

      const preferred = preferredAudioModeToSourceKind(
        preset.preferred_audio_mode,
      );
      if (preferred && !audioStatusRef.current.running) {
        setSourceKind(preferred);
      }

      if (isTauriRuntime()) {
        try {
          await setOverlayLocked(preset.lock_click_through_on_start);
        } catch {
          // Overlay lock sync errors are surfaced via store notice.
        }
        try {
          await ipc.glossarySetActiveProfile(
            preset.glossary_profile_id ?? null,
          );
          await refreshGlossaryProfiles();
        } catch (err) {
          const parsed = parseAppError(err);
          onNotice(null, `场景已切换，但术语表联动失败：${parsed.message}`);
          return;
        }
      }

      onNotice(`已切换至「${preset.name}」场景预设`);
    },
    [onNotice, persistConfig, refreshGlossaryProfiles, setOverlayLocked],
  );

  const closeFallbackDialog = useCallback(() => {
    setFallbackDialog((prev) => ({ ...prev, open: false }));
  }, []);

  const setSourceKindWithRefresh = useCallback(
    (kind: AudioSourceKind) => {
      setSourceKind(kind);
      if (kind === "process_loopback" && isTauriRuntime()) {
        void refreshInventory();
      }
    },
    [refreshInventory],
  );

  return {
    capabilities,
    outputDevices,
    inputDevices,
    processes,
    audioStatus,
    audioLevel,
    sourceKind,
    setSourceKind: setSourceKindWithRefresh,
    selectedOutputId,
    setSelectedOutputId,
    selectedInputId,
    setSelectedInputId,
    selectedPid,
    setSelectedPid,
    refreshingInventory,
    refreshInventory,
    captureBusy,
    startCapture,
    stopCapture,
    toggleCapture,
    fallbackDialog,
    closeFallbackDialog,
    confirmDegradeToSystem,
    asrConnection,
    asrBackend,
    subtitles,
    clearSubtitles,
    playingUtteranceId,
    togglePlayAudioClip,
    applyScenePreset,
  };
}
