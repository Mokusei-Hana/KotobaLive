import {
  type CSSProperties,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  AlertCircle,
  BookOpen,
  Bookmark,
  BookmarkCheck,
  ChevronDown,
  Loader2,
  RotateCcw,
  Settings2,
  Sparkles,
  Square,
  X,
} from "lucide-react";
import {
  Button,
  Collapsible,
  IconButton,
  ScrollArea,
} from "@/design-system";
import {
  type DictLookupEntry,
  type LogicalRect,
  type SubtitleToken,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import {
  type AnchorRectLike,
  type PopoverPlacement,
  computeWordLookupLayout,
} from "./wordLookupPosition";

export interface WordLookupSentenceContext {
  utteranceId: string;
  textJa: string;
  translation?: string | null;
  sessionId?: string;
  timestampMs?: number;
  hasAudioClip?: boolean;
  tokenIndex?: number;
}

export interface WordLookupSavePayload {
  token: SubtitleToken;
  sentenceContext: WordLookupSentenceContext;
  primaryMeaning: string;
  entries: DictLookupEntry[];
  aiExplanation?: string | null;
}

export interface WordLookupPopoverProps {
  /** Whether the popover is visible. Defaults to `Boolean(token && anchorRect)`. */
  open?: boolean;
  /** Bounding rect of the clicked word in viewport coordinates. */
  anchorRect: AnchorRectLike | null;
  /** Active Japanese token being inspected. */
  token: SubtitleToken | null;
  /** Sentence context for AI context explanation and vocabulary saving. */
  sentenceContext: WordLookupSentenceContext | null;
  /** Host environment: transparent overlay window or main workbench window. */
  mode: "overlay" | "workbench";
  /** Preferred side relative to the anchor word. Defaults to `"top"`. */
  preferredPlacement?: PopoverPlacement;
  /** Explicit placement override (e.g. when overlay window has already expanded in one direction). */
  forcedPlacement?: PopoverPlacement | null;
  /** Optional vertical height cap in CSS pixels. */
  maxHeight?: number;
  /** Close handler (close button, Esc, click outside). */
  onClose: () => void;
  /** Reports interactive DOM rects for T07 overlay click-through hit testing. */
  onRectsChange?: (rects: LogicalRect[]) => void;
  /** Save / toggle vocabulary callback (wired in T12; graceful fallback when omitted). */
  onSaveVocab?: (
    payload: WordLookupSavePayload,
  ) => void | boolean | Promise<void | boolean>;
  /** Controlled saved state for the current token. */
  isSavedVocab?: boolean;
  /** Optional callback to open dictionary import settings when local lookup misses. */
  onOpenDictionarySettings?: () => void;
  /** Return true for targets that should not trigger click-outside close (e.g. clicking another word). */
  shouldIgnoreOutsideClick?: (target: EventTarget | null) => boolean;
  className?: string;
}

interface DictionaryGroup {
  dictionaryId: string;
  dictionaryTitle: string;
  entries: DictLookupEntry[];
}

type AiExplainStatus = "idle" | "streaming" | "done" | "cancelled" | "error";

const DEFAULT_POPOVER_WIDTH = 356;
const DEFAULT_MAX_HEIGHT_OVERLAY = 368;
const DEFAULT_MAX_HEIGHT_WORKBENCH = 420;
const EDGE_PADDING = 10;
const ANCHOR_GAP = 8;

function isTauriRuntime(): boolean {
  return typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;
}

function groupEntriesByDictionary(entries: DictLookupEntry[]): DictionaryGroup[] {
  const groups: DictionaryGroup[] = [];
  const indexMap = new Map<string, number>();

  for (const entry of entries) {
    const existingIdx = indexMap.get(entry.dictionary_id);
    if (existingIdx !== undefined) {
      groups[existingIdx]?.entries.push(entry);
    } else {
      indexMap.set(entry.dictionary_id, groups.length);
      groups.push({
        dictionaryId: entry.dictionary_id,
        dictionaryTitle: entry.dictionary_title || "本地词典",
        entries: [entry],
      });
    }
  }
  return groups;
}

function summarizePrimaryMeaning(entries: DictLookupEntry[]): string {
  for (const entry of entries) {
    for (const gloss of entry.glosses) {
      const cleaned = gloss.trim();
      if (cleaned) return cleaned;
    }
  }
  return "";
}

function toLogicalRect(rect: DOMRect): LogicalRect | null {
  if (rect.width <= 0 || rect.height <= 0) return null;
  return {
    x: Math.round(rect.left * 10) / 10,
    y: Math.round(rect.top * 10) / 10,
    width: Math.round(rect.width * 10) / 10,
    height: Math.round(rect.height * 10) / 10,
  };
}

function buildBridgeRect(
  popoverRect: LogicalRect,
  anchorRect: AnchorRectLike,
): LogicalRect | null {
  const gapTop = Math.min(popoverRect.y + popoverRect.height, anchorRect.bottom);
  const gapBottom = Math.max(popoverRect.y, anchorRect.top);
  if (gapBottom <= gapTop || gapBottom - gapTop > 36) {
    return null;
  }

  const overlapLeft = Math.max(popoverRect.x, anchorRect.left - 8);
  const overlapRight = Math.min(
    popoverRect.x + popoverRect.width,
    anchorRect.right + 8,
  );
  const bridgeLeft =
    overlapRight > overlapLeft ? overlapLeft : Math.max(popoverRect.x, anchorRect.left);
  const bridgeWidth = Math.max(
    44,
    overlapRight > overlapLeft ? overlapRight - overlapLeft : anchorRect.width + 16,
  );

  return {
    x: Math.round(bridgeLeft * 10) / 10,
    y: Math.round((gapTop - 2) * 10) / 10,
    width: Math.round(Math.min(popoverRect.width, bridgeWidth) * 10) / 10,
    height: Math.round((gapBottom - gapTop + 4) * 10) / 10,
  };
}

function getPosBadgeClass(pos: string): string {
  if (pos.includes("動")) {
    return "border-sky-500/25 bg-sky-500/12 text-sky-700 dark:border-sky-400/30 dark:bg-sky-400/15 dark:text-sky-300";
  }
  if (pos.includes("名")) {
    return "border-emerald-500/25 bg-emerald-500/12 text-emerald-700 dark:border-emerald-400/30 dark:bg-emerald-400/15 dark:text-emerald-300";
  }
  if (pos.includes("形容")) {
    return "border-amber-500/25 bg-amber-500/12 text-amber-700 dark:border-amber-400/30 dark:bg-amber-400/15 dark:text-amber-300";
  }
  return "border-violet-500/25 bg-violet-500/12 text-violet-700 dark:border-violet-400/30 dark:bg-violet-400/15 dark:text-violet-300";
}

function getDictTagClass(tag: string): string {
  const lower = tag.toLowerCase();
  if (lower.startsWith("v") || lower.includes("動")) {
    return "border-sky-500/25 bg-sky-500/10 text-sky-700 dark:border-sky-400/25 dark:bg-sky-400/14 dark:text-sky-300";
  }
  if (lower.startsWith("n") || lower.includes("名")) {
    return "border-emerald-500/25 bg-emerald-500/10 text-emerald-700 dark:border-emerald-400/25 dark:bg-emerald-400/14 dark:text-emerald-300";
  }
  if (lower.startsWith("adj") || lower.includes("形")) {
    return "border-amber-500/25 bg-amber-500/10 text-amber-700 dark:border-amber-400/25 dark:bg-amber-400/14 dark:text-amber-300";
  }
  return "border-indigo-500/25 bg-indigo-500/10 text-indigo-700 dark:border-indigo-400/25 dark:bg-indigo-400/14 dark:text-indigo-300";
}

export function WordLookupPopover({
  open,
  anchorRect,
  token,
  sentenceContext,
  mode,
  preferredPlacement = "top",
  forcedPlacement = null,
  maxHeight,
  onClose,
  onRectsChange,
  onSaveVocab,
  isSavedVocab,
  onOpenDictionarySettings,
  shouldIgnoreOutsideClick,
  className = "",
}: WordLookupPopoverProps) {
  const isVisible = (open ?? true) && token !== null && anchorRect !== null;

  const popoverRef = useRef<HTMLDivElement | null>(null);
  const restoreFocusElRef = useRef<HTMLElement | null>(null);
  const lookupSeqRef = useRef(0);
  const explainSeqRef = useRef(0);
  const activeExplainIdRef = useRef<string | null>(null);
  const activeExplainStatusRef = useRef<AiExplainStatus>("idle");
  const explainListenerReadyRef = useRef<Promise<boolean> | null>(null);
  const explainListenerErrorRef = useRef<string | null>(null);
  const vocabVersionRef = useRef<Map<string, number>>(new Map());
  const savingKeysRef = useRef<Set<string>>(new Set());
  const feedbackTimerRef = useRef<number | null>(null);
  const lastTokenKeyRef = useRef<string | null>(null);

  const [lookupLoading, setLookupLoading] = useState(false);
  const [lookupError, setLookupError] = useState<string | null>(null);
  const [lookupResult, setLookupResult] = useState<{
    tokenKey: string | null;
    entries: DictLookupEntry[];
  }>({ tokenKey: null, entries: [] });
  const [activeDictId, setActiveDictId] = useState<string>("all");
  const [collapsedDictIds, setCollapsedDictIds] = useState<string[]>([]);

  const [aiOpen, setAiOpen] = useState(false);
  const [aiStatus, setAiStatus] = useState<AiExplainStatus>("idle");
  const [aiText, setAiText] = useState("");
  const [aiError, setAiError] = useState<string | null>(null);

  const [savingKeys, setSavingKeys] = useState<Record<string, boolean>>({});
  const [localSavedKeys, setLocalSavedKeys] = useState<Record<string, boolean>>({});
  const [actionNotice, setActionNotice] = useState<string | null>(null);

  const [viewport, setViewport] = useState<{ width: number; height: number }>(() =>
    typeof window !== "undefined"
      ? { width: window.innerWidth, height: window.innerHeight }
      : { width: 820, height: 520 },
  );
  const [measuredHeight, setMeasuredHeight] = useState<number>(280);

  const tokenKey = useMemo(() => {
    if (!token) return null;
    return [
      sentenceContext?.utteranceId ?? "",
      sentenceContext?.tokenIndex ?? "",
      token.surface,
      token.lemma,
      token.reading,
    ].join("::");
  }, [sentenceContext?.tokenIndex, sentenceContext?.utteranceId, token]);

  const headword = token ? token.lemma.trim() || token.surface : "";
  const surface = token?.surface.trim() ?? "";
  const reading = token?.reading.trim() ?? "";
  const showInflectionNote =
    Boolean(surface && headword) && surface !== headword;
  const showReading = Boolean(reading) && reading !== headword;

  const savedKey = token ? `${headword}::${reading}` : "";
  const isSaved = isSavedVocab ?? Boolean(savedKey && localSavedKeys[savedKey]);
  const isSavingCurrent = Boolean(savedKey && savingKeys[savedKey]);
  const isCurrentLookupPending =
    Boolean(tokenKey) && (lookupLoading || lookupResult.tokenKey !== tokenKey);
  const entries = useMemo(
    () => (tokenKey && lookupResult.tokenKey === tokenKey ? lookupResult.entries : []),
    [lookupResult.entries, lookupResult.tokenKey, tokenKey],
  );

  const bumpVocabVersion = useCallback((key: string): number => {
    const next = (vocabVersionRef.current.get(key) ?? 0) + 1;
    vocabVersionRef.current.set(key, next);
    return next;
  }, []);

  const showTransientNotice = useCallback(
    (message: string, targetTokenKey?: string | null) => {
      if (
        targetTokenKey !== undefined &&
        lastTokenKeyRef.current !== targetTokenKey
      ) {
        return;
      }
      setActionNotice(message);
      if (feedbackTimerRef.current !== null) {
        window.clearTimeout(feedbackTimerRef.current);
      }
      feedbackTimerRef.current = window.setTimeout(() => {
        setActionNotice(null);
        feedbackTimerRef.current = null;
      }, 2600);
    },
    [],
  );

  const closeWithFocusRestore = useCallback(() => {
    const focusInsidePopover = Boolean(
      popoverRef.current &&
        document.activeElement &&
        popoverRef.current.contains(document.activeElement),
    );
    const targetToRestore = focusInsidePopover
      ? restoreFocusElRef.current
      : null;
    restoreFocusElRef.current = null;
    onClose();
    if (targetToRestore) {
      queueMicrotask(() => {
        if (targetToRestore.isConnected) {
          targetToRestore.focus({ preventScroll: true });
        }
      });
    }
  }, [onClose]);

  const cancelActiveExplain = useCallback((markCancelled: boolean) => {
    const reqId = activeExplainIdRef.current;
    const wasStreaming = activeExplainStatusRef.current === "streaming";
    activeExplainIdRef.current = null;

    if (reqId && wasStreaming && isTauriRuntime()) {
      void ipc.dictAiExplainCancel(reqId).catch(() => {});
    }
    if (markCancelled && wasStreaming) {
      activeExplainStatusRef.current = "cancelled";
      setAiStatus("cancelled");
    } else if (!markCancelled) {
      activeExplainStatusRef.current = "idle";
    }
  }, []);

  // Subscribe to AI context explanation stream deltas once while mounted.
  useEffect(() => {
    if (!isTauriRuntime()) {
      explainListenerReadyRef.current = null;
      explainListenerErrorRef.current = null;
      return;
    }
    let disposed = false;
    let unlistenFn: (() => void) | null = null;
    explainListenerErrorRef.current = null;

    const readyPromise = ipc
      .onDictAiExplainDelta((event) => {
        if (disposed) return;
        if (!activeExplainIdRef.current || event.request_id !== activeExplainIdRef.current) {
          return;
        }

        if (event.full_text) {
          setAiText(event.full_text);
        } else if (event.delta) {
          setAiText((prev) => prev + event.delta);
        }

        if (event.error) {
          activeExplainIdRef.current = null;
          activeExplainStatusRef.current = "error";
          setAiError(event.error);
          setAiStatus("error");
          return;
        }

        if (event.is_done) {
          activeExplainIdRef.current = null;
          if (activeExplainStatusRef.current === "streaming") {
            activeExplainStatusRef.current = "done";
            setAiStatus("done");
          }
        }
      })
      .then((fn) => {
        if (disposed) {
          fn();
          return false;
        }
        unlistenFn = fn;
        return true;
      })
      .catch((err) => {
        if (!disposed) {
          explainListenerErrorRef.current =
            parseAppError(err).message || "无法订阅 AI 语境解析事件流";
        }
        return false;
      });

    explainListenerReadyRef.current = readyPromise;

    return () => {
      disposed = true;
      explainListenerReadyRef.current = null;
      if (unlistenFn) {
        unlistenFn();
      }
    };
  }, []);

  // Cancel any in-flight AI stream, timer, and reported rects when unmounting.
  useEffect(() => {
    return () => {
      cancelActiveExplain(false);
      onRectsChange?.([]);
      if (feedbackTimerRef.current !== null) {
        window.clearTimeout(feedbackTimerRef.current);
      }
    };
  }, [cancelActiveExplain, onRectsChange]);

  const runLookup = useCallback((target: SubtitleToken, targetTokenKey: string) => {
    const seq = ++lookupSeqRef.current;
    setLookupLoading(true);
    setLookupError(null);
    setLookupResult({ tokenKey: targetTokenKey, entries: [] });
    setActiveDictId("all");
    setCollapsedDictIds([]);

    if (!isTauriRuntime()) {
      setLookupResult({ tokenKey: targetTokenKey, entries: [] });
      setLookupLoading(false);
      return;
    }

    const lemma = target.lemma.trim() || target.surface;
    const readingArg = target.reading.trim() || null;

    void ipc
      .dictLookup(target.surface, lemma, readingArg)
      .then((res) => {
        if (lookupSeqRef.current !== seq) return;
        setLookupResult({ tokenKey: targetTokenKey, entries: res.entries ?? [] });
        setLookupLoading(false);
      })
      .catch((err) => {
        if (lookupSeqRef.current !== seq) return;
        const parsed = parseAppError(err);
        setLookupResult({ tokenKey: targetTokenKey, entries: [] });
        setLookupError(parsed.message || "本地词典查询失败");
        setLookupLoading(false);
      });
  }, []);

  // Handle visibility changes and seamless word switching without flicker.
  useEffect(() => {
    if (!isVisible || !token || !tokenKey) {
      if (lastTokenKeyRef.current !== null) {
        cancelActiveExplain(false);
        lastTokenKeyRef.current = null;
      }
      lookupSeqRef.current += 1;
      setLookupLoading(false);
      setLookupError(null);
      setLookupResult({ tokenKey: null, entries: [] });
      setAiOpen(false);
      setAiStatus("idle");
      setAiText("");
      setAiError(null);
      setActionNotice(null);
      return;
    }

    if (lastTokenKeyRef.current !== tokenKey) {
      // Cancel previous word's in-flight AI stream immediately.
      cancelActiveExplain(false);
      lastTokenKeyRef.current = tokenKey;

      setAiOpen(false);
      setAiStatus("idle");
      setAiText("");
      setAiError(null);
      setActionNotice(null);

      runLookup(token, tokenKey);
    }
  }, [cancelActiveExplain, isVisible, runLookup, token, tokenKey]);

  // Query T12 vocabulary store to highlight already-saved words when not externally controlled.
  useEffect(() => {
    if (!isVisible || !headword || !savedKey || isSavedVocab !== undefined || !isTauriRuntime()) {
      return;
    }
    let cancelled = false;
    const versionAtStart = vocabVersionRef.current.get(savedKey) ?? 0;
    void ipc
      .vocabExists(headword)
      .then((existing) => {
        if (
          cancelled ||
          (vocabVersionRef.current.get(savedKey) ?? 0) !== versionAtStart
        ) {
          return;
        }
        setLocalSavedKeys((prev) => ({
          ...prev,
          [savedKey]: Boolean(existing),
        }));
      })
      .catch(() => {});
    return () => {
      cancelled = true;
    };
  }, [headword, isSavedVocab, isVisible, savedKey]);

  const startAiExplain = useCallback(async () => {
    if (!token) return;
    setAiOpen(true);

    const sentenceJa =
      sentenceContext?.textJa?.trim() || token.surface || token.lemma;
    if (!sentenceJa) {
      setAiError("缺少所在原句语境，无法发起 AI 解析。");
      activeExplainStatusRef.current = "error";
      setAiStatus("error");
      return;
    }

    if (!isTauriRuntime()) {
      setAiError("当前为非桌面预览环境，无法调用本地/云端 AI 语境解析服务。");
      activeExplainStatusRef.current = "error";
      setAiStatus("error");
      return;
    }

    // Cancel any existing stream before starting a fresh one.
    cancelActiveExplain(false);

    const reqId =
      typeof crypto !== "undefined" && typeof crypto.randomUUID === "function"
        ? `explain-${mode}-${crypto.randomUUID()}`
        : `explain-${mode}-${Date.now()}-${++explainSeqRef.current}-${Math.random().toString(36).slice(2, 8)}`;
    activeExplainIdRef.current = reqId;
    activeExplainStatusRef.current = "streaming";
    setAiText("");
    setAiError(null);
    setAiStatus("streaming");

    const listenerReady = await (explainListenerReadyRef.current ??
      Promise.resolve(false));
    if (activeExplainIdRef.current !== reqId) {
      return;
    }
    if (!listenerReady) {
      activeExplainIdRef.current = null;
      activeExplainStatusRef.current = "error";
      setAiError(
        explainListenerErrorRef.current || "AI 解析事件监听未就绪，请重试。",
      );
      setAiStatus("error");
      return;
    }

    try {
      await ipc.dictAiExplainStream({
        request_id: reqId,
        surface: token.surface,
        lemma: token.lemma.trim() || token.surface,
        reading: token.reading.trim(),
        sentence_ja: sentenceJa,
        sentence_translation: sentenceContext?.translation ?? null,
      });
    } catch (err) {
      if (activeExplainIdRef.current !== reqId) return;
      const parsed = parseAppError(err);
      activeExplainIdRef.current = null;
      activeExplainStatusRef.current = "error";
      setAiError(parsed.message || "AI 语境解析启动失败，请检查模型配置。");
      setAiStatus("error");
    }
  }, [cancelActiveExplain, mode, sentenceContext, token]);

  const handleToggleAiExplain = useCallback(() => {
    if (!aiOpen) {
      setAiOpen(true);
      if (aiStatus === "idle" && !aiText) {
        void startAiExplain();
      }
      return;
    }
    setAiOpen(false);
  }, [aiOpen, aiStatus, aiText, startAiExplain]);

  const handleSaveVocab = useCallback(async () => {
    if (
      !token ||
      !tokenKey ||
      !savedKey ||
      isCurrentLookupPending ||
      savingKeysRef.current.has(savedKey)
    ) {
      return;
    }

    const currentTokenKey = tokenKey;
    const currentSavedKey = savedKey;
    const currentEntries = entries;
    const context: WordLookupSentenceContext = sentenceContext ?? {
      utteranceId: "",
      textJa: token.surface,
      translation: null,
    };

    if (!onSaveVocab) {
      if (!isTauriRuntime()) {
        bumpVocabVersion(currentSavedKey);
        setLocalSavedKeys((prev) => {
          const nextSaved = !prev[currentSavedKey];
          showTransientNotice(
            nextSaved ? "已标记（预览模式）" : "已取消标记",
            currentTokenKey,
          );
          return { ...prev, [currentSavedKey]: nextSaved };
        });
        return;
      }

      const wasSaved = Boolean(isSaved);
      bumpVocabVersion(currentSavedKey);
      savingKeysRef.current.add(currentSavedKey);
      setSavingKeys((prev) => ({ ...prev, [currentSavedKey]: true }));
      try {
        await ipc.vocabAdd({
          lemma: headword,
          surface: surface || headword,
          reading,
          pos: token.pos,
          meaning_summary: summarizePrimaryMeaning(currentEntries),
          ai_note: aiText.trim() || null,
          example_sentence_ja: context.textJa,
          example_translation: context.translation ?? null,
          source_utterance_id: context.utteranceId || null,
          duplicate_strategy: "update_existing",
        });
        bumpVocabVersion(currentSavedKey);
        setLocalSavedKeys((prev) => ({ ...prev, [currentSavedKey]: true }));
        showTransientNotice(
          wasSaved ? "已更新生词本例句与释义" : "已收藏至生词本",
          currentTokenKey,
        );
      } catch (err) {
        const parsed = parseAppError(err);
        showTransientNotice(
          parsed.message || "收藏生词失败",
          currentTokenKey,
        );
      } finally {
        savingKeysRef.current.delete(currentSavedKey);
        setSavingKeys((prev) => {
          const next = { ...prev };
          delete next[currentSavedKey];
          return next;
        });
      }
      return;
    }

    bumpVocabVersion(currentSavedKey);
    savingKeysRef.current.add(currentSavedKey);
    setSavingKeys((prev) => ({ ...prev, [currentSavedKey]: true }));
    try {
      const result = await onSaveVocab({
        token,
        sentenceContext: context,
        primaryMeaning: summarizePrimaryMeaning(currentEntries),
        entries: currentEntries,
        aiExplanation: aiText.trim() || null,
      });
      bumpVocabVersion(currentSavedKey);
      if (typeof result === "boolean") {
        setLocalSavedKeys((prev) => ({ ...prev, [currentSavedKey]: result }));
        showTransientNotice(
          result ? "已收藏至生词本" : "已从生词本移除",
          currentTokenKey,
        );
      } else {
        setLocalSavedKeys((prev) => ({ ...prev, [currentSavedKey]: true }));
        showTransientNotice(
          isSaved ? "已更新生词本状态" : "已收藏至生词本",
          currentTokenKey,
        );
      }
    } catch (err) {
      const parsed = parseAppError(err);
      showTransientNotice(parsed.message || "收藏生词失败", currentTokenKey);
    } finally {
      savingKeysRef.current.delete(currentSavedKey);
      setSavingKeys((prev) => {
        const next = { ...prev };
        delete next[currentSavedKey];
        return next;
      });
    }
  }, [
    aiText,
    bumpVocabVersion,
    entries,
    headword,
    isCurrentLookupPending,
    isSaved,
    onSaveVocab,
    reading,
    savedKey,
    sentenceContext,
    showTransientNotice,
    surface,
    token,
    tokenKey,
  ]);

  // Track viewport size for responsive collision clamping.
  useEffect(() => {
    if (!isVisible) return;
    const syncViewport = () => {
      setViewport({ width: window.innerWidth, height: window.innerHeight });
    };
    syncViewport();
    window.addEventListener("resize", syncViewport);
    return () => window.removeEventListener("resize", syncViewport);
  }, [isVisible]);

  // Esc key & outside click handling.
  useEffect(() => {
    if (!isVisible) return;

    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        event.stopPropagation();
        closeWithFocusRestore();
      }
    };

    const handleMouseDown = (event: MouseEvent) => {
      const target = event.target as Node | null;
      if (target && popoverRef.current?.contains(target)) {
        return;
      }
      if (shouldIgnoreOutsideClick?.(event.target)) {
        return;
      }
      onClose();
    };

    document.addEventListener("keydown", handleKeyDown, true);
    document.addEventListener("mousedown", handleMouseDown, true);
    return () => {
      document.removeEventListener("keydown", handleKeyDown, true);
      document.removeEventListener("mousedown", handleMouseDown, true);
    };
  }, [closeWithFocusRestore, isVisible, onClose, shouldIgnoreOutsideClick]);

  // Capture triggering element before moving focus into popover so Esc/close restores it.
  useEffect(() => {
    if (!isVisible) return;
    const active = document.activeElement;
    if (
      active instanceof HTMLElement &&
      popoverRef.current &&
      !popoverRef.current.contains(active)
    ) {
      restoreFocusElRef.current = active;
    }
    if (popoverRef.current) {
      popoverRef.current.focus({ preventScroll: true });
    }
  }, [isVisible, tokenKey]);

  const effectiveMaxHeightCap =
    maxHeight ??
    (mode === "overlay"
      ? DEFAULT_MAX_HEIGHT_OVERLAY
      : DEFAULT_MAX_HEIGHT_WORKBENCH);

  const layout = useMemo(() => {
    if (!anchorRect) return null;
    return computeWordLookupLayout({
      anchorRect,
      viewportWidth: viewport.width,
      viewportHeight: viewport.height,
      popoverWidth: DEFAULT_POPOVER_WIDTH,
      popoverHeight: measuredHeight,
      preferredPlacement,
      forcedPlacement,
      edgePadding: EDGE_PADDING,
      gap: ANCHOR_GAP,
      maxHeightCap: effectiveMaxHeightCap,
    });
  }, [
    anchorRect,
    effectiveMaxHeightCap,
    forcedPlacement,
    measuredHeight,
    preferredPlacement,
    viewport.height,
    viewport.width,
  ]);

  // Observe popover dimensions and report interactive rectangles to host (T07 overlay).
  useLayoutEffect(() => {
    if (!isVisible) {
      onRectsChange?.([]);
      return;
    }

    const reportRects = () => {
      const el = popoverRef.current;
      if (!el) {
        onRectsChange?.([]);
        return;
      }
      const domRect = el.getBoundingClientRect();
      if (domRect.height > 0 && Math.abs(domRect.height - measuredHeight) > 1) {
        setMeasuredHeight(Math.round(domRect.height));
      }

      if (!onRectsChange) return;
      const logical = toLogicalRect(domRect);
      if (!logical) {
        onRectsChange([]);
        return;
      }
      const rects: LogicalRect[] = [logical];
      if (mode === "overlay" && anchorRect) {
        const bridge = buildBridgeRect(logical, anchorRect);
        if (bridge) rects.push(bridge);
      }
      onRectsChange(rects);
    };

    const rafId = window.requestAnimationFrame(reportRects);
    const observer = new ResizeObserver(() => {
      reportRects();
    });
    if (popoverRef.current) {
      observer.observe(popoverRef.current);
    }
    window.addEventListener("resize", reportRects);

    return () => {
      window.cancelAnimationFrame(rafId);
      observer.disconnect();
      window.removeEventListener("resize", reportRects);
    };
  }, [
    aiOpen,
    aiStatus,
    anchorRect,
    entries.length,
    isVisible,
    layout?.left,
    layout?.placement,
    layout?.top,
    measuredHeight,
    mode,
    onRectsChange,
  ]);

  const dictionaryGroups = useMemo(
    () => groupEntriesByDictionary(entries),
    [entries],
  );

  const visibleGroups = useMemo(() => {
    if (activeDictId === "all") return dictionaryGroups;
    return dictionaryGroups.filter((g) => g.dictionaryId === activeDictId);
  }, [activeDictId, dictionaryGroups]);

  const toggleGroupCollapsed = useCallback((dictId: string) => {
    setCollapsedDictIds((prev) =>
      prev.includes(dictId)
        ? prev.filter((id) => id !== dictId)
        : [...prev, dictId],
    );
  }, []);

  if (!isVisible || !token || !anchorRect || !layout) {
    return null;
  }

  // Pin bottom edge when placed above the word so expanding AI content grows upward
  // without ever shifting down onto the clicked word; pin top edge when placed below.
  const spaceAbove = Math.max(0, anchorRect.top - ANCHOR_GAP - EDGE_PADDING);
  const spaceBelow = Math.max(
    0,
    viewport.height - anchorRect.bottom - ANCHOR_GAP - EDGE_PADDING,
  );
  const positionStyle: CSSProperties =
    layout.placement === "top" && spaceAbove > 0
      ? {
          left: `${layout.left}px`,
          bottom: `${Math.max(
            EDGE_PADDING,
            Math.round(viewport.height - (anchorRect.top - ANCHOR_GAP)),
          )}px`,
          width: `${layout.width}px`,
          maxHeight: `${layout.maxHeight}px`,
        }
      : layout.placement === "bottom" && spaceBelow > 0
        ? {
            left: `${layout.left}px`,
            top: `${Math.max(
              EDGE_PADDING,
              Math.round(anchorRect.bottom + ANCHOR_GAP),
            )}px`,
            width: `${layout.width}px`,
            maxHeight: `${layout.maxHeight}px`,
          }
        : {
            left: `${layout.left}px`,
            top: `${layout.top}px`,
            width: `${layout.width}px`,
            maxHeight: `${layout.maxHeight}px`,
          };

  return (
    <div
      ref={popoverRef}
      role="dialog"
      aria-modal="false"
      aria-label={`查词：${headword}`}
      tabIndex={-1}
      style={positionStyle}
      onMouseDown={(event) => event.stopPropagation()}
      onWheel={(event) => event.stopPropagation()}
      className={`kl-pop-in fixed z-50 flex flex-col ${
        layout.maxHeight < 170 ? "overflow-y-auto" : "overflow-hidden"
      } rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] text-[var(--text-primary)] shadow-[var(--shadow-popover)] outline-none focus-visible:ring-2 focus-visible:ring-[var(--accent-ring)] ${className}`}
    >
      {/* Header: lemma, reading, inflection note, POS micro-badge & close button */}
      <div className="flex shrink-0 items-start justify-between gap-2.5 bg-gradient-to-br from-violet-500/[0.06] via-sky-500/[0.04] to-transparent px-3.5 pb-2.5 pt-3">
        <div className="min-w-0 flex-1">
          <div className="flex flex-wrap items-baseline gap-x-2 gap-y-0.5">
            <h3 className="kl-font-jp break-all text-[17px] font-semibold leading-snug tracking-[-0.01em] text-[var(--text-primary)]">
              {headword}
            </h3>
            {showReading && (
              <span className="kl-font-jp text-[12.5px] font-medium text-sky-600 dark:text-sky-300">
                {reading}
              </span>
            )}
          </div>

          {(showInflectionNote || token.pos) && (
            <div className="mt-1 flex flex-wrap items-center gap-1.5">
              {showInflectionNote && (
                <span className="kl-font-jp inline-flex items-center gap-1 text-[11.5px] text-[var(--text-muted)]">
                  <span>{surface}</span>
                  <span aria-hidden="true" className="opacity-70">
                    ←
                  </span>
                  <span className="text-[var(--text-secondary)]">{headword}</span>
                </span>
              )}
              {token.pos && (
                <span
                  className={`inline-flex items-center rounded-full border px-2 py-[1px] text-[10.5px] font-medium leading-tight ${getPosBadgeClass(token.pos)}`}
                >
                  {token.pos}
                </span>
              )}
            </div>
          )}
        </div>

        <IconButton
          aria-label="关闭查词浮层"
          title="关闭（Esc）"
          size="sm"
          onClick={closeWithFocusRestore}
          className="-mr-1 -mt-0.5"
        >
          <X className="h-3.5 w-3.5" strokeWidth={1.5} />
        </IconButton>
      </div>

      {/* Quick actions row */}
      <div className="flex shrink-0 flex-col gap-1.5 border-b border-[var(--border-subtle)] px-3.5 pb-2.5">
        <div className="flex items-center gap-2">
          <Button
            size="sm"
            variant="secondary"
            loading={isSavingCurrent}
            disabled={isCurrentLookupPending}
            leftIcon={
              isSaved ? (
                <BookmarkCheck className="h-3.5 w-3.5 text-emerald-600 dark:text-emerald-300" strokeWidth={1.7} />
              ) : (
                <Bookmark className="h-3.5 w-3.5 text-amber-600 dark:text-amber-300" strokeWidth={1.6} />
              )
            }
            onClick={() => void handleSaveVocab()}
            className={`flex-1 justify-center ${
              isSaved
                ? "!border-emerald-500/35 !bg-emerald-500/12 !text-emerald-700 hover:!bg-emerald-500/18 dark:!border-emerald-400/35 dark:!bg-emerald-400/15 dark:!text-emerald-300"
                : "!border-amber-500/25 !bg-amber-500/[0.08] !text-amber-800 hover:!border-amber-500/40 hover:!bg-amber-500/[0.14] dark:!border-amber-400/25 dark:!bg-amber-400/10 dark:!text-amber-200 dark:hover:!bg-amber-400/18"
            }`}
          >
            {isSaved ? "已收藏" : "收藏生词"}
          </Button>

          <Button
            size="sm"
            variant="secondary"
            leftIcon={
              aiStatus === "streaming" ? (
                <Loader2 className="h-3.5 w-3.5 animate-spin text-violet-600 dark:text-violet-300" strokeWidth={1.6} />
              ) : (
                <Sparkles className="h-3.5 w-3.5 text-violet-600 dark:text-violet-300" strokeWidth={1.6} />
              )
            }
            onClick={handleToggleAiExplain}
            className={`flex-1 justify-center ${
              aiOpen || aiStatus === "streaming"
                ? "!border-violet-500/45 !bg-gradient-to-r !from-violet-500/20 !to-fuchsia-500/15 !text-violet-800 dark:!border-violet-400/45 dark:!from-violet-400/25 dark:!to-fuchsia-400/20 dark:!text-violet-200"
                : "!border-violet-500/25 !bg-gradient-to-r !from-violet-500/[0.09] !to-sky-500/[0.08] !text-violet-700 hover:!border-violet-500/40 hover:!from-violet-500/[0.15] hover:!to-sky-500/[0.13] dark:!border-violet-400/25 dark:!from-violet-400/12 dark:!to-sky-400/10 dark:!text-violet-200"
            }`}
          >
            AI 语境解析
          </Button>
        </div>

        {actionNotice && (
          <p
            role="status"
            aria-live="polite"
            className="text-[11px] leading-snug text-[var(--accent-text)]"
          >
            {actionNotice}
          </p>
        )}
      </div>

      {/* Scrollable content: Collapsible AI context explanation + Multi-dictionary entries */}
      <ScrollArea className="min-h-0 flex-1 overscroll-contain">
        {/* Smooth collapsible AI Context Explanation (borderless inline section, no card-in-card) */}
        {(aiOpen || aiStatus !== "idle") && (
          <Collapsible
            title="AI 语境解析"
            subtitle={
              aiStatus === "streaming"
                ? "正在结合原句生成…"
                : aiStatus === "cancelled"
                  ? "已中止"
                  : aiStatus === "error"
                    ? "请求失败"
                    : aiStatus === "done"
                      ? "已完成"
                      : undefined
            }
            open={aiOpen}
            onOpenChange={(nextOpen) => {
              setAiOpen(nextOpen);
              if (nextOpen && aiStatus === "idle" && !aiText) {
                void startAiExplain();
              }
            }}
            className="!rounded-none !border-0 !border-b !border-[var(--border-subtle)] !bg-[color-mix(in_srgb,var(--bg-subtle)_52%,transparent)]"
          >
            <div className="flex flex-col gap-2">
              <div className="flex items-center justify-between gap-2">
                <span className="inline-flex items-center gap-1.5 text-[11px] font-medium text-[var(--accent-text)]">
                  {aiStatus === "streaming" ? (
                    <>
                      <Loader2
                        className="h-3 w-3 animate-spin"
                        strokeWidth={1.6}
                      />
                      <span>流式解析中</span>
                    </>
                  ) : aiStatus === "error" ? (
                    <>
                      <AlertCircle
                        className="h-3 w-3 text-[var(--status-danger)]"
                        strokeWidth={1.6}
                      />
                      <span className="text-[var(--status-danger)]">
                        解析中断
                      </span>
                    </>
                  ) : aiStatus === "cancelled" ? (
                    <span className="text-[var(--text-muted)]">已手动中止</span>
                  ) : (
                    <span>语境拆解</span>
                  )}
                </span>

                <div className="flex items-center gap-1">
                  {aiStatus === "streaming" ? (
                    <button
                      type="button"
                      onClick={() => cancelActiveExplain(true)}
                      className="inline-flex h-6 cursor-pointer items-center gap-1 rounded-[var(--radius-control)] border border-[var(--border-strong)] bg-[var(--bg-elevated)] px-2 text-[11px] font-medium text-[var(--text-secondary)] transition-colors duration-[130ms] hover:text-[var(--text-primary)]"
                    >
                      <Square className="h-2.5 w-2.5 fill-current" strokeWidth={1.5} />
                      <span>中止</span>
                    </button>
                  ) : (
                    <button
                      type="button"
                      onClick={() => void startAiExplain()}
                      className="inline-flex h-6 cursor-pointer items-center gap-1 rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-elevated)] px-2 text-[11px] font-medium text-[var(--text-secondary)] transition-colors duration-[130ms] hover:border-[var(--border-strong)] hover:text-[var(--text-primary)]"
                    >
                      <RotateCcw className="h-3 w-3" strokeWidth={1.5} />
                      <span>{aiStatus === "error" ? "重试" : "重新解析"}</span>
                    </button>
                  )}
                </div>
              </div>

              {aiText && (
                <div className="whitespace-pre-wrap break-words text-[12.5px] leading-[1.64] text-[var(--text-primary)]">
                  {aiText}
                </div>
              )}

              {aiStatus === "streaming" && !aiText && (
                <div className="space-y-1.5 py-0.5" aria-hidden="true">
                  <div className="h-2.5 w-5/6 rounded-full bg-[var(--border-subtle)]" />
                  <div className="h-2.5 w-2/3 rounded-full bg-[var(--border-subtle)]" />
                </div>
              )}

              {aiError && (
                <p className="rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-danger)_28%,transparent)] bg-[color-mix(in_srgb,var(--status-danger)_8%,transparent)] px-2.5 py-1.5 text-[11.5px] leading-snug text-[var(--status-danger)]">
                  {aiError}
                </p>
              )}
            </div>
          </Collapsible>
        )}

        {/* Multi-dictionary filter pills when 2+ dictionaries matched */}
        {!isCurrentLookupPending && dictionaryGroups.length > 1 && (
          <div className="flex flex-wrap items-center gap-1 border-b border-[var(--border-subtle)] px-3.5 py-2">
            <button
              type="button"
              onClick={() => setActiveDictId("all")}
              className={`kl-tabular inline-flex h-[22px] cursor-pointer items-center rounded-full border px-2 text-[11px] font-medium transition-colors duration-[130ms] ${
                activeDictId === "all"
                  ? "border-[var(--accent-border)] bg-[var(--accent-soft)] text-[var(--accent-text)]"
                  : "border-transparent bg-[var(--bg-subtle)] text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
              }`}
            >
              全部 {entries.length}
            </button>
            {dictionaryGroups.map((group) => {
              const selected = activeDictId === group.dictionaryId;
              return (
                <button
                  key={group.dictionaryId}
                  type="button"
                  onClick={() => setActiveDictId(group.dictionaryId)}
                  className={`kl-tabular inline-flex h-[22px] max-w-[150px] cursor-pointer items-center gap-1 rounded-full border px-2 text-[11px] font-medium transition-colors duration-[130ms] ${
                    selected
                      ? "border-[var(--accent-border)] bg-[var(--accent-soft)] text-[var(--accent-text)]"
                      : "border-transparent bg-[var(--bg-subtle)] text-[var(--text-secondary)] hover:text-[var(--text-primary)]"
                  }`}
                >
                  <span className="truncate">{group.dictionaryTitle}</span>
                  <span className="opacity-70">{group.entries.length}</span>
                </button>
              );
            })}
          </div>
        )}

        {/* Local dictionary lookup results */}
        {isCurrentLookupPending ? (
          <div className="space-y-2.5 px-3.5 py-4" aria-label="正在查询本地词典">
            <div className="h-3 w-24 rounded-full bg-[var(--bg-subtle)]" />
            <div className="h-3 w-11/12 rounded-full bg-[var(--bg-subtle)]" />
            <div className="h-3 w-3/4 rounded-full bg-[var(--bg-subtle)]" />
          </div>
        ) : lookupError ? (
          <div className="flex flex-col items-start gap-2.5 px-3.5 py-4">
            <div className="flex items-start gap-2 text-xs text-[var(--status-danger)]">
              <AlertCircle className="mt-0.5 h-3.5 w-3.5 shrink-0" strokeWidth={1.5} />
              <span className="leading-snug">{lookupError}</span>
            </div>
            <div className="flex items-center gap-2">
              <Button
                size="sm"
                variant="secondary"
                leftIcon={<RotateCcw className="h-3 w-3" strokeWidth={1.5} />}
                onClick={() => tokenKey && runLookup(token, tokenKey)}
              >
                重试查词
              </Button>
              <Button
                size="sm"
                variant="ghost"
                leftIcon={<Sparkles className="h-3 w-3" strokeWidth={1.5} />}
                onClick={() => void startAiExplain()}
              >
                使用 AI 解析
              </Button>
            </div>
          </div>
        ) : visibleGroups.length > 0 ? (
          <div>
            {visibleGroups.map((group, groupIdx) => {
              const collapsed = collapsedDictIds.includes(group.dictionaryId);
              return (
                <section
                  key={group.dictionaryId}
                  className={
                    groupIdx > 0
                      ? "border-t border-[var(--border-subtle)]"
                      : ""
                  }
                >
                  <button
                    type="button"
                    aria-expanded={!collapsed}
                    onClick={() => toggleGroupCollapsed(group.dictionaryId)}
                    className="flex w-full cursor-pointer items-center justify-between gap-2 px-3.5 py-2 text-left transition-colors duration-[130ms] hover:bg-[color-mix(in_srgb,var(--bg-subtle)_55%,transparent)]"
                  >
                    <span className="flex min-w-0 items-center gap-1.5">
                      <BookOpen
                        className="h-3 w-3 shrink-0 text-sky-600 dark:text-sky-400"
                        strokeWidth={1.6}
                      />
                      <span className="truncate text-[11px] font-medium tracking-[0.01em] text-[var(--text-secondary)]">
                        {group.dictionaryTitle}
                      </span>
                      <span className="kl-tabular rounded-full bg-sky-500/10 px-1.5 py-[0.5px] text-[10px] font-medium text-sky-700 dark:bg-sky-400/15 dark:text-sky-300">
                        {group.entries.length}
                      </span>
                    </span>
                    <ChevronDown
                      className={`h-3.5 w-3.5 shrink-0 text-[var(--text-muted)] transition-transform duration-[150ms] ${
                        collapsed ? "-rotate-90" : ""
                      }`}
                      strokeWidth={1.5}
                    />
                  </button>

                  {!collapsed && (
                    <div className="divide-y divide-[var(--border-subtle)] px-3.5 pb-2.5">
                      {group.entries.map((entry, entryIdx) => {
                        const showEntryHead =
                          entry.expression !== headword ||
                          (Boolean(entry.reading) && entry.reading !== reading);

                        return (
                          <div
                            key={`${group.dictionaryId}-${entry.expression}-${entry.reading}-${entryIdx}`}
                            className={entryIdx > 0 ? "pt-2.5 mt-2.5" : "pt-0.5"}
                          >
                            {(showEntryHead || entry.tags.length > 0) && (
                              <div className="mb-1.5 flex flex-wrap items-center gap-1.5">
                                {showEntryHead && (
                                  <span className="kl-font-jp text-[12.5px] font-semibold text-[var(--text-primary)]">
                                    {entry.expression}
                                    {entry.reading &&
                                      entry.reading !== entry.expression && (
                                        <span className="ml-1.5 text-[11.5px] font-normal text-sky-600 dark:text-sky-300">
                                          {entry.reading}
                                        </span>
                                      )}
                                  </span>
                                )}
                                {entry.tags.slice(0, 4).map((tag, tagIdx) => (
                                  <span
                                    key={`${tag}-${tagIdx}`}
                                    className={`rounded-full border px-1.5 py-[1px] text-[10px] font-medium leading-tight ${getDictTagClass(tag)}`}
                                  >
                                    {tag}
                                  </span>
                                ))}
                              </div>
                            )}

                            {entry.glosses.length > 0 && (
                              <ol className="space-y-1">
                                {entry.glosses.map((gloss, glossIdx) => (
                                  <li
                                    key={`${glossIdx}-${gloss.slice(0, 16)}`}
                                    className="flex items-baseline gap-1.5 text-[12.5px] leading-[1.58] text-[var(--text-primary)]"
                                  >
                                    {entry.glosses.length > 1 && (
                                      <span className="kl-tabular shrink-0 text-[11px] font-semibold text-indigo-500/80 dark:text-indigo-300/80">
                                        {glossIdx + 1}.
                                      </span>
                                    )}
                                    <span className="break-words">{gloss}</span>
                                  </li>
                                ))}
                              </ol>
                            )}
                          </div>
                        );
                      })}
                    </div>
                  )}
                </section>
              );
            })}
          </div>
        ) : (
          /* Restrained local-miss empty state */
          <div className="flex flex-col items-start gap-2.5 px-3.5 py-4">
            <div className="space-y-1">
              <p className="text-[12.5px] font-medium text-[var(--text-primary)]">
                本地词典暂未收录「{headword}」
              </p>
              <p className="text-[11.5px] leading-relaxed text-[var(--text-secondary)]">
                可一键触发 AI 结合当前整句语境解析，或在设置中导入 Yomitan
                词典扩展离线词库。
              </p>
            </div>

            <div className="flex flex-wrap items-center gap-2 pt-0.5">
              <Button
                size="sm"
                variant="primary"
                leftIcon={<Sparkles className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() => void startAiExplain()}
              >
                AI 语境解析
              </Button>
              <Button
                size="sm"
                variant="ghost"
                leftIcon={<Settings2 className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() => {
                  if (onOpenDictionarySettings) {
                    onOpenDictionarySettings();
                  } else {
                    showTransientNotice(
                      "可在主控台「设置 → 离线词典」导入 Yomitan (.zip) 词典",
                    );
                  }
                }}
              >
                导入 Yomitan 词典
              </Button>
            </div>
          </div>
        )}
      </ScrollArea>
    </div>
  );
}
