import { useCallback, useEffect, useRef, useState } from "react";
import {
  BookOpen,
  CheckCircle2,
  Eye,
  EyeOff,
  History,
  Layers,
  Loader2,
  RefreshCw,
  Volume2,
  VolumeX,
} from "lucide-react";
import {
  Badge,
  Button,
  EmptyState,
  IconButton,
  Kbd,
  ScrollArea,
} from "@/design-system";
import {
  type ReviewQueueItem,
  type ReviewRating,
  type VocabItem,
  type VocabStats,
  ipc,
  parseAppError,
} from "@/lib/ipc";
import {
  type AudioClipPlayer,
  getVocabStateMeta,
  isTauriRuntime,
} from "./reviewUtils";

export interface FlashcardReviewViewProps {
  audioPlayer: AudioClipPlayer;
  onStatsUpdated: (stats: VocabStats) => void;
  onStatsInvalidated?: () => void;
  onSwitchTab: (tab: "history" | "vocab") => void;
  onNotice: (status: string | null, error?: string | null) => void;
}

const RATING_CONFIG: ReadonlyArray<{
  rating: ReviewRating;
  keyHint: string;
  label: string;
  toneClass: string;
}> = [
  {
    rating: "again",
    keyHint: "1",
    label: "重来",
    toneClass:
      "border-[color-mix(in_srgb,var(--status-danger)_32%,transparent)] bg-[color-mix(in_srgb,var(--status-danger)_9%,transparent)] text-[var(--status-danger)] hover:bg-[color-mix(in_srgb,var(--status-danger)_16%,transparent)]",
  },
  {
    rating: "hard",
    keyHint: "2",
    label: "困难",
    toneClass:
      "border-[color-mix(in_srgb,var(--status-warn)_32%,transparent)] bg-[color-mix(in_srgb,var(--status-warn)_9%,transparent)] text-[var(--status-warn)] hover:bg-[color-mix(in_srgb,var(--status-warn)_16%,transparent)]",
  },
  {
    rating: "good",
    keyHint: "3",
    label: "良好",
    toneClass:
      "border-[var(--accent-border)] bg-[var(--accent-soft)] text-[var(--accent-text)] hover:bg-[var(--accent-soft-strong)]",
  },
  {
    rating: "easy",
    keyHint: "4",
    label: "简单",
    toneClass:
      "border-[color-mix(in_srgb,var(--status-live)_32%,transparent)] bg-[color-mix(in_srgb,var(--status-live)_9%,transparent)] text-[var(--status-live)] hover:bg-[color-mix(in_srgb,var(--status-live)_16%,transparent)]",
  },
];

function shouldIgnoreGlobalShortcut(
  target: EventTarget | null,
  cardSurface: HTMLElement | null,
): boolean {
  if (typeof document !== "undefined" && document.querySelector('[role="dialog"]')) {
    return true;
  }
  if (!(target instanceof HTMLElement)) return false;
  const tag = target.tagName;
  if (tag === "INPUT" || tag === "TEXTAREA" || tag === "SELECT") {
    return true;
  }
  if (target.isContentEditable) return true;
  if (
    target.closest(
      'button, a[href], summary, [role="tab"], [role="menuitem"], [role="switch"], [role="checkbox"], [role="radio"], [role="combobox"], [role="listbox"], [role="option"]',
    )
  ) {
    return true;
  }
  const roleButton = target.closest('[role="button"]');
  if (roleButton && roleButton !== cardSurface) {
    return true;
  }
  return false;
}

function computeStatsAfterReview(
  prev: VocabStats | null,
  before: VocabItem,
  after: VocabItem,
  nowMs: number,
): VocabStats | null {
  if (!prev) return null;
  const wasMastered = before.state === "review" && before.stability >= 21;
  const isMastered = after.state === "review" && after.stability >= 21;
  const masteredDelta = (isMastered ? 1 : 0) - (wasMastered ? 1 : 0);
  const stillDue = after.due_at <= nowMs;
  return {
    ...prev,
    due_count: stillDue ? prev.due_count : Math.max(0, prev.due_count - 1),
    reviewed_today: prev.reviewed_today + 1,
    mastered_count: Math.max(0, prev.mastered_count + masteredDelta),
  };
}

function maskTargetInSentence(sentence: string, surface: string, lemma: string): string {
  const target = surface.trim() || lemma.trim();
  if (!target || !sentence.includes(target)) {
    return sentence;
  }
  return sentence.split(target).join("＿＿");
}

export function FlashcardReviewView({
  audioPlayer,
  onStatsUpdated,
  onStatsInvalidated,
  onSwitchTab,
  onNotice,
}: FlashcardReviewViewProps) {
  const [queue, setQueue] = useState<ReviewQueueItem[]>([]);
  const [stats, setStats] = useState<VocabStats | null>(null);
  const [loading, setLoading] = useState(false);
  const [queueError, setQueueError] = useState<string | null>(null);
  const [flipped, setFlipped] = useState(false);
  const [showFrontExample, setShowFrontExample] = useState(false);
  const [maskWordInFrontExample, setMaskWordInFrontExample] = useState(true);
  const [submittingRating, setSubmittingRating] = useState<ReviewRating | null>(
    null,
  );

  const submittingRef = useRef(false);
  const mountedRef = useRef(true);
  const queueSeqRef = useRef(0);
  const statsRef = useRef<VocabStats | null>(null);
  const cardSurfaceRef = useRef<HTMLDivElement | null>(null);
  statsRef.current = stats;

  useEffect(() => {
    mountedRef.current = true;
    return () => {
      mountedRef.current = false;
      queueSeqRef.current += 1;
    };
  }, []);

  const loadQueue = useCallback(async () => {
    if (!isTauriRuntime() || submittingRef.current) return;
    const reqSeq = ++queueSeqRef.current;
    setLoading(true);
    try {
      const res = await ipc.vocabGetReviewQueue(50);
      if (!mountedRef.current || queueSeqRef.current !== reqSeq) return;
      setQueue(res.items);
      setStats(res.stats);
      onStatsUpdated(res.stats);
      setFlipped(false);
      setShowFrontExample(false);
      setQueueError(null);
    } catch (err) {
      if (!mountedRef.current || queueSeqRef.current !== reqSeq) return;
      const msg = `加载复习队列失败：${parseAppError(err).message}`;
      setQueueError(msg);
      onNotice(null, msg);
    } finally {
      if (mountedRef.current && queueSeqRef.current === reqSeq) {
        setLoading(false);
      }
    }
  }, [onNotice, onStatsUpdated]);

  useEffect(() => {
    void loadQueue();
  }, [loadQueue]);

  const current = queue[0] ?? null;
  const { stop: stopAudio } = audioPlayer;

  const handleRate = useCallback(
    async (rating: ReviewRating) => {
      if (!current || !flipped || submittingRef.current) return;
      if (!isTauriRuntime()) return;

      const ratedItem = current.item;
      const reqSeq = ++queueSeqRef.current;
      setLoading(false);
      submittingRef.current = true;
      setSubmittingRating(rating);
      try {
        let updatedItem: VocabItem;
        try {
          await stopAudio();
          if (!mountedRef.current || queueSeqRef.current !== reqSeq) return;
          updatedItem = await ipc.vocabSubmitReview(ratedItem.id, rating);
        } catch (err) {
          if (mountedRef.current) {
            onNotice(null, `提交评分失败：${parseAppError(err).message}`);
          }
          return;
        }

        // Review is already persisted: immediately remove rated card & collapse back
        // so a subsequent queue-fetch failure can never cause duplicate FSRS submissions.
        const optimisticStats = computeStatsAfterReview(
          statsRef.current,
          ratedItem,
          updatedItem,
          Date.now(),
        );
        if (optimisticStats) {
          onStatsUpdated(optimisticStats);
        } else {
          onStatsInvalidated?.();
        }
        if (!mountedRef.current || queueSeqRef.current !== reqSeq) return;
        setQueue((prev) => prev.filter((entry) => entry.item.id !== ratedItem.id));
        setFlipped(false);
        setShowFrontExample(false);
        if (optimisticStats) {
          setStats(optimisticStats);
        }

        try {
          const nextQueue = await ipc.vocabGetReviewQueue(50);
          if (!mountedRef.current || queueSeqRef.current !== reqSeq) return;
          setQueue(nextQueue.items);
          setStats(nextQueue.stats);
          onStatsUpdated(nextQueue.stats);
          setQueueError(null);
        } catch (err) {
          if (!mountedRef.current || queueSeqRef.current !== reqSeq) return;
          const msg = `评分已保存，但刷新队列失败：${parseAppError(err).message}`;
          setQueueError(msg);
          onNotice(null, msg);
        }
      } finally {
        submittingRef.current = false;
        if (mountedRef.current) {
          setSubmittingRating(null);
        }
      }
    },
    [current, flipped, onNotice, onStatsInvalidated, onStatsUpdated, stopAudio],
  );

  // Keyboard shortcuts: Space to flip, 1/2/3/4 to rate when flipped.
  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (
        event.defaultPrevented ||
        event.repeat ||
        event.isComposing ||
        event.keyCode === 229
      ) {
        return;
      }
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      if (shouldIgnoreGlobalShortcut(event.target, cardSurfaceRef.current)) {
        return;
      }
      if (!current || submittingRef.current) return;

      if (event.code === "Space" || event.key === " ") {
        if (!flipped) {
          event.preventDefault();
          setFlipped(true);
        }
        return;
      }

      if (!flipped) return;
      if (event.key === "1") {
        event.preventDefault();
        void handleRate("again");
      } else if (event.key === "2") {
        event.preventDefault();
        void handleRate("hard");
      } else if (event.key === "3") {
        event.preventDefault();
        void handleRate("good");
      } else if (event.key === "4") {
        event.preventDefault();
        void handleRate("easy");
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [current, flipped, handleRate]);

  if (loading && !current) {
    return (
      <div className="flex min-h-0 flex-1 items-center justify-center text-xs text-[var(--text-muted)]">
        正在准备 FSRS 复习队列…
      </div>
    );
  }

  if (!current) {
    const hasReviewed = (stats?.reviewed_today ?? 0) > 0;
    const hasVocab = (stats?.total ?? 0) > 0;
    return (
      <div className="mx-auto flex min-h-0 w-full max-w-2xl flex-1 items-center justify-center py-6">
        <EmptyState
          className="w-full max-w-md"
          icon={
            hasReviewed ? (
              <CheckCircle2
                className="h-4 w-4 text-[var(--status-live)]"
                strokeWidth={1.5}
              />
            ) : (
              <Layers className="h-4 w-4" strokeWidth={1.5} />
            )
          }
          title={
            !isTauriRuntime()
              ? "FSRS 闪卡复习（桌面端可用）"
              : queueError
                ? "刷新复习队列失败"
                : hasReviewed
                  ? "今日待复习已全部完成"
                  : hasVocab
                    ? "此刻暂无到期复习的生词"
                    : "还没有可复习的生词"
          }
          description={
            !isTauriRuntime()
              ? "启动桌面端后可对收藏的生词进行 FSRS 间隔重复复习。"
              : queueError
                ? queueError
                : hasReviewed
                  ? `今天已静心完成 ${stats?.reviewed_today ?? 0} 次复习，FSRS 已为你安排好下一次遗忘曲线节点。`
                  : hasVocab
                    ? `词库共有 ${stats?.total ?? 0} 个生词，已掌握 ${stats?.mastered_count ?? 0} 个，稍后到期时再回来复习即可。`
                    : "观看直播或回顾历史时点击任意日语词即可一键收藏，系统会自动生成 FSRS 闪卡。"
          }
          action={
            <div className="flex flex-wrap items-center justify-center gap-2">
              {queueError && (
                <Button
                  size="sm"
                  variant="primary"
                  loading={loading}
                  leftIcon={
                    <RefreshCw className="h-3.5 w-3.5" strokeWidth={1.5} />
                  }
                  onClick={() => void loadQueue()}
                >
                  重新加载队列
                </Button>
              )}
              <Button
                size="sm"
                variant="secondary"
                leftIcon={<History className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() => onSwitchTab("history")}
              >
                回到会话历史
              </Button>
              <Button
                size="sm"
                variant="ghost"
                leftIcon={<BookOpen className="h-3.5 w-3.5" strokeWidth={1.5} />}
                onClick={() => onSwitchTab("vocab")}
              >
                浏览生词本
              </Button>
            </div>
          }
        />
      </div>
    );
  }

  const { item, previews } = current;
  const stateMeta = getVocabStateMeta(item.state, item.stability);
  const showSurfaceNote =
    Boolean(item.surface.trim()) && item.surface.trim() !== item.lemma.trim();
  const isPlayingAudio = audioPlayer.isPlaying("vocab", item.id);
  const isLoadingAudio = audioPlayer.isLoading("vocab", item.id);
  const hasExample = Boolean(item.example_sentence_ja.trim());

  return (
    <div className="mx-auto flex min-h-0 w-full max-w-2xl flex-1 flex-col gap-3 overflow-hidden py-1">
      {/* Quiet Top Progress Strip */}
      <div className="flex shrink-0 items-center justify-between gap-2 text-xs text-[var(--text-muted)]">
        <span className="kl-tabular">
          待复习 {stats?.due_count ?? queue.length} 张 · 今日已复习{" "}
          {stats?.reviewed_today ?? 0} 次
        </span>
        <div className="flex items-center gap-1.5">
          <Badge tone={stateMeta.tone} className="!px-2 !py-0 !text-[10.5px]">
            {stateMeta.label}
          </Badge>
          <IconButton
            size="sm"
            aria-label="刷新复习队列"
            title="刷新队列"
            disabled={loading || submittingRating !== null}
            onClick={() => void loadQueue()}
          >
            <RefreshCw
              className={`h-3.5 w-3.5 ${loading ? "animate-spin" : ""}`}
              strokeWidth={1.5}
            />
          </IconButton>
        </div>
      </div>

      {queueError && (
        <div className="flex shrink-0 items-center justify-between gap-2 rounded-[var(--radius-control)] border border-[color-mix(in_srgb,var(--status-warn)_35%,transparent)] bg-[color-mix(in_srgb,var(--status-warn)_9%,transparent)] px-3 py-1.5 text-xs text-[var(--status-warn-text)]">
          <span className="truncate">{queueError}</span>
          <Button
            size="sm"
            variant="ghost"
            disabled={loading || submittingRating !== null}
            onClick={() => void loadQueue()}
          >
            重新刷新
          </Button>
        </div>
      )}

      {/* Minimalist Centered Review Surface (No nested cards) */}
      <div
        ref={cardSurfaceRef}
        role={!flipped ? "button" : undefined}
        tabIndex={!flipped ? 0 : undefined}
        onClick={() => {
          if (!flipped) setFlipped(true);
        }}
        onKeyDown={(e) => {
          if (e.target !== e.currentTarget) return;
          if (e.nativeEvent.isComposing || e.keyCode === 229 || e.repeat) return;
          if (
            !flipped &&
            (e.key === "Enter" || e.key === " " || e.code === "Space")
          ) {
            e.preventDefault();
            setFlipped(true);
          }
        }}
        className={`flex min-h-0 flex-1 flex-col overflow-hidden rounded-[var(--radius-window)] border border-[var(--border-subtle)] bg-[var(--bg-surface)] transition-[border-color] duration-[150ms] ${
          !flipped ? "hover:border-[var(--border-strong)] cursor-pointer" : ""
        }`}
      >
        <ScrollArea className="flex min-h-0 flex-1 flex-col px-6 py-7 sm:px-8">
          {/* Card Front: Word + Audio + Optional Example Toggle */}
          <div className="flex flex-col items-center text-center">
            <h2 className="kl-font-jp text-[30px] font-semibold leading-tight tracking-[-0.01em] text-[var(--text-primary)] sm:text-[34px]">
              {item.lemma}
            </h2>

            {showSurfaceNote && (
              <p className="kl-font-jp mt-1 text-xs text-[var(--text-muted)]">
                原句词形：{item.surface}
              </p>
            )}

            {/* Front Actions: Original Audio + Optional Example Hint */}
            <div
              className="mt-4 flex flex-wrap items-center justify-center gap-2"
              onClick={(e) => e.stopPropagation()}
            >
              {item.has_audio_clip && (
                <Button
                  size="sm"
                  variant="secondary"
                  active={isPlayingAudio}
                  leftIcon={
                    isLoadingAudio ? (
                      <Loader2
                        className="h-3.5 w-3.5 animate-spin"
                        strokeWidth={1.5}
                      />
                    ) : isPlayingAudio ? (
                      <VolumeX className="h-3.5 w-3.5" strokeWidth={1.6} />
                    ) : (
                      <Volume2 className="h-3.5 w-3.5" strokeWidth={1.5} />
                    )
                  }
                  onClick={() => void audioPlayer.togglePlay("vocab", item.id)}
                >
                  {isPlayingAudio ? "停止原声" : "播放原句原声"}
                </Button>
              )}

              {!flipped && hasExample && (
                <Button
                  size="sm"
                  variant="ghost"
                  leftIcon={
                    showFrontExample ? (
                      <EyeOff className="h-3.5 w-3.5" strokeWidth={1.5} />
                    ) : (
                      <Eye className="h-3.5 w-3.5" strokeWidth={1.5} />
                    )
                  }
                  onClick={() => setShowFrontExample((v) => !v)}
                >
                  {showFrontExample ? "隐藏例句" : "查看例句提示"}
                </Button>
              )}
            </div>

            {!flipped && hasExample && showFrontExample && (
              <div
                className="kl-pop-in mt-4 flex max-w-lg flex-col items-center gap-1.5 border-t border-[var(--border-subtle)] pt-3.5"
                onClick={(e) => e.stopPropagation()}
              >
                <p className="kl-font-jp text-[15px] leading-relaxed text-[var(--text-secondary)]">
                  {maskWordInFrontExample
                    ? maskTargetInSentence(
                        item.example_sentence_ja,
                        item.surface,
                        item.lemma,
                      )
                    : item.example_sentence_ja}
                </p>
                <button
                  type="button"
                  onClick={() => setMaskWordInFrontExample((v) => !v)}
                  className="text-[11px] text-[var(--text-muted)] hover:text-[var(--text-primary)] cursor-pointer"
                >
                  {maskWordInFrontExample ? "取消遮罩目标词" : "遮罩目标词"}
                </button>
              </div>
            )}
          </div>

          {/* Card Back: Smoothly Revealed Answer */}
          {flipped ? (
            <div className="kl-pop-in mt-6 flex flex-col gap-4 border-t border-[var(--border-subtle)] pt-5">
              {/* Reading + POS */}
              <div className="flex flex-wrap items-center justify-center gap-2">
                {item.reading && (
                  <span className="kl-font-jp text-base font-medium text-[var(--accent-text)]">
                    {item.reading}
                  </span>
                )}
                {item.pos && <Badge tone="neutral">{item.pos}</Badge>}
              </div>

              {/* Meaning Summary */}
              {item.meaning_summary ? (
                <p className="text-center text-[15px] font-medium leading-relaxed text-[var(--text-primary)]">
                  {item.meaning_summary}
                </p>
              ) : (
                <p className="text-center text-xs text-[var(--text-muted)]">
                  暂无释义摘要（可在生词本中补充）
                </p>
              )}

              {/* Full Example Context */}
              {hasExample && (
                <div className="border-t border-[var(--border-subtle)] pt-3.5 text-left">
                  <p className="text-[11px] font-medium text-[var(--text-muted)]">
                    原句语境
                  </p>
                  <p className="kl-font-jp mt-1 text-[14.5px] leading-relaxed text-[var(--text-primary)]">
                    {item.example_sentence_ja}
                  </p>
                  {item.example_translation && (
                    <p className="mt-1 text-[13px] leading-relaxed text-[var(--text-secondary)]">
                      {item.example_translation}
                    </p>
                  )}
                </div>
              )}

              {/* Personal / AI Note */}
              {item.ai_note && item.ai_note.trim() && (
                <div className="border-t border-[var(--border-subtle)] pt-3.5 text-left">
                  <p className="text-[11px] font-medium text-[var(--text-muted)]">
                    AI 语境解析 / 笔记
                  </p>
                  <p className="mt-1 whitespace-pre-wrap text-[13px] leading-relaxed text-[var(--text-secondary)]">
                    {item.ai_note.trim()}
                  </p>
                </div>
              )}

              {/* Subtle Tags */}
              {item.tags.length > 0 && (
                <div className="flex flex-wrap items-center justify-center gap-1.5 pt-1">
                  {item.tags.map((tag) => (
                    <span
                      key={tag}
                      className="rounded-full bg-[var(--bg-subtle)] px-2 py-0.5 text-[11px] text-[var(--text-muted)]"
                    >
                      #{tag}
                    </span>
                  ))}
                </div>
              )}
            </div>
          ) : (
            <div className="mt-auto flex flex-col items-center pt-10 text-center">
              <p className="inline-flex items-center gap-1.5 text-xs text-[var(--text-muted)]">
                <span>点击卡片或按</span>
                <Kbd>Space</Kbd>
                <span>查看读音、释义与例句</span>
              </p>
            </div>
          )}
        </ScrollArea>
      </div>

      {/* Bottom Action Bar: Flip Button OR 4 FSRS Rating Buttons */}
      <div className="shrink-0">
        {!flipped ? (
          <Button
            variant="primary"
            size="md"
            className="h-10 w-full"
            onClick={() => setFlipped(true)}
          >
            显示答案
          </Button>
        ) : (
          <div className="grid grid-cols-2 gap-2 sm:grid-cols-4">
            {RATING_CONFIG.map((cfg) => {
              const preview = previews[cfg.rating];
              const isSubmitting = submittingRating === cfg.rating;
              return (
                <button
                  key={cfg.rating}
                  type="button"
                  disabled={submittingRating !== null}
                  onClick={() => void handleRate(cfg.rating)}
                  className={`flex flex-col items-center justify-center gap-0.5 rounded-[var(--radius-control)] border px-3 py-2.5 transition-[background-color,border-color,transform] duration-[130ms] active:scale-[0.985] disabled:pointer-events-none disabled:opacity-50 cursor-pointer ${cfg.toneClass}`}
                >
                  <span className="inline-flex items-center gap-1.5 text-[13px] font-semibold">
                    {isSubmitting && (
                      <Loader2
                        className="h-3.5 w-3.5 animate-spin"
                        strokeWidth={1.6}
                      />
                    )}
                    <span>{cfg.label}</span>
                    <Kbd className="!border-current/25 !bg-transparent !text-current opacity-75">
                      {cfg.keyHint}
                    </Kbd>
                  </span>
                  <span className="kl-tabular text-[11px] opacity-85">
                    {preview.label}
                  </span>
                </button>
              );
            })}
          </div>
        )}
      </div>
    </div>
  );
}
