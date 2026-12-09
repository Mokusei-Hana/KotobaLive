import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  BookOpen,
  Check,
  CheckSquare,
  Download,
  Loader2,
  RotateCcw,
  Save,
  Search,
  Send,
  Square,
  Trash2,
  Volume2,
  VolumeX,
  X,
} from "lucide-react";
import {
  Badge,
  Button,
  Dialog,
  EmptyState,
  IconButton,
  Input,
  ScrollArea,
  Select,
} from "@/design-system";
import {
  type VocabItem,
  type VocabListFilter,
  type VocabState,
  type VocabStats,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import { AnkiConnectDialog } from "./AnkiConnectDialog";
import { VocabExportTsvDialog } from "./VocabExportTsvDialog";
import {
  type AudioClipPlayer,
  formatDueTimeLabel,
  getVocabStateMeta,
  isTauriRuntime,
  parseTagsInput,
} from "./reviewUtils";

type MasteryFilterValue = "all" | "due" | VocabState;

interface VocabEditorDraft {
  lemma: string;
  reading: string;
  pos: string;
  meaning_summary: string;
  ai_note: string;
  example_sentence_ja: string;
  example_translation: string;
  tagsText: string;
}

export interface VocabViewProps {
  stats: VocabStats | null;
  appDataDir?: string;
  audioPlayer: AudioClipPlayer;
  onVocabMutated: () => Promise<void>;
  onNotice: (status: string | null, error?: string | null) => void;
  onPickSavePath?: (opts: {
    defaultName: string;
    extension: string;
  }) => Promise<string | null>;
}

const VOCAB_PAGE_SIZE = 100;

const MASTERY_FILTER_OPTIONS: { value: MasteryFilterValue; label: string }[] = [
  { value: "all", label: "全部状态" },
  { value: "due", label: "今日待复习" },
  { value: "new", label: "新词" },
  { value: "learning", label: "学习中" },
  { value: "review", label: "复习中" },
  { value: "relearning", label: "重学中" },
];

function itemToDraft(item: VocabItem): VocabEditorDraft {
  return {
    lemma: item.lemma,
    reading: item.reading,
    pos: item.pos,
    meaning_summary: item.meaning_summary,
    ai_note: item.ai_note ?? "",
    example_sentence_ja: item.example_sentence_ja,
    example_translation: item.example_translation ?? "",
    tagsText: item.tags.join(" "),
  };
}

function draftsEqual(a: VocabEditorDraft, b: VocabEditorDraft): boolean {
  return (
    a.lemma === b.lemma &&
    a.reading === b.reading &&
    a.pos === b.pos &&
    a.meaning_summary === b.meaning_summary &&
    a.ai_note === b.ai_note &&
    a.example_sentence_ja === b.example_sentence_ja &&
    a.example_translation === b.example_translation &&
    a.tagsText === b.tagsText
  );
}

export function VocabView({
  stats,
  appDataDir,
  audioPlayer,
  onVocabMutated,
  onNotice,
  onPickSavePath,
}: VocabViewProps) {
  const [items, setItems] = useState<VocabItem[]>([]);
  const [knownTags, setKnownTags] = useState<string[]>([]);
  const [loading, setLoading] = useState(false);
  const [loadingMore, setLoadingMore] = useState(false);
  const [hasMore, setHasMore] = useState(false);

  // Filters
  const [query, setQuery] = useState("");
  const [debouncedQuery, setDebouncedQuery] = useState("");
  const [masteryFilter, setMasteryFilter] = useState<MasteryFilterValue>("all");
  const [tagFilter, setTagFilter] = useState("");

  // Selection & responsive detail pane
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [checkedIds, setCheckedIds] = useState<Set<string>>(() => new Set());
  const [narrowPane, setNarrowPane] = useState<"list" | "detail">("list");

  // Detail editor state
  const [draft, setDraft] = useState<VocabEditorDraft | null>(null);
  const [saving, setSaving] = useState(false);

  // Dialogs
  const [deleteTarget, setDeleteTarget] = useState<VocabItem | null>(null);
  const [deleting, setDeleting] = useState(false);
  const [ankiOpen, setAnkiOpen] = useState(false);
  const [ankiModalTargetIds, setAnkiModalTargetIds] = useState<string[]>([]);
  const [ankiModalDescription, setAnkiModalDescription] = useState("");
  const [loadingAnkiIds, setLoadingAnkiIds] = useState(false);
  const [tsvOpen, setTsvOpen] = useState(false);

  const mountedRef = useRef(true);
  const listSeqRef = useRef(0);
  const ankiPrepSeqRef = useRef(0);
  const loadedOffsetRef = useRef(0);
  const loadingRef = useRef(false);
  const loadingMoreRef = useRef(false);
  const itemsRef = useRef<VocabItem[]>(items);
  itemsRef.current = items;

  const draftItemIdRef = useRef<string | null>(null);
  const draftRevisionRef = useRef(0);
  const draftRef = useRef<VocabEditorDraft | null>(draft);
  draftRef.current = draft;
  const syncedDraftRef = useRef<VocabEditorDraft | null>(null);

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      listSeqRef.current += 1;
      ankiPrepSeqRef.current += 1;
    };
  }, []);

  useEffect(() => {
    const timer = window.setTimeout(() => setDebouncedQuery(query.trim()), 200);
    return () => window.clearTimeout(timer);
  }, [query]);

  // Pure filter without pagination fields (passed cleanly to TSV export & Anki ID lookup).
  const baseFilter: VocabListFilter = useMemo(() => {
    const filter: VocabListFilter = {};
    if (debouncedQuery) filter.query = debouncedQuery;
    if (tagFilter) filter.tag = tagFilter;
    if (masteryFilter === "due") {
      filter.due_only = true;
    } else if (masteryFilter !== "all") {
      filter.state = masteryFilter;
    }
    return filter;
  }, [debouncedQuery, masteryFilter, tagFilter]);

  const hasActiveFilter = Boolean(
    debouncedQuery || tagFilter || masteryFilter !== "all",
  );

  const loadVocabList = useCallback(
    async (mode: "reset" | "refresh" | "append" = "reset") => {
      if (!isTauriRuntime()) return;

      if (mode === "append") {
        if (loadingRef.current || loadingMoreRef.current || !hasMore) return;
        const seq = listSeqRef.current;
        const offset = loadedOffsetRef.current;
        loadingMoreRef.current = true;
        setLoadingMore(true);
        try {
          const page = await ipc.vocabList({
            ...baseFilter,
            limit: VOCAB_PAGE_SIZE,
            offset,
          });
          if (
            !mountedRef.current ||
            listSeqRef.current !== seq ||
            offset !== loadedOffsetRef.current
          ) {
            return;
          }
          loadedOffsetRef.current = offset + page.length;
          setHasMore(page.length >= VOCAB_PAGE_SIZE);
          setItems((prev) => {
            const seen = new Set(prev.map((i) => i.id));
            const deduped = page.filter((i) => !seen.has(i.id));
            return [...prev, ...deduped];
          });
        } catch (err) {
          if (!mountedRef.current || listSeqRef.current !== seq) return;
          onNotice(null, `加载更多生词失败：${parseAppError(err).message}`);
        } finally {
          if (mountedRef.current && listSeqRef.current === seq) {
            loadingMoreRef.current = false;
            setLoadingMore(false);
          }
        }
        return;
      }

      const seq = ++listSeqRef.current;
      loadingRef.current = true;
      loadingMoreRef.current = false;
      setLoadingMore(false);
      setLoading(true);
      const limit =
        mode === "refresh"
          ? Math.min(5000, Math.max(VOCAB_PAGE_SIZE, loadedOffsetRef.current))
          : VOCAB_PAGE_SIZE;

      try {
        const [list, allTags] = await Promise.all([
          ipc.vocabList({ ...baseFilter, limit, offset: 0 }),
          ipc.vocabListTags().catch(() => null),
        ]);
        if (!mountedRef.current || listSeqRef.current !== seq) return;
        loadedOffsetRef.current = list.length;
        setHasMore(list.length >= limit);
        setItems(list);
        if (allTags !== null) {
          setKnownTags(allTags);
        } else {
          setKnownTags((prev) => {
            const merged = new Set(prev);
            for (const item of list) {
              for (const t of item.tags) {
                if (t.trim()) merged.add(t.trim());
              }
            }
            return Array.from(merged).sort((a, b) => a.localeCompare(b));
          });
        }
        setSelectedId((curr) => {
          if (curr && list.some((i) => i.id === curr)) return curr;
          return list[0]?.id ?? null;
        });
        // Keep only still-visible checked IDs
        setCheckedIds((prev) => {
          if (prev.size === 0) return prev;
          const visibleIds = new Set(list.map((i) => i.id));
          const next = new Set<string>();
          prev.forEach((id) => {
            if (visibleIds.has(id)) next.add(id);
          });
          return next;
        });
      } catch (err) {
        if (!mountedRef.current || listSeqRef.current !== seq) return;
        onNotice(null, `加载生词本失败：${parseAppError(err).message}`);
      } finally {
        if (mountedRef.current && listSeqRef.current === seq) {
          loadingRef.current = false;
          setLoading(false);
        }
      }
    },
    [baseFilter, hasMore, onNotice],
  );

  // Trigger fresh page load only when filter changes (not when `hasMore` toggles),
  // and invalidate any in-flight Anki target ID lookup from the previous filter.
  useEffect(() => {
    ankiPrepSeqRef.current += 1;
    setLoadingAnkiIds(false);
    void loadVocabList("reset");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [baseFilter]);

  const selectedItem = useMemo(
    () => items.find((i) => i.id === selectedId) ?? null,
    [items, selectedId],
  );

  const updateDraft = useCallback(
    (updater: (prev: VocabEditorDraft) => VocabEditorDraft) => {
      draftRevisionRef.current += 1;
      setDraft((prev) => {
        const next = prev ? updater(prev) : prev;
        draftRef.current = next;
        return next;
      });
    },
    [],
  );

  // Rebuild draft strictly on selectedId switch or clean sync; preserve dirty draft
  // across background refreshes (e.g. Anki push) and in-flight edits during save.
  useEffect(() => {
    if (!selectedItem) {
      draftItemIdRef.current = null;
      syncedDraftRef.current = null;
      draftRef.current = null;
      setDraft(null);
      return;
    }
    const nextFromItem = itemToDraft(selectedItem);
    if (draftItemIdRef.current !== selectedItem.id) {
      draftItemIdRef.current = selectedItem.id;
      syncedDraftRef.current = nextFromItem;
      draftRevisionRef.current += 1;
      draftRef.current = nextFromItem;
      setDraft(nextFromItem);
      return;
    }
    const currentlyDirty =
      draftRef.current !== null &&
      syncedDraftRef.current !== null &&
      !draftsEqual(draftRef.current, syncedDraftRef.current);
    syncedDraftRef.current = nextFromItem;
    if (!currentlyDirty) {
      draftRef.current = nextFromItem;
      setDraft(nextFromItem);
    }
  }, [selectedItem]);

  const isDirty = useMemo(() => {
    if (!selectedItem || !draft) return false;
    return !draftsEqual(draft, itemToDraft(selectedItem));
  }, [draft, selectedItem]);

  const handleSaveEdit = async () => {
    if (!selectedItem || !draft || saving) return;
    if (!draft.lemma.trim()) {
      onNotice(null, "词典原型不能为空。");
      return;
    }
    if (!isTauriRuntime()) {
      onNotice(null, "浏览器预览模式无法保存修改。");
      return;
    }

    const targetId = selectedItem.id;
    const submittedRevision = draftRevisionRef.current;
    const submittedDraft = draft;
    listSeqRef.current += 1;
    loadingRef.current = false;
    loadingMoreRef.current = false;
    setLoading(false);
    setLoadingMore(false);
    setSaving(true);
    try {
      const updated = await ipc.vocabUpdate(targetId, {
        lemma: submittedDraft.lemma.trim(),
        reading: submittedDraft.reading.trim(),
        pos: submittedDraft.pos.trim(),
        meaning_summary: submittedDraft.meaning_summary.trim(),
        ai_note: submittedDraft.ai_note.trim(),
        example_sentence_ja: submittedDraft.example_sentence_ja.trim(),
        example_translation: submittedDraft.example_translation.trim(),
        tags: parseTagsInput(submittedDraft.tagsText),
      });
      if (!mountedRef.current) return;
      listSeqRef.current += 1;
      const savedDraft = itemToDraft(updated);
      if (draftItemIdRef.current === updated.id) {
        syncedDraftRef.current = savedDraft;
        if (draftRevisionRef.current === submittedRevision) {
          draftRef.current = savedDraft;
          setDraft(savedDraft);
        }
      }
      setItems((prev) =>
        prev.map((item) => (item.id === updated.id ? updated : item)),
      );
      void ipc
        .vocabListTags()
        .then((allTags) => {
          if (mountedRef.current) setKnownTags(allTags);
        })
        .catch(() => {
          if (!mountedRef.current) return;
          setKnownTags((prev) => {
            const merged = new Set([...prev, ...updated.tags]);
            return Array.from(merged).sort((a, b) => a.localeCompare(b));
          });
        });
      await onVocabMutated();
      onNotice(`已保存「${updated.lemma}」`, null);
    } catch (err) {
      if (mountedRef.current) {
        onNotice(null, `保存生词失败：${parseAppError(err).message}`);
      }
    } finally {
      if (mountedRef.current) {
        setSaving(false);
      }
    }
  };

  const confirmDelete = async () => {
    if (!deleteTarget) return;
    const id = deleteTarget.id;
    if (!isTauriRuntime()) {
      setDeleteTarget(null);
      return;
    }
    listSeqRef.current += 1;
    loadingRef.current = false;
    loadingMoreRef.current = false;
    setLoading(false);
    setLoadingMore(false);
    setDeleting(true);
    try {
      await audioPlayer.stop();
      await ipc.vocabDelete(id);
      if (!mountedRef.current) return;
      listSeqRef.current += 1;
      loadedOffsetRef.current = Math.max(0, loadedOffsetRef.current - 1);
      const remaining = itemsRef.current.filter((item) => item.id !== id);
      setItems(remaining);
      if (selectedId === id) {
        setSelectedId(remaining[0]?.id ?? null);
        setNarrowPane("list");
      }
      setCheckedIds((prev) => {
        const next = new Set(prev);
        next.delete(id);
        return next;
      });
      setDeleteTarget(null);
      void ipc
        .vocabListTags()
        .then((allTags) => {
          if (mountedRef.current) setKnownTags(allTags);
        })
        .catch(() => {});
      await onVocabMutated();
      onNotice("已删除该生词", null);
    } catch (err) {
      if (mountedRef.current) {
        onNotice(null, `删除生词失败：${parseAppError(err).message}`);
      }
    } finally {
      if (mountedRef.current) {
        setDeleting(false);
      }
    }
  };

  const toggleCheck = (id: string) => {
    setCheckedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) {
        next.delete(id);
      } else {
        next.add(id);
      }
      return next;
    });
  };

  const allChecked = items.length > 0 && checkedIds.size === items.length;
  const toggleCheckAll = () => {
    if (allChecked) {
      setCheckedIds(new Set());
    } else {
      setCheckedIds(new Set(items.map((i) => i.id)));
    }
  };

  const handleOpenAnki = useCallback(async () => {
    if (checkedIds.size > 0) {
      setAnkiModalTargetIds(Array.from(checkedIds));
      setAnkiModalDescription("将推送已勾选的生词条目");
      setAnkiOpen(true);
      return;
    }
    const desc = hasActiveFilter
      ? "未单独勾选，将推送当前筛选条件的全部匹配生词"
      : "未单独勾选，将推送生词本中的全部生词";
    if (!isTauriRuntime() || !hasMore) {
      setAnkiModalTargetIds(items.map((i) => i.id));
      setAnkiModalDescription(desc);
      setAnkiOpen(true);
      return;
    }
    const prepSeq = ++ankiPrepSeqRef.current;
    setLoadingAnkiIds(true);
    try {
      const allIds = await ipc.vocabListIds(baseFilter);
      if (!mountedRef.current || ankiPrepSeqRef.current !== prepSeq) return;
      setAnkiModalTargetIds(allIds);
      setAnkiModalDescription(desc);
      setAnkiOpen(true);
    } catch (err) {
      if (mountedRef.current && ankiPrepSeqRef.current === prepSeq) {
        onNotice(null, `获取待推送生词列表失败：${parseAppError(err).message}`);
      }
    } finally {
      if (mountedRef.current && ankiPrepSeqRef.current === prepSeq) {
        setLoadingAnkiIds(false);
      }
    }
  }, [baseFilter, checkedIds, hasActiveFilter, hasMore, items, onNotice]);

  const tagSelectOptions = useMemo(
    () => [
      { value: "", label: "全部标签" },
      ...knownTags.map((t) => ({ value: t, label: `#${t}` })),
    ],
    [knownTags],
  );

  return (
    <div className="flex min-h-0 flex-1 flex-col gap-3 overflow-hidden">
      {/* Compact Toolbar + Single-Line Restrained Stats */}
      <div className="flex shrink-0 flex-wrap items-center justify-between gap-2">
        <div className="flex min-w-0 flex-1 flex-wrap items-center gap-2">
          <div className="min-w-[180px] flex-1 sm:max-w-[260px]">
            <Input
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="搜索词形、读音、释义或例句…"
              aria-label="搜索生词"
              leading={<Search className="h-3.5 w-3.5" strokeWidth={1.5} />}
              trailing={
                query ? (
                  <button
                    type="button"
                    aria-label="清空搜索"
                    onClick={() => setQuery("")}
                    className="rounded p-0.5 text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                  >
                    <X className="h-3.5 w-3.5" strokeWidth={1.5} />
                  </button>
                ) : undefined
              }
            />
          </div>

          <div className="w-[126px]">
            <Select
              aria-label="按掌握状态筛选"
              value={masteryFilter}
              options={MASTERY_FILTER_OPTIONS}
              onChange={(e) =>
                setMasteryFilter(e.target.value as MasteryFilterValue)
              }
            />
          </div>

          {knownTags.length > 0 && (
            <div className="w-[124px]">
              <Select
                aria-label="按标签筛选"
                value={tagFilter}
                options={tagSelectOptions}
                onChange={(e) => setTagFilter(e.target.value)}
              />
            </div>
          )}
        </div>

        <div className="flex shrink-0 flex-wrap items-center gap-2">
          <span className="kl-tabular hidden text-xs text-[var(--text-muted)] lg:inline">
            总词数 {stats?.total ?? items.length} · 今日待复习{" "}
            {stats?.due_count ?? 0} · 已掌握 {stats?.mastered_count ?? 0}
          </span>

          <Button
            size="sm"
            variant="secondary"
            loading={loadingAnkiIds}
            leftIcon={<Send className="h-3.5 w-3.5" strokeWidth={1.5} />}
            onClick={() => void handleOpenAnki()}
            disabled={items.length === 0 || loadingAnkiIds}
          >
            {checkedIds.size > 0 ? `推送 Anki (${checkedIds.size})` : "推送 Anki"}
          </Button>

          <Button
            size="sm"
            variant="secondary"
            leftIcon={<Download className="h-3.5 w-3.5" strokeWidth={1.5} />}
            onClick={() => setTsvOpen(true)}
            disabled={items.length === 0 && !stats?.total}
          >
            导出 TSV
          </Button>
        </div>
      </div>

      {/* Narrow-screen single-line stats */}
      <div className="kl-tabular shrink-0 text-[11.5px] text-[var(--text-muted)] lg:hidden">
        总词数 {stats?.total ?? items.length} · 今日待复习{" "}
        {stats?.due_count ?? 0} · 已掌握 {stats?.mastered_count ?? 0}
      </div>

      {/* Main Split: Compact Vocab List + Detail Editor */}
      {items.length === 0 && !loading ? (
        <div className="flex min-h-0 flex-1 items-center justify-center">
          <EmptyState
            className="w-full max-w-md"
            icon={<BookOpen className="h-4 w-4" strokeWidth={1.5} />}
            title={
              hasActiveFilter
                ? "没有符合筛选条件的生词"
                : isTauriRuntime()
                  ? "生词本还是空的"
                  : "生词本（桌面端可用）"
            }
            description={
              hasActiveFilter
                ? "试试放宽关键词、状态或标签筛选条件。"
                : "在悬浮字幕、实时台或「会话历史」中点击任意日语词查词，一键收藏后会自动保留原句语境与原声音频。"
            }
            action={
              hasActiveFilter ? (
                <Button
                  size="sm"
                  variant="secondary"
                  onClick={() => {
                    setQuery("");
                    setMasteryFilter("all");
                    setTagFilter("");
                  }}
                >
                  重置筛选
                </Button>
              ) : undefined
            }
          />
        </div>
      ) : (
        <div className="grid min-h-0 flex-1 grid-cols-1 gap-3 overflow-hidden md:grid-cols-[minmax(280px,340px)_minmax(0,1fr)]">
          {/* Left: Compact Vocab List with Multi-Select */}
          <aside
            className={`flex min-h-0 flex-col overflow-hidden rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] ${
              narrowPane === "detail" ? "hidden md:flex" : "flex"
            }`}
          >
            <div className="flex shrink-0 items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-3 py-2">
              <button
                type="button"
                onClick={toggleCheckAll}
                className="inline-flex items-center gap-1.5 text-xs text-[var(--text-secondary)] hover:text-[var(--text-primary)] cursor-pointer"
              >
                {allChecked ? (
                  <CheckSquare
                    className="h-3.5 w-3.5 text-[var(--accent-text)]"
                    strokeWidth={1.5}
                  />
                ) : (
                  <Square
                    className="h-3.5 w-3.5 text-[var(--text-muted)]"
                    strokeWidth={1.5}
                  />
                )}
                <span className="kl-tabular">
                  {checkedIds.size > 0
                    ? `已选 ${checkedIds.size} / ${items.length}`
                    : hasMore
                      ? `已加载 ${items.length} 条`
                      : `共 ${items.length} 条`}
                </span>
              </button>

              {checkedIds.size > 0 && (
                <button
                  type="button"
                  onClick={() => setCheckedIds(new Set())}
                  className="text-[11px] text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                >
                  取消全选
                </button>
              )}
            </div>

            <ScrollArea className="min-h-0 flex-1 divide-y divide-[var(--border-subtle)]">
              {items.map((item) => {
                const isSelected = item.id === selectedId;
                const isChecked = checkedIds.has(item.id);
                const stateMeta = getVocabStateMeta(item.state, item.stability);

                return (
                  <div
                    key={item.id}
                    role="button"
                    tabIndex={0}
                    onClick={() => {
                      setSelectedId(item.id);
                      setNarrowPane("detail");
                    }}
                    onKeyDown={(e) => {
                      if (e.target !== e.currentTarget) return;
                      if (e.key === "Enter" || e.key === " ") {
                        e.preventDefault();
                        setSelectedId(item.id);
                        setNarrowPane("detail");
                      }
                    }}
                    className={`flex items-start gap-2.5 px-3 py-2.5 text-left transition-colors duration-[130ms] cursor-pointer ${
                      isSelected
                        ? "bg-[var(--accent-soft)]"
                        : "hover:bg-[var(--bg-subtle)]"
                    }`}
                  >
                    <button
                      type="button"
                      aria-label={`选择生词 ${item.lemma}`}
                      onClick={(e) => {
                        e.stopPropagation();
                        toggleCheck(item.id);
                      }}
                      className="mt-0.5 shrink-0 text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                    >
                      {isChecked ? (
                        <CheckSquare
                          className="h-3.5 w-3.5 text-[var(--accent-text)]"
                          strokeWidth={1.6}
                        />
                      ) : (
                        <Square className="h-3.5 w-3.5" strokeWidth={1.5} />
                      )}
                    </button>

                    <div className="min-w-0 flex-1">
                      <div className="flex items-baseline justify-between gap-2">
                        <div className="flex min-w-0 items-baseline gap-1.5">
                          <span
                            className={`kl-font-jp truncate text-[13.5px] font-semibold ${
                              isSelected
                                ? "text-[var(--accent-text)]"
                                : "text-[var(--text-primary)]"
                            }`}
                          >
                            {item.lemma}
                          </span>
                          {item.reading && item.reading !== item.lemma && (
                            <span className="kl-font-jp truncate text-[11.5px] text-[var(--text-muted)]">
                              {item.reading}
                            </span>
                          )}
                        </div>
                        <Badge
                          tone={stateMeta.tone}
                          className="shrink-0 !px-1.5 !py-0 !text-[10px]"
                        >
                          {stateMeta.label}
                        </Badge>
                      </div>

                      {item.meaning_summary && (
                        <p className="mt-0.5 truncate text-xs text-[var(--text-secondary)]">
                          {item.meaning_summary}
                        </p>
                      )}

                      <div className="mt-1 flex items-center justify-between gap-2 text-[10.5px] text-[var(--text-muted)]">
                        <div className="flex min-w-0 items-center gap-1.5 truncate">
                          {item.pos && <span>{item.pos}</span>}
                          {item.tags.slice(0, 2).map((tag) => (
                            <span key={tag} className="truncate">
                              #{tag}
                            </span>
                          ))}
                        </div>
                        <div className="flex shrink-0 items-center gap-1.5">
                          {item.has_audio_clip && (
                            <Volume2
                              className="h-3 w-3 text-[var(--text-muted)]"
                              strokeWidth={1.5}
                            />
                          )}
                          {item.anki_note_id !== null && (
                            <span
                              title={`已同步 Anki (#${item.anki_note_id})`}
                              className="inline-flex items-center gap-0.5 text-[var(--status-live)]"
                            >
                              <Check className="h-3 w-3" strokeWidth={1.6} />
                              Anki
                            </span>
                          )}
                        </div>
                      </div>
                    </div>
                  </div>
                );
              })}

              {hasMore && (
                <div className="p-2.5 text-center">
                  <Button
                    size="sm"
                    variant="ghost"
                    loading={loadingMore}
                    disabled={loading || loadingMore}
                    onClick={() => void loadVocabList("append")}
                  >
                    加载更多生词
                  </Button>
                </div>
              )}
            </ScrollArea>
          </aside>

          {/* Right: Detail Editor */}
          <section
            className={`flex min-h-0 flex-col overflow-hidden rounded-[var(--radius-panel)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] ${
              narrowPane === "list" ? "hidden md:flex" : "flex"
            }`}
          >
            {selectedItem && draft ? (
              <>
                <header className="flex shrink-0 flex-wrap items-center justify-between gap-2 border-b border-[var(--border-subtle)] px-4 py-3">
                  <div className="flex min-w-0 items-center gap-2">
                    <IconButton
                      size="sm"
                      aria-label="返回生词列表"
                      onClick={() => setNarrowPane("list")}
                      className="md:hidden"
                    >
                      <ArrowLeft className="h-3.5 w-3.5" strokeWidth={1.5} />
                    </IconButton>
                    <div className="min-w-0">
                      <div className="flex items-baseline gap-2">
                        <h2 className="kl-font-jp truncate text-base font-semibold text-[var(--text-primary)]">
                          {selectedItem.lemma}
                        </h2>
                        {selectedItem.reading &&
                          selectedItem.reading !== selectedItem.lemma && (
                            <span className="kl-font-jp truncate text-xs text-[var(--text-muted)]">
                              {selectedItem.reading}
                            </span>
                          )}
                      </div>
                      <p className="kl-tabular mt-0.5 text-[11px] text-[var(--text-muted)]">
                        {
                          getVocabStateMeta(
                            selectedItem.state,
                            selectedItem.stability,
                          ).label
                        }{" "}
                        · 已复习 {selectedItem.reps} 次 ·{" "}
                        {formatDueTimeLabel(selectedItem.due_at)}
                        {selectedItem.anki_note_id !== null &&
                          ` · Anki #${selectedItem.anki_note_id}`}
                      </p>
                    </div>
                  </div>

                  <div className="flex shrink-0 items-center gap-1.5">
                    {selectedItem.has_audio_clip && (
                      <Button
                        size="sm"
                        variant="secondary"
                        active={audioPlayer.isPlaying("vocab", selectedItem.id)}
                        leftIcon={
                          audioPlayer.isLoading("vocab", selectedItem.id) ? (
                            <Loader2
                              className="h-3.5 w-3.5 animate-spin"
                              strokeWidth={1.5}
                            />
                          ) : audioPlayer.isPlaying("vocab", selectedItem.id) ? (
                            <VolumeX className="h-3.5 w-3.5" strokeWidth={1.6} />
                          ) : (
                            <Volume2 className="h-3.5 w-3.5" strokeWidth={1.5} />
                          )
                        }
                        onClick={() =>
                          void audioPlayer.togglePlay("vocab", selectedItem.id)
                        }
                      >
                        {audioPlayer.isPlaying("vocab", selectedItem.id)
                          ? "停止原声"
                          : "播放原声"}
                      </Button>
                    )}

                    <IconButton
                      size="sm"
                      aria-label="删除生词"
                      title="删除生词"
                      onClick={() => setDeleteTarget(selectedItem)}
                      className="hover:!text-[var(--status-danger)]"
                    >
                      <Trash2 className="h-3.5 w-3.5" strokeWidth={1.5} />
                    </IconButton>
                  </div>
                </header>

                <ScrollArea className="min-h-0 flex-1 px-4 py-3.5">
                  <div className="flex flex-col gap-3">
                    <div className="grid grid-cols-1 gap-2.5 sm:grid-cols-3">
                      <Input
                        label="词典原型 (lemma)"
                        value={draft.lemma}
                        onChange={(e) =>
                          updateDraft((d) => ({ ...d, lemma: e.target.value }))
                        }
                        className="kl-font-jp"
                      />
                      <Input
                        label="平假名读音"
                        value={draft.reading}
                        onChange={(e) =>
                          updateDraft((d) => ({ ...d, reading: e.target.value }))
                        }
                        className="kl-font-jp"
                      />
                      <Input
                        label="词性"
                        value={draft.pos}
                        onChange={(e) =>
                          updateDraft((d) => ({ ...d, pos: e.target.value }))
                        }
                      />
                    </div>

                    <Input
                      label="释义摘要"
                      value={draft.meaning_summary}
                      onChange={(e) =>
                        updateDraft((d) => ({
                          ...d,
                          meaning_summary: e.target.value,
                        }))
                      }
                      placeholder="简明中文释义"
                    />

                    <label className="flex flex-col gap-1.5 text-xs">
                      <span className="font-medium text-[var(--text-secondary)]">
                        AI 语境解析 / 个人笔记
                      </span>
                      <textarea
                        rows={4}
                        value={draft.ai_note}
                        onChange={(e) =>
                          updateDraft((d) => ({ ...d, ai_note: e.target.value }))
                        }
                        placeholder="记录语境用法、语气细微差别或助记笔记…"
                        className="w-full resize-y rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-2 text-[13px] leading-relaxed text-[var(--text-primary)] placeholder:text-[var(--text-muted)] transition-[border-color,box-shadow] duration-[130ms] hover:border-[var(--border-strong)] focus:border-[var(--accent-border)] focus:outline-none focus:ring-2 focus:ring-[var(--accent-ring)]"
                      />
                    </label>

                    <label className="flex flex-col gap-1.5 text-xs">
                      <span className="font-medium text-[var(--text-secondary)]">
                        原句上下文（日语）
                      </span>
                      <textarea
                        rows={2}
                        value={draft.example_sentence_ja}
                        onChange={(e) =>
                          updateDraft((d) => ({
                            ...d,
                            example_sentence_ja: e.target.value,
                          }))
                        }
                        className="kl-font-jp w-full resize-y rounded-[var(--radius-control)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] px-2.5 py-2 text-[13.5px] leading-relaxed text-[var(--text-primary)] placeholder:text-[var(--text-muted)] transition-[border-color,box-shadow] duration-[130ms] hover:border-[var(--border-strong)] focus:border-[var(--accent-border)] focus:outline-none focus:ring-2 focus:ring-[var(--accent-ring)]"
                      />
                    </label>

                    <Input
                      label="例句中文译文"
                      value={draft.example_translation}
                      onChange={(e) =>
                        updateDraft((d) => ({
                          ...d,
                          example_translation: e.target.value,
                        }))
                      }
                      placeholder="对应的中文译文"
                    />

                    <Input
                      label="标签（空格或逗号分隔）"
                      value={draft.tagsText}
                      onChange={(e) =>
                        updateDraft((d) => ({ ...d, tagsText: e.target.value }))
                      }
                      placeholder="例如 直播口语 应援梗 N2"
                    />
                  </div>
                </ScrollArea>

                <footer className="flex shrink-0 items-center justify-between gap-2 border-t border-[var(--border-subtle)] px-4 py-2.5">
                  <span className="text-[11.5px] text-[var(--text-muted)]">
                    {isDirty ? "有未保存的更改" : "已与本地词库同步"}
                  </span>
                  <div className="flex items-center gap-2">
                    <Button
                      size="sm"
                      variant="ghost"
                      disabled={!isDirty || saving}
                      leftIcon={
                        <RotateCcw className="h-3.5 w-3.5" strokeWidth={1.5} />
                      }
                      onClick={() => {
                        const resetDraft = itemToDraft(selectedItem);
                        draftRevisionRef.current += 1;
                        syncedDraftRef.current = resetDraft;
                        draftRef.current = resetDraft;
                        setDraft(resetDraft);
                      }}
                    >
                      撤销
                    </Button>
                    <Button
                      size="sm"
                      variant="primary"
                      disabled={!isDirty}
                      loading={saving}
                      leftIcon={
                        <Save className="h-3.5 w-3.5" strokeWidth={1.5} />
                      }
                      onClick={() => void handleSaveEdit()}
                    >
                      保存更改
                    </Button>
                  </div>
                </footer>
              </>
            ) : (
              <div className="flex min-h-0 flex-1 items-center justify-center p-6">
                <EmptyState
                  title="选择左侧生词查看与编辑"
                  description="支持编辑释义、语境笔记、标签并回听永久保存的原句原声。"
                />
              </div>
            )}
          </section>
        </div>
      )}

      {/* Confirm Delete Dialog */}
      <Dialog
        open={deleteTarget !== null}
        onClose={() => !deleting && setDeleteTarget(null)}
        title="确认删除生词"
        description="删除后将同时移除该词条的 FSRS 复习进度；若无其他生词引用，对应永久音频也将一并清理。"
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
              onClick={() => void confirmDelete()}
            >
              确认删除
            </Button>
          </>
        }
      >
        {deleteTarget && (
          <p className="text-[13px] text-[var(--text-primary)]">
            确定要删除生词「
            <span className="kl-font-jp font-semibold">
              {deleteTarget.lemma}
            </span>
            」吗？
          </p>
        )}
      </Dialog>

      {/* AnkiConnect Push Dialog */}
      <AnkiConnectDialog
        open={ankiOpen}
        targetVocabIds={ankiModalTargetIds}
        targetDescription={ankiModalDescription}
        onClose={() => setAnkiOpen(false)}
        onPushed={async () => {
          await loadVocabList("refresh");
          await onVocabMutated();
        }}
        onNotice={onNotice}
      />

      {/* TSV Export Dialog */}
      <VocabExportTsvDialog
        open={tsvOpen}
        appDataDir={appDataDir}
        activeFilter={baseFilter}
        hasActiveFilter={hasActiveFilter}
        onClose={() => setTsvOpen(false)}
        onPickSavePath={onPickSavePath}
        onNotice={onNotice}
      />
    </div>
  );
}
