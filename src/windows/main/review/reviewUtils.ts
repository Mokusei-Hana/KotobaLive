import { useCallback, useEffect, useRef, useState } from "react";
import type { BadgeTone } from "@/design-system";
import {
  type AnkiFieldMapping,
  type AudioClipData,
  type VocabState,
  ipc,
  parseAppError,
} from "@/lib/ipc";

export function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

export function formatSessionDateTime(timestampMs: number): string {
  if (!Number.isFinite(timestampMs) || timestampMs <= 0) return "--";
  const d = new Date(timestampMs);
  const now = new Date();
  const sameYear = d.getFullYear() === now.getFullYear();
  const yyyy = d.getFullYear();
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  const hh = String(d.getHours()).padStart(2, "0");
  const mi = String(d.getMinutes()).padStart(2, "0");
  return sameYear ? `${mm}-${dd} ${hh}:${mi}` : `${yyyy}-${mm}-${dd} ${hh}:${mi}`;
}

export function formatSessionDuration(
  startedAt: number,
  endedAt: number | null,
): string {
  if (!endedAt || !Number.isFinite(endedAt) || endedAt <= startedAt) {
    return "进行中";
  }
  const totalSec = Math.max(1, Math.round((endedAt - startedAt) / 1000));
  const hours = Math.floor(totalSec / 3600);
  const mins = Math.floor((totalSec % 3600) / 60);
  const secs = totalSec % 60;
  if (hours > 0) {
    return `${hours}h ${String(mins).padStart(2, "0")}m`;
  }
  if (mins > 0) {
    return `${mins}m ${String(secs).padStart(2, "0")}s`;
  }
  return `${secs}s`;
}

export function formatUtteranceTimestamp(
  timestampMs: number,
  sessionStartedAt?: number,
): string {
  if (!Number.isFinite(timestampMs) || timestampMs < 0) return "--:--";
  // Epoch timestamp (> 2001-09-09) vs relative offset
  if (timestampMs >= 1_000_000_000_000) {
    if (
      sessionStartedAt &&
      sessionStartedAt >= 1_000_000_000_000 &&
      timestampMs >= sessionStartedAt
    ) {
      return formatRelativeMs(timestampMs - sessionStartedAt);
    }
    const d = new Date(timestampMs);
    const hh = String(d.getHours()).padStart(2, "0");
    const mm = String(d.getMinutes()).padStart(2, "0");
    const ss = String(d.getSeconds()).padStart(2, "0");
    return `${hh}:${mm}:${ss}`;
  }
  return formatRelativeMs(timestampMs);
}

export function formatRelativeMs(ms: number): string {
  const totalSec = Math.max(0, Math.floor(ms / 1000));
  const hours = Math.floor(totalSec / 3600);
  const mins = Math.floor((totalSec % 3600) / 60);
  const secs = totalSec % 60;
  if (hours > 0) {
    return `${String(hours).padStart(2, "0")}:${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
  }
  return `${String(mins).padStart(2, "0")}:${String(secs).padStart(2, "0")}`;
}

export function formatSourceModeLabel(sourceMode: string): string {
  switch (sourceMode) {
    case "process_loopback":
    case "process":
      return "进程回环";
    case "system_device":
    case "system":
      return "整机回环";
    case "microphone":
      return "麦克风";
    default:
      return sourceMode || "音频捕获";
  }
}

export function formatAsrProviderLabel(provider: string): string {
  switch (provider) {
    case "local_whisper":
      return "本地 Whisper";
    case "deepgram":
      return "Deepgram";
    case "openai_compat":
    case "openai_compatible":
      return "OpenAI 兼容";
    default:
      return provider || "ASR";
  }
}

export function getVocabStateMeta(
  state: VocabState,
  stability?: number,
): { label: string; tone: BadgeTone } {
  if (state === "review" && typeof stability === "number" && stability >= 21) {
    return { label: "已掌握", tone: "live" };
  }
  switch (state) {
    case "new":
      return { label: "新词", tone: "accent" };
    case "learning":
      return { label: "学习中", tone: "warn" };
    case "review":
      return { label: "复习中", tone: "live" };
    case "relearning":
      return { label: "重学中", tone: "danger" };
  }
}

export function formatDueTimeLabel(dueAt: number): string {
  if (!Number.isFinite(dueAt) || dueAt <= 0) return "待安排";
  const now = Date.now();
  const diffMs = dueAt - now;
  if (diffMs <= 0) return "现在到期";
  const diffMins = Math.round(diffMs / 60_000);
  if (diffMins < 60) return `${Math.max(1, diffMins)} 分钟后`;
  const diffHours = Math.round(diffMins / 60);
  if (diffHours < 24) return `${diffHours} 小时后`;
  const diffDays = Math.round(diffHours / 24);
  if (diffDays < 30) return `${diffDays} 天后`;
  const diffMonths = Math.round(diffDays / 30);
  return `${diffMonths} 个月后`;
}

export interface HighlightSegment {
  text: string;
  highlighted: boolean;
}

export function splitHighlightSegments(
  text: string,
  query: string,
): HighlightSegment[] {
  const trimmed = query.trim();
  if (!trimmed || !text) {
    return [{ text, highlighted: false }];
  }

  const lowerText = text.toLowerCase();
  const lowerQuery = trimmed.toLowerCase();
  const segments: HighlightSegment[] = [];
  let cursor = 0;

  while (cursor < text.length) {
    const matchIdx = lowerText.indexOf(lowerQuery, cursor);
    if (matchIdx === -1) {
      segments.push({ text: text.slice(cursor), highlighted: false });
      break;
    }
    if (matchIdx > cursor) {
      segments.push({ text: text.slice(cursor, matchIdx), highlighted: false });
    }
    segments.push({
      text: text.slice(matchIdx, matchIdx + trimmed.length),
      highlighted: true,
    });
    cursor = matchIdx + trimmed.length;
  }

  return segments.length > 0 ? segments : [{ text, highlighted: false }];
}

export function sanitizeFileName(raw: string, fallback = "kotobalive_export"): string {
  const cleaned = raw
    .trim()
    .replace(/[<>:"/\\|?*\x00-\x1f]+/g, "_")
    .replace(/\s+/g, "_")
    .replace(/_+/g, "_")
    .replace(/^_|_$/g, "");
  return (cleaned || fallback).slice(0, 64);
}

export function buildDefaultExportPath(
  appDataDir: string | undefined,
  fileName: string,
): string {
  const base = appDataDir?.trim();
  if (!base) {
    return `exports/${fileName}`;
  }
  const sep = base.includes("\\") ? "\\" : "/";
  const trimmedBase = base.replace(/[\\/]+$/, "");
  return `${trimmedBase}${sep}exports${sep}${fileName}`;
}

export function formatDateStamp(ts = Date.now()): string {
  const d = new Date(ts);
  const yyyy = d.getFullYear();
  const mm = String(d.getMonth() + 1).padStart(2, "0");
  const dd = String(d.getDate()).padStart(2, "0");
  return `${yyyy}${mm}${dd}`;
}

export function parseTagsInput(raw: string): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const part of raw.split(/[\s,，;；]+/)) {
    const cleaned = part.trim();
    if (!cleaned) continue;
    const key = cleaned.toLowerCase();
    if (!seen.has(key)) {
      seen.add(key);
      out.push(cleaned);
    }
  }
  return out;
}

export interface StoredAnkiSettings {
  endpoint: string;
  deckName: string;
  modelName: string;
  fieldMapping: AnkiFieldMapping;
  extraTags: string;
  includeAudio: boolean;
  allowDuplicate: boolean;
}

const ANKI_STORAGE_KEY = "kotobalive.review.anki_connect.v1";

export const DEFAULT_ANKI_SETTINGS: StoredAnkiSettings = {
  endpoint: "http://127.0.0.1:8765",
  deckName: "",
  modelName: "",
  fieldMapping: {
    word: "Front",
    reading: null,
    pos: null,
    meaning: "Back",
    ai_note: null,
    example_sentence: null,
    example_translation: null,
    audio: null,
  },
  extraTags: "KotobaLive",
  includeAudio: true,
  allowDuplicate: false,
};

export function loadAnkiSettings(): StoredAnkiSettings {
  if (typeof window === "undefined") return DEFAULT_ANKI_SETTINGS;
  try {
    const raw = window.localStorage.getItem(ANKI_STORAGE_KEY);
    if (!raw) return DEFAULT_ANKI_SETTINGS;
    const parsed = JSON.parse(raw) as Partial<StoredAnkiSettings>;
    return {
      ...DEFAULT_ANKI_SETTINGS,
      ...parsed,
      fieldMapping: {
        ...DEFAULT_ANKI_SETTINGS.fieldMapping,
        ...(parsed.fieldMapping ?? {}),
      },
    };
  } catch {
    return DEFAULT_ANKI_SETTINGS;
  }
}

export function saveAnkiSettings(settings: StoredAnkiSettings): void {
  if (typeof window === "undefined") return;
  try {
    window.localStorage.setItem(ANKI_STORAGE_KEY, JSON.stringify(settings));
  } catch {
    // Ignore storage quota errors in restricted webviews.
  }
}

export function inferAnkiFieldMapping(
  fields: string[],
  current: AnkiFieldMapping,
): AnkiFieldMapping {
  const validSet = new Set(fields);
  const keepIfValid = (val?: string | null): string | null =>
    val && validSet.has(val) ? val : null;

  const pickByPattern = (patterns: RegExp[]): string | null => {
    for (const pat of patterns) {
      const found = fields.find((f) => pat.test(f));
      if (found) return found;
    }
    return null;
  };

  return {
    word:
      keepIfValid(current.word) ??
      pickByPattern([
        /^(word|expression|vocab|kanji|front|单词|词语|词汇)$/i,
        /(word|expression|front)/i,
      ]) ??
      fields[0] ??
      null,
    surface: keepIfValid(current.surface),
    reading:
      keepIfValid(current.reading) ??
      pickByPattern([/^(reading|furigana|kana|读音|假名)$/i, /(reading|kana)/i]),
    pos:
      keepIfValid(current.pos) ??
      pickByPattern([/^(pos|part_of_speech|词性)$/i]),
    meaning:
      keepIfValid(current.meaning) ??
      pickByPattern([
        /^(meaning|glossary|definition|back|释义|中文|意思)$/i,
        /(meaning|back|gloss)/i,
      ]) ??
      fields[1] ??
      null,
    ai_note:
      keepIfValid(current.ai_note) ??
      pickByPattern([/^(note|notes|ai_note|笔记|解析)$/i, /(note|explain)/i]),
    example_sentence:
      keepIfValid(current.example_sentence) ??
      pickByPattern([
        /^(sentence|example|example_sentence|例句|原句)$/i,
        /(sentence|example)/i,
      ]),
    example_translation:
      keepIfValid(current.example_translation) ??
      pickByPattern([
        /^(sentence_translation|translation|例句翻译|译文)$/i,
        /(translation|trans)/i,
      ]),
    audio:
      keepIfValid(current.audio) ??
      pickByPattern([/^(audio|sound|音频|原声|发音)$/i, /(audio|sound)/i]),
  };
}

export type AudioClipChannel = "history" | "vocab";

export interface AudioClipPlayer {
  /** Unique key formatted as `${channel}:${id}` when playing, or null. */
  playingKey: string | null;
  /** Loading key while decoding clip from backend. */
  loadingKey: string | null;
  isPlaying: (channel: AudioClipChannel, id: string) => boolean;
  isLoading: (channel: AudioClipChannel, id: string) => boolean;
  togglePlay: (channel: AudioClipChannel, id: string) => Promise<void>;
  stop: () => Promise<void>;
}

function base64ToBlob(base64: string, mimeType: string): Blob {
  const binary = window.atob(base64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i += 1) {
    bytes[i] = binary.charCodeAt(i);
  }
  return new Blob([bytes], { type: mimeType || "audio/wav" });
}

export function useAudioClipPlayer(
  onNotice: (status: string | null, error?: string | null) => void,
): AudioClipPlayer {
  const [playingKey, setPlayingKey] = useState<string | null>(null);
  const [loadingKey, setLoadingKey] = useState<string | null>(null);

  const audioElRef = useRef<HTMLAudioElement | null>(null);
  const objectUrlRef = useRef<string | null>(null);
  const nativeFallbackTimerRef = useRef<number | null>(null);
  const nativeChannelRef = useRef<AudioClipChannel | null>(null);
  const playSeqRef = useRef(0);

  const cleanupAudioElement = useCallback(() => {
    if (nativeFallbackTimerRef.current !== null) {
      window.clearTimeout(nativeFallbackTimerRef.current);
      nativeFallbackTimerRef.current = null;
    }
    const audio = audioElRef.current;
    if (audio) {
      audio.onended = null;
      audio.onerror = null;
      audio.pause();
      audio.src = "";
      audioElRef.current = null;
    }
    if (objectUrlRef.current) {
      URL.revokeObjectURL(objectUrlRef.current);
      objectUrlRef.current = null;
    }
  }, []);

  const stop = useCallback(async () => {
    playSeqRef.current += 1;
    cleanupAudioElement();
    const activeNative = nativeChannelRef.current;
    nativeChannelRef.current = null;
    setLoadingKey(null);
    setPlayingKey(null);

    if (activeNative && isTauriRuntime()) {
      try {
        if (activeNative === "history") {
          await ipc.historyStopAudioClip();
        } else {
          await ipc.vocabStopAudio();
        }
      } catch {
        // Ignore stop errors if playback already ended naturally.
      }
    }
  }, [cleanupAudioElement]);

  useEffect(() => {
    return () => {
      cleanupAudioElement();
      if (nativeChannelRef.current && isTauriRuntime()) {
        const ch = nativeChannelRef.current;
        nativeChannelRef.current = null;
        void (ch === "history"
          ? ipc.historyStopAudioClip()
          : ipc.vocabStopAudio()
        ).catch(() => {});
      }
    };
  }, [cleanupAudioElement]);

  const playViaNativeFallback = useCallback(
    async (
      channel: AudioClipChannel,
      id: string,
      key: string,
      seq: number,
      durationMs?: number,
    ) => {
      if (channel === "history") {
        await ipc.historyPlayAudioClip(id);
      } else {
        await ipc.vocabPlayAudio(id);
      }
      if (playSeqRef.current !== seq) return;
      nativeChannelRef.current = channel;
      setLoadingKey(null);
      setPlayingKey(key);
      const resetAfterMs = Math.max(1200, (durationMs || 4000) + 350);
      nativeFallbackTimerRef.current = window.setTimeout(() => {
        if (playSeqRef.current === seq) {
          nativeChannelRef.current = null;
          setPlayingKey(null);
        }
      }, resetAfterMs);
    },
    [],
  );

  const togglePlay = useCallback(
    async (channel: AudioClipChannel, id: string) => {
      const key = `${channel}:${id}`;
      if (playingKey === key || loadingKey === key) {
        await stop();
        return;
      }

      if (!isTauriRuntime()) {
        onNotice(null, "浏览器预览模式无法播放本地原生音频切片。");
        return;
      }

      await stop();
      const seq = ++playSeqRef.current;
      setLoadingKey(key);

      try {
        const clip: AudioClipData =
          channel === "history"
            ? await ipc.historyReadAudioClip(id)
            : await ipc.vocabReadAudio(id);

        if (playSeqRef.current !== seq) return;

        try {
          const blob = base64ToBlob(clip.wav_base64, clip.mime_type);
          const url = URL.createObjectURL(blob);
          const audio = new Audio(url);
          audioElRef.current = audio;
          objectUrlRef.current = url;

          audio.onended = () => {
            if (playSeqRef.current === seq) {
              cleanupAudioElement();
              setPlayingKey(null);
            }
          };
          audio.onerror = () => {
            if (playSeqRef.current === seq) {
              cleanupAudioElement();
              setPlayingKey(null);
            }
          };

          await audio.play();
          if (playSeqRef.current !== seq) {
            cleanupAudioElement();
            return;
          }
          setLoadingKey(null);
          setPlayingKey(key);
        } catch {
          // Fall back to Windows native PlaySoundW channel if WebView audio is blocked.
          cleanupAudioElement();
          await playViaNativeFallback(channel, id, key, seq, clip.duration_ms);
        }
      } catch (err) {
        if (playSeqRef.current !== seq) return;
        cleanupAudioElement();
        setLoadingKey(null);
        setPlayingKey(null);
        onNotice(null, `音频播放失败：${parseAppError(err).message}`);
      }
    },
    [
      cleanupAudioElement,
      loadingKey,
      onNotice,
      playViaNativeFallback,
      playingKey,
      stop,
    ],
  );

  const isPlaying = useCallback(
    (channel: AudioClipChannel, id: string) =>
      playingKey === `${channel}:${id}`,
    [playingKey],
  );

  const isLoading = useCallback(
    (channel: AudioClipChannel, id: string) =>
      loadingKey === `${channel}:${id}`,
    [loadingKey],
  );

  return {
    playingKey,
    loadingKey,
    isPlaying,
    isLoading,
    togglePlay,
    stop,
  };
}
