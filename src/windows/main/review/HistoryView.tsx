import {
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import {
  ArrowLeft,
  Check,
  Clock,
  Download,
  History,
  Pencil,
  RefreshCw,
  Search,
  Trash2,
  X,
} from "lucide-react";
import {
  type AnchorRectLike,
  WordLookupPopover,
  type WordLookupSavePayload,
  type WordLookupSentenceContext,
} from "@/components";
import {
  Badge,
  Button,
  Dialog,
  EmptyState,
  IconButton,
  Input,
  ScrollArea,
  SegmentedTabs,
} from "@/design-system";
import {
  type AppConfig,
  type SessionSummary,
  type SubtitleToken,
  type UtteranceRecord,
  type UtteranceSearchHit,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { HistoryExportDialog } from "./HistoryExportDialog";
import {
  type ActiveHistoryTokenSelection,
  HistoryTimelineList,
} from "./HistoryTimelineList";
import {
  type AudioClipPlayer,
  formatAsrProviderLabel,
  formatSessionDateTime,
  formatSessionDuration,
  formatSourceModeLabel,
  formatUtteranceTimestamp,
  isTauriRuntime,
  splitHighlightSegments,
} from "./reviewUtils";

const SESSIONS_PAGE_SIZE = 50;
const UTTERANCES_PAGE_SIZE = 200;

type SearchScope = "all" | "current";

interface ActiveLookupState {
  utterance: UtteranceRecord;
  token: SubtitleToken;
  tokenIndex: number;
  anchorRect: AnchorRectLike;
}

export interface HistoryViewProps {
  config: AppConfig;
  appDataDir?: string;
  audioPlayer: AudioClipPlayer;
  onVocabMutated: () => Promise<void>;
  onNavigateSettings?: () => void;
  onNotice: (status: string | null, error?: string | null) => void;
  onPickSavePath?: (opts: {
    defaultName: string;
    extension: string;
  }) => Promise<string | null>;
}

function anchorRectsEqual(a: AnchorRectLike, b: AnchorRectLike): boolean {
  return (
    Math.abs(a.top - b.top) < 0.5 &&
    Math.abs(a.bottom - b.bottom) < 0.5 &&
    Math.abs(a.left - b.left) < 0.5 &&
    Math.abs(a.right - b.right) < 0.5
  );
}

function toAnchorRectLike(rect: DOMRect): AnchorRectLike {
  return {
    top: Math.round(rect.top * 10) / 10,
    bottom: Math.round(rect.bottom * 10) / 10,
    left: Math.round(rect.left * 10) / 10,
    right: Math.round(rect.right * 10) / 10,
    width: Math.round(rect.width * 10) / 10,
    height: Math.round(rect.height * 10) / 10,
  };
}

function mergeSessionsSorted(
  prev: SessionSummary[],
  incoming: SessionSummary[],
): SessionSummary[] {
  const byId = new Map<string, SessionSummary>();
  for (const sess of prev) {
    byId.set(sess.id, sess);
  }
  for (const sess of incoming) {
    byId.set(sess.id, sess);
  }
  return Array.from(byId.values()).sort((a, b) => b.started_at - a.started_at);
}

function SearchHitHighlight({
  text,
  query,
}: {
  text: string;
  query: string;
}) {
  const segments = useMemo(
    () => splitHighlightSegments(text, query),
    [query, text],
  );
  return (
    <>
      {segments.map((seg, idx) =>
        seg.highlighted ? (
          <mark
            key={idx}
            className="rounded-[3px] bg-[var(--accent-soft-strong)] px-0.5 font-medium text-[var(--accent-text)]"
          >
            {seg.text}
          </mark>
        ) : (
          <span key={idx}>{seg.text}</span>
        ),
      )}
    </>
  );
}

export function HistoryView({
  config,
  appDataDir,
  audioPlayer,
  onVocabMutated,
  onNavigateSettings,
  onNotice,
  onPickSavePath,
}: HistoryViewProps) {
  const [sessions, setSessions] = useState<SessionSummary[]>([]);
  const [loadingSessions, setLoadingSessions] = useState(false);
  const [hasMoreSessions, setHasMoreSessions] = useState(false);
  const [selectedSessionId, setSelectedSessionId] = useState<string | null>(
    null,
  );
  // On narrow windows (< md), toggle cleanly between session list and timeline detail.
  const [narrowPane, setNarrowPane] = useState<"list" | "detail">("list");

  const [utterances, setUtterances] = useState<UtteranceRecord[]>([]);
  const [loadingUtterances, setLoadingUtterances] = useState(false);
  const [loadingMoreUtterances, setLoadingMoreUtterances] = useState(false);
  const [hasMoreUtterances, setHasMoreUtterances] = useState(false);
  const [utterancesError, setUtterancesError] = useState<string | null>(null);
  const [showFurigana, setShowFurigana] = useState(config.overlay.show_furigana);

  // Search state
  const [searchQuery, setSearchQuery] = useState("");
  const [searchScope, setSearchScope] = useState<SearchScope>("all");
  const [searchLoading, setSearchLoading] = useState(false);
  const [searchHits, setSearchHits] = useState<UtteranceSearchHit[]>([]);
  const [searchOpen, setSearchOpen] = useState(false);

  // Highlight & jump state
  const [highlightedUtteranceId, setHighlightedUtteranceId] = useState<
    string | null
  >(null);
  const [jumpRequest, setJumpRequest] = useState<{
    utteranceId: string;
    seq: number;
  } | null>(null);
  const mountedRef = useRef(true);
  const jumpSeqRef = useRef(0);
  const jumpHitSeqRef = useRef(0);
  const loadSeqRef = useRef(0);
  const sessionListSeqRef = useRef(0);
  const loadingSessionsRef = useRef(false);
  const serverLoadedCountRef = useRef(0);
  const serverSessionIdsRef = useRef<Set<string>>(new Set());
  const sessionsRef = useRef<SessionSummary[]>(sessions);
  sessionsRef.current = sessions;
  const searchSeqRef = useRef(0);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      loadSeqRef.current += 1;
      sessionListSeqRef.current += 1;
      searchSeqRef.current += 1;
      jumpHitSeqRef.current += 1;
    };
  }, []);

  // Inline rename & delete state
  const [renamingSessionId, setRenamingSessionId] = useState<string | null>(
    null,
  );
  const [renameDraft, setRenameDraft] = useState("");
  const [renameSaving, setRenameSaving] = useState(false);
  const [deleteTarget, setDeleteTarget] = useState<SessionSummary | null>(null);
  const [deleting, setDeleting] = useState(false);

  // Export dialog
  const [exportOpen, setExportOpen] = useState(false);

  // Word lookup state (saved status is owned by WordLookupPopover with version protection)
  const [activeLookup, setActiveLookup] = useState<ActiveLookupState | null>(
    null,
  );
  const selectedAnchorElRef = useRef<HTMLElement | null>(null);

  useEffect(() => {
    setShowFurigana(config.overlay.show_furigana);
  }, [config.overlay.show_furigana]);

  const selectedSession = useMemo(
    () => sessions.find((s) => s.id === selectedSessionId) ?? null,
    [selectedSessionId, sessions],
  );

  const loadSessions = useCallback(
    async (append = false) => {
      if (!isTauriRuntime()) return;
      if (append && loadingSessionsRef.current) return;
      const seq = ++sessionListSeqRef.current;
      const offset = append ? serverLoadedCountRef.current : 0;
      loadingSessionsRef.current = true;
      setLoadingSessions(true);
      try {
        const batch = await ipc.historyListSessions(SESSIONS_PAGE_SIZE, offset);
        if (!mountedRef.current || sessionListSeqRef.current !== seq) return;
        if (append) {
          if (offset !== serverLoadedCountRef.current) return;
          serverLoadedCountRef.current += batch.length;
          for (const s of batch) {
            serverSessionIdsRef.current.add(s.id);
          }
          setHasMoreSessions(batch.length >= SESSIONS_PAGE_SIZE);
          setSessions((prev) => mergeSessionsSorted(prev, batch));
        } else {
          serverLoadedCountRef.current = batch.length;
          serverSessionIdsRef.current = new Set(batch.map((s) => s.id));
          setHasMoreSessions(batch.length >= SESSIONS_PAGE_SIZE);
          setSessions(batch);
          setSelectedSessionId((curr) => {
            if (curr && batch.some((s) => s.id === curr)) return curr;
            return batch[0]?.id ?? null;
          });
        }
      } catch (err) {
        if (!mountedRef.current || sessionListSeqRef.current !== seq) return;
        onNotice(null, `加载会话历史失败：${parseAppError(err).message}`);
      } finally {
        if (mountedRef.current && sessionListSeqRef.current === seq) {
          loadingSessionsRef.current = false;
          setLoadingSessions(false);
        }
      }
    },
    [onNotice],
  );

  useEffect(() => {
    void loadSessions(false);
  }, [loadSessions]);

  const { stop: stopAudio } = audioPlayer;

  const loadSessionUtterances = useCallback(
    async (
      sessionId: string,
      opts?: { targetUtteranceId?: string; highlightAfterLoad?: boolean },
    ) => {
      if (!isTauriRuntime()) return;
      const seq = ++loadSeqRef.current;
      void stopAudio();
      setUtterances([]);
      setHasMoreUtterances(false);
      setLoadingMoreUtterances(false);
      setUtterancesError(null);
      setLoadingUtterances(true);
      selectedAnchorElRef.current = null;
      setActiveLookup(null);
      setJumpRequest(null);

      try {
        let collected: UtteranceRecord[] = [];
        let offset = 0;
        let more = true;

        // Load first page; if jumping to a specific utterance in a long session, paginate until found.
        while (more) {
          const page = await ipc.historyGetSessionUtterances(
            sessionId,
            UTTERANCES_PAGE_SIZE,
            offset,
          );
          if (!mountedRef.current || loadSeqRef.current !== seq) return;
          collected = collected.concat(page);
          offset += page.length;
          more = page.length >= UTTERANCES_PAGE_SIZE;

          if (!opts?.targetUtteranceId) break;
          if (collected.some((u) => u.id === opts.targetUtteranceId)) break;
          // Safety ceiling (up to 4000 utterances when searching deep into a session)
          if (offset >= 4000) break;
        }

        if (!mountedRef.current || loadSeqRef.current !== seq) return;
        setUtterances(collected);
        setHasMoreUtterances(more);

        if (opts?.targetUtteranceId) {
          const targetId = opts.targetUtteranceId;
          setHighlightedUtteranceId(targetId);
          setJumpRequest({ utteranceId: targetId, seq: ++jumpSeqRef.current });
        } else if (!opts?.highlightAfterLoad) {
          setHighlightedUtteranceId(null);
        }
      } catch (err) {
        if (!mountedRef.current || loadSeqRef.current !== seq) return;
        const msg = parseAppError(err).message;
        setUtterancesError(msg);
        onNotice(null, `加载会话字幕失败：${msg}`);
      } finally {
        if (mountedRef.current && loadSeqRef.current === seq) {
          setLoadingUtterances(false);
        }
      }
    },
    [onNotice, stopAudio],
  );

  // Load utterances whenever selected session changes (unless jumpToHit triggers its own load).
  const skipNextAutoLoadRef = useRef(false);
  useEffect(() => {
    if (!selectedSessionId) {
      loadSeqRef.current += 1;
      void stopAudio();
      setUtterances([]);
      setHasMoreUtterances(false);
      setLoadingUtterances(false);
      setLoadingMoreUtterances(false);
      setUtterancesError(null);
      selectedAnchorElRef.current = null;
      setActiveLookup(null);
      setJumpRequest(null);
      return;
    }
    if (skipNextAutoLoadRef.current) {
      skipNextAutoLoadRef.current = false;
      return;
    }
    void loadSessionUtterances(selectedSessionId);
  }, [loadSessionUtterances, selectedSessionId, stopAudio]);

  const handleLoadMoreUtterances = useCallback(async () => {
    if (
      !selectedSessionId ||
      loadingUtterances ||
      loadingMoreUtterances ||
      !hasMoreUtterances ||
      utterancesError
    ) {
      return;
    }
    if (!isTauriRuntime()) return;
    const seq = loadSeqRef.current;
    setLoadingMoreUtterances(true);
    try {
      const nextPage = await ipc.historyGetSessionUtterances(
        selectedSessionId,
        UTTERANCES_PAGE_SIZE,
        utterances.length,
      );
      if (!mountedRef.current || loadSeqRef.current !== seq) return;
      setUtterances((prev) => {
        const seen = new Set(prev.map((u) => u.id));
        const deduped = nextPage.filter((u) => !seen.has(u.id));
        return [...prev, ...deduped];
      });
      setHasMoreUtterances(nextPage.length >= UTTERANCES_PAGE_SIZE);
    } catch (err) {
      if (!mountedRef.current || loadSeqRef.current !== seq) return;
      onNotice(null, `加载更多字幕失败：${parseAppError(err).message}`);
    } finally {
      if (mountedRef.current && loadSeqRef.current === seq) {
        setLoadingMoreUtterances(false);
      }
    }
  }, [
    hasMoreUtterances,
    loadingMoreUtterances,
    loadingUtterances,
    onNotice,
    selectedSessionId,
    utterances.length,
    utterancesError,
  ]);

  // Debounced full-text search (scoped strictly to effectiveScopeKey so cross-session jumps
  // in "all" mode never re-trigger search or force-reopen the results drawer).
  const effectiveSearchSessionId =
    searchScope === "current" ? selectedSessionId : null;
  const effectiveScopeKey =
    searchScope === "all" ? "all" : `current:${selectedSessionId ?? ""}`;

  useEffect(() => {
    const seq = ++searchSeqRef.current;
    const trimmed = searchQuery.trim();
    if (!trimmed) {
      setSearchHits([]);
      setSearchOpen(false);
      setSearchLoading(false);
      return;
    }
    if (searchScope === "current" && !effectiveSearchSessionId) {
      setSearchHits([]);
      setSearchLoading(false);
      return;
    }
    if (!isTauriRuntime()) {
      setSearchHits([]);
      setSearchLoading(false);
      return;
    }

    setSearchHits([]);
    setSearchLoading(true);
    const timer = window.setTimeout(() => {
      void ipc
        .historySearch(trimmed, effectiveSearchSessionId, 80)
        .then((hits) => {
          if (!mountedRef.current || searchSeqRef.current !== seq) return;
          setSearchHits(hits);
        })
        .catch((err) => {
          if (!mountedRef.current || searchSeqRef.current !== seq) return;
          setSearchHits([]);
          onNotice(null, `全文检索失败：${parseAppError(err).message}`);
        })
        .finally(() => {
          if (mountedRef.current && searchSeqRef.current === seq) {
            setSearchLoading(false);
          }
        });
    }, 240);

    return () => {
      window.clearTimeout(timer);
      searchSeqRef.current += 1;
    };
  }, [effectiveScopeKey, effectiveSearchSessionId, onNotice, searchQuery, searchScope]);

  const handleJumpToHit = useCallback(
    async (hit: UtteranceSearchHit) => {
      const targetSessionId = hit.utterance.session_id;
      const targetUtteranceId = hit.utterance.id;
      const hitSeq = ++jumpHitSeqRef.current;
      setNarrowPane("detail");
      setSearchOpen(false);

      // Fetch real SessionSummary if target session wasn't loaded by sequential pagination yet,
      // without polluting serverLoadedCountRef or inserting a fake 0-utterance placeholder.
      if (!sessionsRef.current.some((s) => s.id === targetSessionId)) {
        if (isTauriRuntime()) {
          let summary: SessionSummary | null = null;
          try {
            summary = await ipc.historyGetSession(targetSessionId);
          } catch (err) {
            if (mountedRef.current && jumpHitSeqRef.current === hitSeq) {
              onNotice(
                null,
                `加载目标会话信息失败：${parseAppError(err).message}`,
              );
            }
            return;
          }
          if (!mountedRef.current || jumpHitSeqRef.current !== hitSeq) return;
          if (!summary) {
            onNotice(null, "目标会话已不存在，请刷新或重新检索。");
            return;
          }
          const resolvedSummary = summary;
          setSessions((prev) => mergeSessionsSorted(prev, [resolvedSummary]));
        }
      }

      if (
        targetSessionId === selectedSessionId &&
        utterances.some((u) => u.id === targetUtteranceId)
      ) {
        setHighlightedUtteranceId(targetUtteranceId);
        setJumpRequest({
          utteranceId: targetUtteranceId,
          seq: ++jumpSeqRef.current,
        });
        return;
      }

      if (targetSessionId !== selectedSessionId) {
        skipNextAutoLoadRef.current = true;
        setSelectedSessionId(targetSessionId);
      }
      await loadSessionUtterances(targetSessionId, {
        targetUtteranceId,
        highlightAfterLoad: true,
      });
    },
    [loadSessionUtterances, onNotice, selectedSessionId, utterances],
  );

  // Inline rename handlers
  const startRename = (sess: SessionSummary) => {
    setRenamingSessionId(sess.id);
    setRenameDraft(sess.title);
  };

  const cancelRename = () => {
    setRenamingSessionId(null);
    setRenameDraft("");
  };

  const commitRename = async () => {
    if (!renamingSessionId) return;
    const trimmed = renameDraft.trim();
    if (!trimmed) {
      onNotice(null, "会话标题不能为空。");
      return;
    }
    if (!isTauriRuntime()) {
      setSessions((prev) =>
        prev.map((s) =>
          s.id === renamingSessionId ? { ...s, title: trimmed } : s,
        ),
      );
      cancelRename();
      return;
    }

    sessionListSeqRef.current += 1;
    loadingSessionsRef.current = false;
    setLoadingSessions(false);
    setRenameSaving(true);
    try {
      const updated = await ipc.historyRenameSession(
        renamingSessionId,
        trimmed,
      );
      sessionListSeqRef.current += 1;
      setSessions((prev) =>
        prev.map((s) => (s.id === updated.id ? updated : s)),
      );
      onNotice("会话已重命名", null);
      cancelRename();
    } catch (err) {
      onNotice(null, `重命名失败：${parseAppError(err).message}`);
    } finally {
      setRenameSaving(false);
    }
  };

  // Delete session handler
  const confirmDeleteSession = async () => {
    if (!deleteTarget) return;
    const targetId = deleteTarget.id;
    if (!isTauriRuntime()) {
      const remaining = sessionsRef.current.filter((s) => s.id !== targetId);
      setSessions(remaining);
      if (selectedSessionId === targetId) {
        setSelectedSessionId(remaining[0]?.id ?? null);
        setNarrowPane("list");
      }
      setDeleteTarget(null);
      return;
    }

    sessionListSeqRef.current += 1;
    loadingSessionsRef.current = false;
    setLoadingSessions(false);
    setDeleting(true);
    try {
      await audioPlayer.stop();
      await ipc.historyDeleteSession(targetId);
      sessionListSeqRef.current += 1;
      if (serverSessionIdsRef.current.delete(targetId)) {
        serverLoadedCountRef.current = Math.max(
          0,
          serverLoadedCountRef.current - 1,
        );
      }
      const remaining = sessionsRef.current.filter((s) => s.id !== targetId);
      setSessions(remaining);
      if (selectedSessionId === targetId) {
        setSelectedSessionId(remaining[0]?.id ?? null);
        setNarrowPane("list");
      }
      setSearchHits((prev) =>
        prev.filter((h) => h.utterance.session_id !== targetId),
      );
      setDeleteTarget(null);
      onNotice("已删除会话及其临时音频缓存", null);
    } catch (err) {
      onNotice(null, `删除会话失败：${parseAppError(err).message}`);
    } finally {
      setDeleting(false);
    }
  };

  const closeLookup = useCallback(() => {
    selectedAnchorElRef.current = null;
    setActiveLookup(null);
  }, []);

  // Token click
  const handleTokenClick = useCallback(
    ({
      utterance,
      token,
      tokenIndex,
      anchorRect,
      anchorEl,
    }: {
      utterance: UtteranceRecord;
      token: SubtitleToken;
      tokenIndex: number;
      anchorRect: DOMRect;
      anchorEl: HTMLElement;
    }) => {
      selectedAnchorElRef.current = anchorEl;
      setActiveLookup({
        utterance,
        token,
        tokenIndex,
        anchorRect: toAnchorRectLike(anchorRect),
      });
    },
    [],
  );

  // Track live token anchor position across timeline scrolling, search drawer reflow,
  // furigana toggles, window resizes, and virtualized row unmount.
  const activeLookupUtteranceId = activeLookup?.utterance.id ?? null;
  useEffect(() => {
    if (!activeLookupUtteranceId) return;
    const anchorEl = selectedAnchorElRef.current;
    if (!anchorEl || !anchorEl.isConnected) {
      closeLookup();
      return;
    }

    const scrollContainer = anchorEl.closest(
      "[data-subtitle-scroll-container]",
    ) as HTMLElement | null;

    let rafId: number | null = null;
    const syncOrClose = () => {
      rafId = null;
      const el = selectedAnchorElRef.current;
      if (!el || !el.isConnected) {
        closeLookup();
        return;
      }
      const rowId = el
        .closest("[data-history-utterance-id]")
        ?.getAttribute("data-history-utterance-id");
      if (rowId && rowId !== activeLookupUtteranceId) {
        closeLookup();
        return;
      }

      const domRect = el.getBoundingClientRect();
      if (domRect.width <= 0 || domRect.height <= 0) {
        closeLookup();
        return;
      }
      if (scrollContainer && scrollContainer.isConnected) {
        const containerRect = scrollContainer.getBoundingClientRect();
        if (
          domRect.bottom <= containerRect.top + 2 ||
          domRect.top >= containerRect.bottom - 2
        ) {
          closeLookup();
          return;
        }
      }

      const nextRect = toAnchorRectLike(domRect);
      setActiveLookup((prev) => {
        if (!prev || anchorRectsEqual(prev.anchorRect, nextRect)) {
          return prev;
        }
        return { ...prev, anchorRect: nextRect };
      });
    };

    const scheduleSync = () => {
      if (rafId !== null) return;
      rafId = window.requestAnimationFrame(syncOrClose);
    };

    scheduleSync();
    scrollContainer?.addEventListener("scroll", scheduleSync, { passive: true });
    window.addEventListener("resize", scheduleSync);

    const observer =
      typeof ResizeObserver !== "undefined"
        ? new ResizeObserver(scheduleSync)
        : null;
    observer?.observe(anchorEl);
    if (scrollContainer) {
      observer?.observe(scrollContainer);
    }

    return () => {
      if (rafId !== null) {
        window.cancelAnimationFrame(rafId);
      }
      scrollContainer?.removeEventListener("scroll", scheduleSync);
      window.removeEventListener("resize", scheduleSync);
      observer?.disconnect();
    };
  }, [
    activeLookupUtteranceId,
    closeLookup,
    searchOpen,
    selectedSessionId,
    showFurigana,
    utterances,
  ]);

  const handleSaveVocab = useCallback(
    async (payload: WordLookupSavePayload): Promise<boolean> => {
      if (!isTauriRuntime()) {
        const msg = "浏览器预览模式无法写入本地生词本。";
        onNotice(null, msg);
        throw new Error(msg);
      }
      const lemma =
        payload.token.lemma.trim() || payload.token.surface.trim();
      if (!lemma) {
        throw new Error("缺少有效词条，无法收藏。");
      }
      try {
        await ipc.vocabAdd({
          lemma,
          surface: payload.token.surface.trim() || lemma,
          reading: payload.token.reading.trim(),
          pos: payload.token.pos.trim(),
          meaning_summary: payload.primaryMeaning.trim(),
          ai_note: payload.aiExplanation?.trim() || null,
          example_sentence_ja: payload.sentenceContext.textJa,
          example_translation: payload.sentenceContext.translation ?? null,
          source_utterance_id: payload.sentenceContext.utteranceId,
          duplicate_strategy: "update_existing",
        });
      } catch (err) {
        onNotice(null, `收藏生词失败：${parseAppError(err).message}`);
        throw err;
      }
      onNotice(`已收藏「${lemma}」至生词本`, null);
      void onVocabMutated().catch(() => {});
      return true;
    },
    [onNotice, onVocabMutated],
  );

  const selectedToken: ActiveHistoryTokenSelection | null = activeLookup
    ? {
        utteranceId: activeLookup.utterance.id,
        tokenIndex: activeLookup.tokenIndex,
      }
    : null;

  const lookupSentenceContext: WordLookupSentenceContext | null = useMemo(() => {
    if (!activeLookup) return null;
    return {
      utteranceId: activeLookup.utterance.id,
      textJa: activeLookup.utterance.text_ja,
      translation: activeLookup.utterance.translation,
      sessionId: activeLookup.utterance.session_id,
      timestampMs: activeLookup.utterance.timestamp_ms,
      hasAudioClip: activeLookup.utterance.has_audio_clip,
      tokenIndex: activeLookup.tokenIndex,
    };
  }, [activeLookup]);

  const shouldIgnoreOutsideClick = useCallback((target: EventTarget | null) => {
    if (!(target instanceof Element)) return false;
    return Boolean(
      target.closest("[data-review-subtitle-tokens] [role='button']"),
    );
  }, []);

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-hidden">
      {/* Compact Search Bar */}
      <div className="flex shrink-0 flex-wrap items-center gap-2">
        <div className="min-w-[200px] flex-1">
          <Input
            value={searchQuery}
            onChange={(e) => {
              const nextVal = e.target.value;
              setSearchQuery(nextVal);
              setSearchOpen(Boolean(nextVal.trim()));
            }}
            onFocus={() => {
              if (searchQuery.trim()) setSearchOpen(true);
            }}
            placeholder="检索日语原文或中文译文…"
            aria-label="检索历史字幕"
            leading={<Search className="h-3.5 w-3.5" strokeWidth={1.5} />}
            trailing={
              searchQuery ? (
                <button
                  type="button"
                  aria-label="清空搜索"
                  onClick={() => {
                    searchSeqRef.current += 1;
                    setSearchQuery("");
                    setSearchHits([]);
                    setSearchOpen(false);
                    setSearchLoading(false);
                  }}
                  className="rounded p-0.5 text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                >
                  <X className="h-3.5 w-3.5" strokeWidth={1.5} />
                </button>
              ) : undefined
            }
          />
        </div>

        <SegmentedTabs<SearchScope>
          aria-label="搜索范围"
          variant="control"
          value={searchScope}
          onChange={(nextScope) => {
            setSearchScope(nextScope);
            if (searchQuery.trim()) setSearchOpen(true);
          }}
          items={[
            { value: "all", label: "全部会话" },
            { value: "current", label: "当前会话" },
          ]}
        />

        <IconButton
          subtle
          size="md"
          aria-label="刷新会话历史"
          title="刷新会话列表"
          disabled={loadingSessions}
          onClick={() => void loadSessions(false)}
        >
          <RefreshCw
            className={`h-3.5 w-3.5 ${loadingSessions ? "animate-spin" : ""}`}
            strokeWidth={1.5}
          />
        </IconButton>
      </div>

      {/* Inline Search Results Drawer */}
      {searchOpen && searchQuery.trim() && (
        <div className="kl-pop-in flex max-h-[240px] shrink-0 flex-col overflow-hidden rounded-[var(--radius-panel)] border border-[var(--border-strong)] bg-[var(--bg-surface)]">
          <div className="flex items-center justify-between border-b border-[var(--border-subtle)] px-3.5 py-2 text-xs">
            <span className="kl-tabular font-medium text-[var(--text-secondary)]">
              {searchLoading
                ? "正在检索…"
                : `找到 ${searchHits.length} 条匹配字幕`}
            </span>
            <button
              type="button"
              onClick={() => setSearchOpen(false)}
              className="text-[11.5px] text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
            >
              收起结果
            </button>
          </div>
          {searchHits.length === 0 && !searchLoading ? (
            <div className="px-4 py-6 text-center text-xs text-[var(--text-muted)]">
              未找到包含「{searchQuery.trim()}」的字幕记录
            </div>
          ) : (
            <ScrollArea className="divide-y divide-[var(--border-subtle)]">
              {searchHits.map((hit) => (
                <button
                  key={`${hit.utterance.session_id}-${hit.utterance.id}`}
                  type="button"
                  onClick={() => void handleJumpToHit(hit)}
                  className="flex w-full flex-col gap-1 px-3.5 py-2.5 text-left transition-colors duration-[130ms] hover:bg-[var(--bg-subtle)] cursor-pointer"
                >
                  <div className="flex items-center justify-between gap-2 text-[11px] text-[var(--text-muted)]">
                    <span className="truncate font-medium text-[var(--text-secondary)]">
                      {hit.session_title}
                    </span>
                    <span className="kl-tabular kl-font-mono shrink-0">
                      {formatUtteranceTimestamp(
                        hit.utterance.timestamp_ms,
                        hit.session_started_at,
                      )}
                    </span>
                  </div>
                  <p className="kl-font-jp truncate text-[13px] text-[var(--text-primary)]">
                    <SearchHitHighlight
                      text={hit.utterance.text_ja}
                      query={searchQuery}
                    />
                  </p>
                  {hit.utterance.translation && (
                    <p className="truncate text-xs text-[var(--text-secondary)]">
                      <SearchHitHighlight
                        text={hit.utterance.translation}
                        query={searchQuery}
                      />
                    </p>
                  )}
                </button>
              ))}
            </ScrollArea>
          )}
        </div>
      )}

      {/* Main Responsive 2-Column Split: Session List + Utterance Timeline */}
      {sessions.length === 0 && !loadingSessions ? (
        <div className="flex min-h-0 flex-1 items-center justify-center">
          <EmptyState
            className="w-full max-w-md"
            icon={<History className="h-4 w-4" strokeWidth={1.5} />}
            title={
              isTauriRuntime()
                ? "暂无会话历史记录"
                : "会话历史（桌面端可用）"
            }
            description={
              isTauriRuntime()
                ? "在「实时」页面开启音频捕获后，系统会自动按场次保存双语字幕与原句音频切片，随时可回来检索与回听。"
                : "当前为浏览器预览模式；启动桌面端后可查看本地 SQLite 会话记录与原声切片。"
            }
          />
        </div>
      ) : (
        <div className="grid min-h-0 flex-1 grid-cols-1 gap-3 overflow-hidden md:grid-cols-[276px_minmax(0,1fr)]">
          {/* Left Rail: Session List */}
          <aside
            className={`flex min-h-0 flex-col overflow-hidden rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] ${
              narrowPane === "detail" ? "hidden md:flex" : "flex"
            }`}
          >
            <div className="flex shrink-0 items-center justify-between border-b border-[var(--border-subtle)] px-3.5 py-2.5">
              <span className="text-xs font-medium text-[var(--text-secondary)]">
                会话列表
              </span>
              <span className="kl-tabular text-[11px] text-[var(--text-muted)]">
                {sessions.length} 场
              </span>
            </div>

            <ScrollArea className="min-h-0 flex-1 divide-y divide-[var(--border-subtle)]">
              {sessions.map((sess) => {
                const isSelected = sess.id === selectedSessionId;
                const isRenaming = renamingSessionId === sess.id;

                return (
                  <div
                    key={sess.id}
                    role="button"
                    tabIndex={0}
                    onClick={() => {
                      if (isRenaming) return;
                      setSelectedSessionId(sess.id);
                      setNarrowPane("detail");
                    }}
                    onKeyDown={(e) => {
                      if (e.target !== e.currentTarget) return;
                      if (isRenaming) return;
                      if (e.key === "Enter" || e.key === " ") {
                        e.preventDefault();
                        setSelectedSessionId(sess.id);
                        setNarrowPane("detail");
                      }
                    }}
                    className={`group relative flex flex-col gap-1.5 px-3.5 py-2.5 text-left transition-colors duration-[130ms] cursor-pointer ${
                      isSelected
                        ? "bg-[var(--accent-soft)]"
                        : "hover:bg-[var(--bg-subtle)]"
                    }`}
                  >
                    {isRenaming ? (
                      <div
                        className="flex items-center gap-1"
                        onClick={(e) => e.stopPropagation()}
                      >
                        <input
                          autoFocus
                          value={renameDraft}
                          disabled={renameSaving}
                          onChange={(e) => setRenameDraft(e.target.value)}
                          onKeyDown={(e) => {
                            if (
                              e.nativeEvent.isComposing ||
                              e.keyCode === 229
                            ) {
                              return;
                            }
                            if (e.key === "Enter") {
                              e.preventDefault();
                              void commitRename();
                            }
                            if (e.key === "Escape") {
                              e.preventDefault();
                              cancelRename();
                            }
                          }}
                          className="h-7 min-w-0 flex-1 rounded-[var(--radius-control)] border border-[var(--accent-border)] bg-[var(--bg-surface)] px-2 text-xs text-[var(--text-primary)] focus:outline-none"
                        />
                        <IconButton
                          size="sm"
                          aria-label="保存会话名称"
                          disabled={renameSaving}
                          onClick={() => void commitRename()}
                          className="!h-6 !w-6"
                        >
                          <Check className="h-3.5 w-3.5" strokeWidth={1.6} />
                        </IconButton>
                        <IconButton
                          size="sm"
                          aria-label="取消重命名"
                          onClick={cancelRename}
                          className="!h-6 !w-6"
                        >
                          <X className="h-3.5 w-3.5" strokeWidth={1.5} />
                        </IconButton>
                      </div>
                    ) : (
                      <div className="flex items-start justify-between gap-1.5">
                        <p
                          className={`truncate text-[13px] font-medium leading-snug ${
                            isSelected
                              ? "text-[var(--accent-text)]"
                              : "text-[var(--text-primary)]"
                          }`}
                        >
                          {sess.title}
                        </p>
                        <div
                          className="flex shrink-0 items-center gap-0.5 opacity-0 transition-opacity duration-[130ms] group-hover:opacity-100 focus-within:opacity-100"
                          onClick={(e) => e.stopPropagation()}
                        >
                          <IconButton
                            size="sm"
                            aria-label={`重命名会话 ${sess.title}`}
                            title="重命名"
                            onClick={() => startRename(sess)}
                            className="!h-6 !w-6"
                          >
                            <Pencil className="h-3 w-3" strokeWidth={1.5} />
                          </IconButton>
                          <IconButton
                            size="sm"
                            aria-label={`删除会话 ${sess.title}`}
                            title="删除会话"
                            onClick={() => setDeleteTarget(sess)}
                            className="!h-6 !w-6 hover:!text-[var(--status-danger)]"
                          >
                            <Trash2 className="h-3 w-3" strokeWidth={1.5} />
                          </IconButton>
                        </div>
                      </div>
                    )}

                    <div className="flex flex-wrap items-center gap-x-2 gap-y-1 text-[11px] text-[var(--text-muted)]">
                      <span className="kl-tabular inline-flex items-center gap-1">
                        <Clock className="h-3 w-3" strokeWidth={1.5} />
                        {formatSessionDateTime(sess.started_at)}
                      </span>
                      <span className="kl-tabular">
                        {formatSessionDuration(sess.started_at, sess.ended_at)}
                      </span>
                    </div>

                    <div className="flex items-center justify-between gap-2">
                      <Badge
                        tone="neutral"
                        className="!px-2 !py-0 !text-[10.5px]"
                      >
                        {formatSourceModeLabel(sess.source_mode)}
                      </Badge>
                      <span className="kl-tabular text-[11px] text-[var(--text-muted)]">
                        {sess.utterance_count} 句
                      </span>
                    </div>
                  </div>
                );
              })}

              {hasMoreSessions && (
                <div className="p-2.5 text-center">
                  <Button
                    size="sm"
                    variant="ghost"
                    loading={loadingSessions}
                    onClick={() => void loadSessions(true)}
                  >
                    加载更早会话
                  </Button>
                </div>
              )}
            </ScrollArea>
          </aside>

          {/* Right Pane: Bilingual Ruby Utterance Timeline */}
          <section
            className={`flex min-h-0 flex-col overflow-hidden rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] ${
              narrowPane === "list" ? "hidden md:flex" : "flex"
            }`}
          >
            {selectedSession ? (
              <>
                <header className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-4 py-2.5">
                  <div className="flex min-w-0 items-center gap-2">
                    <IconButton
                      size="sm"
                      aria-label="返回会话列表"
                      onClick={() => setNarrowPane("list")}
                      className="md:hidden"
                    >
                      <ArrowLeft className="h-3.5 w-3.5" strokeWidth={1.5} />
                    </IconButton>
                    <div className="min-w-0">
                      <h2 className="truncate text-[13.5px] font-semibold text-[var(--text-primary)]">
                        {selectedSession.title}
                      </h2>
                      <div className="mt-0.5 flex flex-wrap items-center gap-x-2 gap-y-0.5 text-[11px] text-[var(--text-muted)]">
                        <span className="kl-tabular">
                          {formatSessionDateTime(selectedSession.started_at)}
                        </span>
                        <span className="kl-tabular">
                          {formatSessionDuration(
                            selectedSession.started_at,
                            selectedSession.ended_at,
                          )}
                        </span>
                        {selectedSession.source_label && (
                          <span className="max-w-[180px] truncate">
                            · {selectedSession.source_label}
                          </span>
                        )}
                        {selectedSession.asr_provider && (
                          <span>
                            ·{" "}
                            {formatAsrProviderLabel(
                              selectedSession.asr_provider,
                            )}
                          </span>
                        )}
                      </div>
                    </div>
                  </div>

                  <div className="flex shrink-0 items-center gap-1.5">
                    <Button
                      size="sm"
                      variant="ghost"
                      active={showFurigana}
                      onClick={() => setShowFurigana((v) => !v)}
                    >
                      假名
                    </Button>
                    <Button
                      size="sm"
                      variant="secondary"
                      leftIcon={
                        <Download className="h-3.5 w-3.5" strokeWidth={1.5} />
                      }
                      onClick={() => setExportOpen(true)}
                    >
                      导出
                    </Button>
                  </div>
                </header>

                {loadingUtterances ? (
                  <div className="flex min-h-0 flex-1 items-center justify-center text-xs text-[var(--text-muted)]">
                    正在加载字幕时间轴…
                  </div>
                ) : utterancesError ? (
                  <div className="flex min-h-0 flex-1 items-center justify-center p-6">
                    <EmptyState
                      title="加载会话字幕失败"
                      description={utterancesError}
                      action={
                        <Button
                          size="sm"
                          variant="secondary"
                          onClick={() =>
                            void loadSessionUtterances(selectedSession.id)
                          }
                        >
                          重试加载
                        </Button>
                      }
                    />
                  </div>
                ) : utterances.length === 0 ? (
                  <div className="flex min-h-0 flex-1 items-center justify-center p-6">
                    <EmptyState
                      title="该场会话暂无字幕记录"
                      description="未能检索到已保存的定稿字幕。"
                    />
                  </div>
                ) : (
                  <HistoryTimelineList
                    sessionId={selectedSession.id}
                    sessionStartedAt={selectedSession.started_at}
                    utterances={utterances}
                    totalCount={selectedSession.utterance_count}
                    hasMore={hasMoreUtterances}
                    loadingMore={loadingMoreUtterances}
                    showFurigana={showFurigana}
                    highlightQuery={searchQuery}
                    highlightedUtteranceId={highlightedUtteranceId}
                    jumpRequest={jumpRequest}
                    selectedToken={selectedToken}
                    audioPlayer={audioPlayer}
                    onLoadMore={() => void handleLoadMoreUtterances()}
                    onTokenClick={handleTokenClick}
                  />
                )}
              </>
            ) : (
              <div className="flex min-h-0 flex-1 items-center justify-center p-6">
                <EmptyState
                  title="选择左侧会话查看时间轴"
                  description="点击任意历史场次，即可浏览带假名的双语记录、回放原声并点词收藏。"
                />
              </div>
            )}
          </section>
        </div>
      )}

      {/* Delete Confirmation Dialog */}
      <Dialog
        open={deleteTarget !== null}
        onClose={() => !deleting && setDeleteTarget(null)}
        title="确认删除会话"
        description="删除后无法恢复该场会话记录及其临时音频缓存；已收藏至生词本的永久例句音频不受影响。"
        footer={
          <>
            <Button
              variant="ghost"
              size="sm"
              disabled={deleting}
              onClick={() => setDeleteTarget(null)}
            >
              取消
            </Button>
            <Button
              variant="danger"
              size="sm"
              loading={deleting}
              onClick={() => void confirmDeleteSession()}
            >
              确认删除
            </Button>
          </>
        }
      >
        {deleteTarget && (
          <p className="text-[13px] text-[var(--text-primary)]">
            即将删除会话「
            <span className="font-semibold">{deleteTarget.title}</span>」（共{" "}
            <span className="kl-tabular">{deleteTarget.utterance_count}</span>{" "}
            句）。
          </p>
        )}
      </Dialog>

      {/* Export Dialog */}
      <HistoryExportDialog
        open={exportOpen}
        session={selectedSession}
        appDataDir={appDataDir}
        onClose={() => setExportOpen(false)}
        onPickSavePath={onPickSavePath}
        onNotice={onNotice}
      />

      {/* Unified Workbench Word Lookup Popover */}
      <WordLookupPopover
        open={activeLookup !== null}
        anchorRect={activeLookup?.anchorRect ?? null}
        token={activeLookup?.token ?? null}
        sentenceContext={lookupSentenceContext}
        mode="workbench"
        onClose={closeLookup}
        onSaveVocab={handleSaveVocab}
        shouldIgnoreOutsideClick={shouldIgnoreOutsideClick}
        onOpenDictionarySettings={
          onNavigateSettings
            ? () => {
                closeLookup();
                onNavigateSettings();
              }
            : undefined
        }
      />
    </div>
  );
}
