import { useCallback, useEffect, useRef, useState } from "react";
import {
  type ActiveBackendInfo,
  type AppConfig,
  type AsrConnectionStatusEvent,
  type AudioCaptureCapabilities,
  type AudioInputDevice,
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
const MAX_PENDING_TRANSLATIONS = 128;
const MAX_RETIRED_SESSIONS = 32;
export const DEFAULT_DEVICE_OPTION = "__default__";

const STAGE_RANK: Record<SubtitleEvent["stage"], number> = {
  partial: 0,
  final: 1,
  translated: 2,
};

function decodeBase64ToBlobUrl(base64: string, mimeType: string): string {
  const binary = window.atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  const blob = new Blob([bytes], { type: mimeType || "audio/wav" });
  return URL.createObjectURL(blob);
}

export function getProcessOptionKey(proc: {
  pid: number;
  window_hwnd?: number | null;
}): string {
  return proc.window_hwnd && proc.window_hwnd > 0
    ? `${proc.pid}:${proc.window_hwnd}`
    : String(proc.pid);
}

export function parseProcessOptionKey(
  value: string,
): { pid: number; windowHwnd: number | null } | null {
  if (!value) return null;
  const [pidPart, hwndPart] = value.split(":");
  const pid = Number.parseInt(pidPart ?? "", 10);
  if (!Number.isFinite(pid) || pid <= 0) {
    return null;
  }
  if (hwndPart !== undefined && hwndPart !== "") {
    const hwnd = Number.parseInt(hwndPart, 10);
    return {
      pid,
      windowHwnd: Number.isFinite(hwnd) && hwnd > 0 ? hwnd : null,
    };
  }
  return { pid, windowHwnd: null };
}

export interface FallbackDialogState {
  open: boolean;
  reason: string;
  notice: string;
}

export interface WorkbenchRuntimeOptions {
  config: AppConfig;
  configLoaded: boolean;
  persistConfig: (next: AppConfig) => Promise<void>;
  upsertScenePreset: (
    preset: ScenePreset,
    activate: boolean,
  ) => Promise<AppConfig>;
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
  sourceKind: AudioSourceKind;
  setSourceKind: (kind: AudioSourceKind) => void;
  pendingPresetAudioMode: AudioSourceKind | null;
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
  sessionUtteranceCount: number;
  clearSubtitles: () => void;
  playingUtteranceId: string | null;
  togglePlayAudioClip: (utteranceId: string) => Promise<void>;
  stopAudioPlayback: () => void;
  applyScenePreset: (preset: ScenePreset) => Promise<void>;
  syncActivatedScenePreset: (preset: ScenePreset) => Promise<void>;
}

function isTranslationDeltaEvent(
  payload: TranslationDeltaEvent | SubtitleEvent,
): payload is TranslationDeltaEvent {
  return "full_text" in payload && "is_done" in payload;
}

function applyDeltaToSubtitle(
  prev: SubtitleEvent,
  payload: TranslationDeltaEvent,
): SubtitleEvent {
  const nextTranslation = payload.full_text
    ? payload.full_text
    : prev.translation;
  const nextStage: SubtitleEvent["stage"] =
    payload.is_done && !payload.error && nextTranslation
      ? "translated"
      : prev.stage;
  return {
    ...prev,
    stage:
      STAGE_RANK[nextStage] >= STAGE_RANK[prev.stage] ? nextStage : prev.stage,
    translation: nextTranslation,
    translation_streaming: !payload.is_done && !payload.error,
  };
}

function upsertWorkbenchSubtitle(
  items: SubtitleEvent[],
  incoming: SubtitleEvent,
  pendingTranslations: Map<string, TranslationDeltaEvent>,
): SubtitleEvent[] {
  const existingIdx = items.findIndex(
    (item) => item.utterance_id === incoming.utterance_id,
  );
  const prev = existingIdx >= 0 ? items[existingIdx] : undefined;
  if (prev) {
    // Enforce monotonic stage progression (`partial` -> `final` -> `translated`) so late
    // partial events never overwrite finalized text/tokens or completed translations.
    const prevRank = STAGE_RANK[prev.stage];
    const incomingRank = STAGE_RANK[incoming.stage];
    let merged: SubtitleEvent;
    if (incomingRank < prevRank) {
      merged = {
        ...prev,
        translation: prev.translation ?? incoming.translation,
        has_audio_clip: prev.has_audio_clip || incoming.has_audio_clip,
      };
    } else {
      merged = {
        ...incoming,
        stage: incomingRank > prevRank ? incoming.stage : prev.stage,
        translation: incoming.translation ?? prev.translation,
        translation_streaming:
          incoming.translation !== null
            ? incoming.translation_streaming
            : prev.translation_streaming,
        has_audio_clip: incoming.has_audio_clip || prev.has_audio_clip,
      };
    }

    const pending = pendingTranslations.get(incoming.utterance_id);
    if (pending) {
      pendingTranslations.delete(incoming.utterance_id);
      merged = applyDeltaToSubtitle(merged, pending);
    }

    const next = items.slice();
    next[existingIdx] = merged;
    return next;
  }

  // Drop late-arriving evicted utterances whose timestamp predates the current 2000-item window.
  if (
    items.length >= MAX_WORKBENCH_UTTERANCES &&
    items[0] &&
    incoming.timestamp_ms < items[0].timestamp_ms
  ) {
    return items;
  }

  let toInsert = incoming;
  const pending = pendingTranslations.get(incoming.utterance_id);
  if (pending) {
    pendingTranslations.delete(incoming.utterance_id);
    toInsert = applyDeltaToSubtitle(toInsert, pending);
  }

  // Keep chronological order by `timestamp_ms` (fast O(1) append in the normal in-order case).
  const last = items[items.length - 1];
  let next: SubtitleEvent[];
  if (!last || toInsert.timestamp_ms >= last.timestamp_ms) {
    next = [...items, toInsert];
  } else {
    let insertIdx = items.length;
    while (insertIdx > 0 && items[insertIdx - 1]!.timestamp_ms > toInsert.timestamp_ms) {
      insertIdx -= 1;
    }
    next = items.slice();
    next.splice(insertIdx, 0, toInsert);
  }

  if (next.length > MAX_WORKBENCH_UTTERANCES) {
    return next.slice(next.length - MAX_WORKBENCH_UTTERANCES);
  }
  return next;
}

function applyWorkbenchTranslation(
  items: SubtitleEvent[],
  payload: TranslationDeltaEvent | SubtitleEvent,
  pendingTranslations: Map<string, TranslationDeltaEvent>,
): SubtitleEvent[] {
  if (!isTranslationDeltaEvent(payload)) {
    return upsertWorkbenchSubtitle(items, payload, pendingTranslations);
  }

  const existingIdx = items.findIndex(
    (item) => item.utterance_id === payload.utterance_id,
  );
  const prev = existingIdx >= 0 ? items[existingIdx] : undefined;
  if (!prev) {
    // Buffer early translation deltas that arrive slightly before `subtitle:update`.
    if (
      !pendingTranslations.has(payload.utterance_id) &&
      pendingTranslations.size >= MAX_PENDING_TRANSLATIONS
    ) {
      const oldestKey = pendingTranslations.keys().next().value;
      if (oldestKey !== undefined) {
        pendingTranslations.delete(oldestKey);
      }
    }
    pendingTranslations.set(payload.utterance_id, payload);
    return items;
  }

  const next = items.slice();
  next[existingIdx] = applyDeltaToSubtitle(prev, payload);
  return next;
}

export function useWorkbenchRuntime({
  config,
  configLoaded,
  upsertScenePreset,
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

  const [sourceKind, setSourceKind] =
    useState<AudioSourceKind>("process_loopback");
  const [pendingPresetAudioMode, setPendingPresetAudioMode] =
    useState<AudioSourceKind | null>(null);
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
  const [sessionUtteranceCount, setSessionUtteranceCount] = useState(0);
  const [playingUtteranceId, setPlayingUtteranceId] = useState<string | null>(
    null,
  );

  // Synchronous operation lock prevents double-click / hotkey re-entry before React re-renders.
  const captureOpLockRef = useRef(false);
  const statusEventSeqRef = useRef(0);
  const audioStatusRef = useRef(audioStatus);
  audioStatusRef.current = audioStatus;
  const configRef = useRef(config);
  configRef.current = config;
  const capabilitiesRef = useRef(capabilities);
  capabilitiesRef.current = capabilities;
  const sourceKindRef = useRef(sourceKind);
  sourceKindRef.current = sourceKind;
  const pendingPresetAudioModeRef = useRef<AudioSourceKind | null>(null);
  const selectedOutputIdRef = useRef(selectedOutputId);
  selectedOutputIdRef.current = selectedOutputId;
  const selectedInputIdRef = useRef(selectedInputId);
  selectedInputIdRef.current = selectedInputId;
  const selectedPidRef = useRef(selectedPid);
  selectedPidRef.current = selectedPid;

  // Session isolation & early translation buffering.
  const activeSessionIdRef = useRef<string | null>(null);
  const retiredSessionIdsRef = useRef<Set<string>>(new Set());
  const sessionUtteranceIdsRef = useRef<Set<string>>(new Set());
  const pendingTranslationsRef = useRef<Map<string, TranslationDeltaEvent>>(
    new Map(),
  );

  // Serialized scene preset application queue.
  const presetApplySeqRef = useRef(0);
  const presetApplyChainRef = useRef<Promise<void>>(Promise.resolve());

  // Observable WebAudio playback state (avoids fire-and-forget PlaySoundW mismatch).
  const playRequestSeqRef = useRef(0);
  const activeAudioElRef = useRef<HTMLAudioElement | null>(null);
  const activeAudioUrlRef = useRef<string | null>(null);

  const stopAudioPlayback = useCallback(() => {
    playRequestSeqRef.current += 1;
    const el = activeAudioElRef.current;
    if (el) {
      el.onended = null;
      el.onerror = null;
      el.pause();
      el.src = "";
      activeAudioElRef.current = null;
    }
    if (activeAudioUrlRef.current) {
      URL.revokeObjectURL(activeAudioUrlRef.current);
      activeAudioUrlRef.current = null;
    }
    setPlayingUtteranceId(null);
  }, []);

  const applyPendingPresetAudioModeIfIdle = useCallback(() => {
    const pending = pendingPresetAudioModeRef.current;
    if (pending && !audioStatusRef.current.running) {
      pendingPresetAudioModeRef.current = null;
      setPendingPresetAudioMode(null);
      setSourceKind(pending);
    }
  }, []);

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
          setSelectedPid((prev) => {
            if (prev && procs.some((p) => getProcessOptionKey(p) === prev)) {
              return prev;
            }
            const parsedPrev = parseProcessOptionKey(prev);
            if (parsedPrev) {
              const samePid = procs.find((p) => p.pid === parsedPrev.pid);
              if (samePid) {
                return getProcessOptionKey(samePid);
              }
            }
            return getProcessOptionKey(firstProc);
          });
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

  // Initial sync of preferred audio mode AFTER real config loads, unless a live capture is already active.
  const presetSyncedRef = useRef(false);
  const runtimeActiveModeLoadedRef = useRef(false);
  useEffect(() => {
    if (!configLoaded || presetSyncedRef.current) return;
    presetSyncedRef.current = true;
    if (runtimeActiveModeLoadedRef.current || audioStatusRef.current.active_mode) {
      return;
    }
    const activePreset = config.scene_presets.find(
      (p) => p.id === config.active_scene_preset_id,
    );
    const preferred = preferredAudioModeToSourceKind(
      activePreset?.preferred_audio_mode,
    );
    if (preferred) {
      setSourceKind(preferred);
    }
  }, [config.active_scene_preset_id, config.scene_presets, configLoaded]);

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
    const parsed = parseProcessOptionKey(selectedPidRef.current);
    if (!parsed) {
      return null;
    }
    return {
      mode: "process_loopback",
      pid: parsed.pid,
      window_hwnd: parsed.windowHwnd,
    };
  }, []);

  const rollbackCaptureOnAsrFailure = useCallback(
    async (asrErr: unknown, prefix: string) => {
      const parsedAsr = parseAppError(asrErr);
      let rollbackNote = "";
      try {
        const stoppedStatus = await ipc.audioStopCapture();
        statusEventSeqRef.current += 1;
        setAudioStatus(stoppedStatus);
      } catch (stopErr) {
        rollbackNote = `（停止音频回滚失败：${parseAppError(stopErr).message}）`;
      }
      onNotice(null, `${prefix}${parsedAsr.message}${rollbackNote}`);
    },
    [onNotice],
  );

  const startCapture = useCallback(async () => {
    if (captureOpLockRef.current) return;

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

    captureOpLockRef.current = true;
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
      const overrideProvider = activePreset?.asr_provider_override ?? null;
      try {
        const provider = await ipc.asrStart(overrideProvider);
        if (activePreset?.lock_click_through_on_start) {
          void setOverlayLocked(true);
        }
        onNotice(
          `实时字幕已启动（${provider}）· ${next.target_label ?? source.mode}`,
        );
      } catch (asrErr) {
        await rollbackCaptureOnAsrFailure(
          asrErr,
          "识别引擎启动失败，已自动停止音频捕获：",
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
      captureOpLockRef.current = false;
      setCaptureBusy(false);
    }
  }, [
    buildSelectedSource,
    onNotice,
    rollbackCaptureOnAsrFailure,
    setOverlayLocked,
  ]);

  const confirmDegradeToSystem = useCallback(async () => {
    setFallbackDialog((prev) => ({ ...prev, open: false }));
    if (captureOpLockRef.current || !isTauriRuntime()) return;

    captureOpLockRef.current = true;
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

      try {
        await ipc.asrStart(activePreset?.asr_provider_override ?? null);
        if (activePreset?.lock_click_through_on_start) {
          void setOverlayLocked(true);
        }
      } catch (asrErr) {
        await rollbackCaptureOnAsrFailure(
          asrErr,
          "识别引擎启动失败，已自动取消整机回环降级：",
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
      captureOpLockRef.current = false;
      setCaptureBusy(false);
    }
  }, [onNotice, rollbackCaptureOnAsrFailure, setOverlayLocked]);

  const stopCapture = useCallback(async () => {
    if (captureOpLockRef.current) return;
    if (!isTauriRuntime()) return;

    captureOpLockRef.current = true;
    setCaptureBusy(true);
    const seqBefore = statusEventSeqRef.current;
    try {
      let asrErrMsg: string | null = null;
      let audioErrMsg: string | null = null;
      let stoppedAudioStatus: AudioRuntimeStatus | null = null;

      try {
        await ipc.asrStop();
      } catch (err) {
        asrErrMsg = parseAppError(err).message;
      }

      try {
        stoppedAudioStatus = await ipc.audioStopCapture();
      } catch (err) {
        audioErrMsg = parseAppError(err).message;
      }

      if (stoppedAudioStatus && statusEventSeqRef.current === seqBefore) {
        setAudioStatus(stoppedAudioStatus);
      }
      if (!audioErrMsg) {
        audioStatusRef.current = stoppedAudioStatus ?? {
          ...audioStatusRef.current,
          running: false,
        };
        applyPendingPresetAudioModeIfIdle();
      }

      if (asrErrMsg && audioErrMsg) {
        onNotice(null, `停止失败：识别引擎（${asrErrMsg}）；音频采集（${audioErrMsg}）`);
      } else if (asrErrMsg) {
        onNotice(null, `音频采集已停止，但识别引擎停止异常：${asrErrMsg}`);
      } else if (audioErrMsg) {
        onNotice(null, `识别引擎已停止，但音频采集停止失败：${audioErrMsg}`);
      } else {
        onNotice("实时捕获与识别已停止");
      }
    } finally {
      captureOpLockRef.current = false;
      setCaptureBusy(false);
    }
  }, [applyPendingPresetAudioModeIfIdle, onNotice]);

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
    const registerListener = <T,>(
      subscribe: (cb: (payload: T) => void) => Promise<() => void>,
      cb: (payload: T) => void,
    ) =>
      subscribe((payload) => {
        if (!disposed) cb(payload);
      })
        .then((fn) => {
          if (disposed) {
            fn();
            return () => {};
          }
          return fn;
        })
        .catch(() => () => {});

    const unlistenStatus = registerListener(ipc.onAudioStatus, (next) => {
      statusEventSeqRef.current += 1;
      audioStatusRef.current = next;
      setAudioStatus(next);
      if (!next.running) {
        applyPendingPresetAudioModeIfIdle();
      }
    });

    const unlistenAsrConn = registerListener(ipc.onAsrConnectionStatus, (ev) => {
      setAsrConnection(ev);
    });

    const unlistenAsrBackend = registerListener(ipc.onAsrBackendStatus, (info) => {
      setAsrBackend(info);
    });

    const unlistenSubtitle = registerListener(ipc.onSubtitleUpdate, (ev) => {
      const incomingSession = ev.session_id?.trim() || "";
      if (incomingSession) {
        if (retiredSessionIdsRef.current.has(incomingSession)) {
          // Drop late events belonging to an already-retired previous session.
          return;
        }
        if (
          activeSessionIdRef.current !== null &&
          activeSessionIdRef.current !== incomingSession
        ) {
          // New capture session started: retire old session and reset live view cleanly.
          retiredSessionIdsRef.current.add(activeSessionIdRef.current);
          if (retiredSessionIdsRef.current.size > MAX_RETIRED_SESSIONS) {
            const oldest = retiredSessionIdsRef.current.values().next().value;
            if (oldest !== undefined) {
              retiredSessionIdsRef.current.delete(oldest);
            }
          }
          activeSessionIdRef.current = incomingSession;
          sessionUtteranceIdsRef.current.clear();
          pendingTranslationsRef.current.clear();
          sessionUtteranceIdsRef.current.add(ev.utterance_id);
          setSessionUtteranceCount(1);
          setSubtitles([ev]);
          return;
        }
        if (activeSessionIdRef.current === null) {
          activeSessionIdRef.current = incomingSession;
        }
      }

      if (!sessionUtteranceIdsRef.current.has(ev.utterance_id)) {
        sessionUtteranceIdsRef.current.add(ev.utterance_id);
        setSessionUtteranceCount(sessionUtteranceIdsRef.current.size);
      }
      setSubtitles((prev) =>
        upsertWorkbenchSubtitle(prev, ev, pendingTranslationsRef.current),
      );
    });

    const unlistenTranslation = registerListener(
      ipc.onSubtitleTranslation,
      (ev) => {
        if (
          !isTranslationDeltaEvent(ev) &&
          ev.session_id &&
          retiredSessionIdsRef.current.has(ev.session_id)
        ) {
          return;
        }
        setSubtitles((prev) =>
          applyWorkbenchTranslation(prev, ev, pendingTranslationsRef.current),
        );
      },
    );

    const unlistenShortcutToggle = ipc
      .onShortcutToggleCapture(() => {
        if (!disposed) {
          void toggleCapture();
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

    const unlistenTrayStart = ipc
      .onTrayStartCapture(() => {
        if (!disposed && !audioStatusRef.current.running) {
          void startCapture();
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

    const unlistenTrayPreset = registerListener(
      ipc.onTrayScenePresetApplied,
      (presetId) => {
        const preset = configRef.current.scene_presets.find(
          (p) => p.id === presetId,
        );
        const preferred = preferredAudioModeToSourceKind(
          preset?.preferred_audio_mode,
        );
        if (preferred) {
          if (audioStatusRef.current.running) {
            pendingPresetAudioModeRef.current = preferred;
            setPendingPresetAudioMode(preferred);
          } else {
            pendingPresetAudioModeRef.current = null;
            setPendingPresetAudioMode(null);
            setSourceKind(preferred);
          }
        } else {
          pendingPresetAudioModeRef.current = null;
          setPendingPresetAudioMode(null);
        }
        void refreshGlossaryProfiles();
        if (preset) {
          onNotice(`已通过托盘切换至「${preset.name}」场景预设`);
        }
      },
    );

    const seqBeforeInitial = statusEventSeqRef.current;
    void ipc
      .audioGetStatus()
      .then((initial) => {
        if (!disposed && statusEventSeqRef.current === seqBeforeInitial) {
          audioStatusRef.current = initial;
          setAudioStatus(initial);
          if (initial.active_mode) {
            runtimeActiveModeLoadedRef.current = true;
            setSourceKind(initial.active_mode.mode);
            if (initial.active_mode.mode === "process_loopback") {
              setSelectedPid(
                getProcessOptionKey({
                  pid: initial.active_mode.pid,
                  window_hwnd: initial.active_mode.window_hwnd ?? null,
                }),
              );
            }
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
      stopAudioPlayback();
      void unlistenStatus.then((fn) => fn());
      void unlistenAsrConn.then((fn) => fn());
      void unlistenAsrBackend.then((fn) => fn());
      void unlistenSubtitle.then((fn) => fn());
      void unlistenTranslation.then((fn) => fn());
      void unlistenShortcutToggle.then((fn) => fn());
      void unlistenTrayStart.then((fn) => fn());
      void unlistenTrayPreset.then((fn) => fn());
    };
  }, [
    applyPendingPresetAudioModeIfIdle,
    onNotice,
    refreshGlossaryProfiles,
    refreshInventory,
    startCapture,
    stopAudioPlayback,
    toggleCapture,
  ]);

  const clearSubtitles = useCallback(() => {
    stopAudioPlayback();
    sessionUtteranceIdsRef.current.clear();
    pendingTranslationsRef.current.clear();
    setSessionUtteranceCount(0);
    setSubtitles([]);
  }, [stopAudioPlayback]);

  const togglePlayAudioClip = useCallback(
    async (utteranceId: string) => {
      if (!isTauriRuntime()) {
        onNotice("浏览器预览模式不支持音频切片回放");
        return;
      }
      if (playingUtteranceId === utteranceId) {
        stopAudioPlayback();
        return;
      }

      stopAudioPlayback();
      const reqSeq = ++playRequestSeqRef.current;
      setPlayingUtteranceId(utteranceId);

      try {
        const clip = await ipc.historyReadAudioClip(utteranceId);
        if (reqSeq !== playRequestSeqRef.current) {
          return;
        }
        const url = decodeBase64ToBlobUrl(clip.wav_base64, clip.mime_type);
        const audio = new Audio(url);
        activeAudioUrlRef.current = url;
        activeAudioElRef.current = audio;

        audio.onended = () => {
          if (reqSeq === playRequestSeqRef.current) {
            stopAudioPlayback();
          }
        };
        audio.onerror = () => {
          if (reqSeq === playRequestSeqRef.current) {
            stopAudioPlayback();
            onNotice(null, "原声切片播放出错");
          }
        };

        await audio.play();
      } catch (err) {
        if (reqSeq === playRequestSeqRef.current) {
          stopAudioPlayback();
          const parsed = parseAppError(err);
          onNotice(null, parsed.message || "原声切片回放失败");
        }
      }
    },
    [onNotice, playingUtteranceId, stopAudioPlayback],
  );

  const runPresetSideEffects = useCallback(
    async (preset: ScenePreset, seq: number, notifySuccess: boolean) => {
      const preferred = preferredAudioModeToSourceKind(
        preset.preferred_audio_mode,
      );
      if (preferred) {
        if (audioStatusRef.current.running) {
          pendingPresetAudioModeRef.current = preferred;
          setPendingPresetAudioMode(preferred);
        } else {
          pendingPresetAudioModeRef.current = null;
          setPendingPresetAudioMode(null);
          setSourceKind(preferred);
        }
      } else {
        pendingPresetAudioModeRef.current = null;
        setPendingPresetAudioMode(null);
      }

      if (isTauriRuntime()) {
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

      if (notifySuccess && seq === presetApplySeqRef.current) {
        onNotice(`已切换至「${preset.name}」场景预设`);
      }
    },
    [onNotice, refreshGlossaryProfiles],
  );

  const applyScenePreset = useCallback(
    async (preset: ScenePreset) => {
      const seq = ++presetApplySeqRef.current;

      const task = presetApplyChainRef.current
        .catch(() => {})
        .then(async () => {
          if (seq !== presetApplySeqRef.current) {
            return;
          }

          await upsertScenePreset(preset, true);

          if (seq !== presetApplySeqRef.current) {
            return;
          }

          await runPresetSideEffects(preset, seq, true);
        });

      presetApplyChainRef.current = task.catch(() => {});
      await task;
    },
    [runPresetSideEffects, upsertScenePreset],
  );

  // Syncs audio mode and active glossary for a preset already activated atomically by backend
  // (e.g. `onboarding_complete`) without calling `scene_preset_upsert` or mutating the template.
  const syncActivatedScenePreset = useCallback(
    async (preset: ScenePreset) => {
      const seq = ++presetApplySeqRef.current;

      const task = presetApplyChainRef.current
        .catch(() => {})
        .then(async () => {
          if (seq !== presetApplySeqRef.current) {
            return;
          }
          await runPresetSideEffects(preset, seq, false);
        });

      presetApplyChainRef.current = task.catch(() => {});
      await task;
    },
    [runPresetSideEffects],
  );

  const closeFallbackDialog = useCallback(() => {
    setFallbackDialog((prev) => ({ ...prev, open: false }));
  }, []);

  const setSourceKindWithRefresh = useCallback(
    (kind: AudioSourceKind) => {
      if (audioStatusRef.current.running) {
        onNotice("捕获运行中，请先停止捕获后再切换音频源");
        return;
      }
      pendingPresetAudioModeRef.current = null;
      setPendingPresetAudioMode(null);
      setSourceKind(kind);
      if (kind === "process_loopback" && isTauriRuntime()) {
        void refreshInventory();
      }
    },
    [onNotice, refreshInventory],
  );

  return {
    capabilities,
    outputDevices,
    inputDevices,
    processes,
    audioStatus,
    sourceKind,
    setSourceKind: setSourceKindWithRefresh,
    pendingPresetAudioMode,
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
    sessionUtteranceCount,
    clearSubtitles,
    playingUtteranceId,
    togglePlayAudioClip,
    stopAudioPlayback,
    applyScenePreset,
    syncActivatedScenePreset,
  };
}
