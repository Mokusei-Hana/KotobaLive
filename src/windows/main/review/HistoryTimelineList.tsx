import {
  type MouseEvent as ReactMouseEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { Loader2, Volume2, VolumeX } from "lucide-react";
import { Button, IconButton, RubyText, type RubyToken } from "@/design-system";
import type { SubtitleToken, UtteranceRecord } from "@/lib/ipc";
import {
  type AudioClipPlayer,
  formatUtteranceTimestamp,
  splitHighlightSegments,
} from "./reviewUtils";

const OVERSCAN_COUNT = 8;

export interface ActiveHistoryTokenSelection {
  utteranceId: string;
  tokenIndex: number;
}

export interface HistoryTimelineListProps {
  sessionId: string;
  sessionStartedAt: number;
  utterances: UtteranceRecord[];
  totalCount: number;
  hasMore: boolean;
  loadingMore: boolean;
  showFurigana: boolean;
  highlightQuery: string;
  highlightedUtteranceId: string | null;
  jumpRequest: { utteranceId: string; seq: number } | null;
  selectedToken: ActiveHistoryTokenSelection | null;
  audioPlayer: AudioClipPlayer;
  onLoadMore: () => void;
  onTokenClick: (payload: {
    utterance: UtteranceRecord;
    token: SubtitleToken;
    tokenIndex: number;
    anchorRect: DOMRect;
    anchorEl: HTMLElement;
  }) => void;
}

function estimateRowHeight(item: UtteranceRecord): number {
  const basePadding = 28;
  const origLines = Math.max(1, Math.ceil((item.text_ja.length || 12) / 34));
  const transLines = item.translation
    ? Math.max(1, Math.ceil(item.translation.length / 38))
    : 0;
  return basePadding + origLines * 32 + transLines * 22;
}

function binarySearchStart(offsets: number[], scrollTop: number): number {
  let lo = 0;
  let hi = offsets.length - 1;
  while (lo < hi) {
    const mid = (lo + hi) >> 1;
    if ((offsets[mid] ?? 0) < scrollTop) {
      lo = mid + 1;
    } else {
      hi = mid;
    }
  }
  return Math.max(0, lo - 1);
}

interface RowMeasurerProps {
  utteranceId: string;
  onMeasure: (utteranceId: string, height: number) => void;
  children: React.ReactNode;
}

function RowMeasurer({ utteranceId, onMeasure, children }: RowMeasurerProps) {
  const elRef = useRef<HTMLDivElement | null>(null);

  useLayoutEffect(() => {
    const el = elRef.current;
    if (!el) return;

    const report = () => {
      const h = Math.ceil(el.getBoundingClientRect().height);
      if (h > 0) onMeasure(utteranceId, h);
    };

    report();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(report);
    observer.observe(el);
    return () => observer.disconnect();
  }, [onMeasure, utteranceId]);

  return <div ref={elRef}>{children}</div>;
}

function HighlightedText({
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
            className="rounded-[3px] bg-[var(--accent-soft-strong)] px-0.5 text-[var(--accent-text)]"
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

export function HistoryTimelineList({
  sessionId,
  sessionStartedAt,
  utterances,
  totalCount,
  hasMore,
  loadingMore,
  showFurigana,
  highlightQuery,
  highlightedUtteranceId,
  jumpRequest,
  selectedToken,
  audioPlayer,
  onLoadMore,
  onTokenClick,
}: HistoryTimelineListProps) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const measuredHeightsRef = useRef<Map<string, number>>(new Map());
  const consumedJumpSeqRef = useRef<number | null>(null);
  const [measureVersion, setMeasureVersion] = useState(0);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(480);

  // Reset cached heights & scroll position on session switch.
  useEffect(() => {
    measuredHeightsRef.current.clear();
    setMeasureVersion((v) => v + 1);
    if (scrollRef.current) {
      scrollRef.current.scrollTop = 0;
      setScrollTop(0);
    }
  }, [sessionId]);

  useEffect(() => {
    measuredHeightsRef.current.clear();
    setMeasureVersion((v) => v + 1);
  }, [showFurigana]);

  const handleMeasure = useCallback((utteranceId: string, height: number) => {
    const prev = measuredHeightsRef.current.get(utteranceId);
    if (prev === undefined || Math.abs(prev - height) >= 2) {
      measuredHeightsRef.current.set(utteranceId, height);
      setMeasureVersion((v) => v + 1);
    }
  }, []);

  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const syncHeight = () => {
      setViewportHeight(Math.max(180, el.clientHeight));
    };
    syncHeight();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(syncHeight);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  const layout = useMemo(() => {
    void measureVersion;
    const count = utterances.length;
    const offsets = new Array<number>(count + 1);
    offsets[0] = 0;
    for (let i = 0; i < count; i += 1) {
      const item = utterances[i]!;
      const h =
        measuredHeightsRef.current.get(item.id) ?? estimateRowHeight(item);
      offsets[i + 1] = offsets[i]! + h;
    }
    return {
      offsets,
      totalHeight: offsets[count] ?? 0,
    };
  }, [measureVersion, utterances]);

  // Jump-to-utterance handler for search hit navigation (consume each request once).
  useEffect(() => {
    if (!jumpRequest) return;
    if (consumedJumpSeqRef.current === jumpRequest.seq) return;
    const idx = utterances.findIndex((u) => u.id === jumpRequest.utteranceId);
    if (idx === -1) return;
    const el = scrollRef.current;
    if (!el) return;
    consumedJumpSeqRef.current = jumpRequest.seq;
    const rowTop = layout.offsets[idx] ?? 0;
    const targetScrollTop = Math.max(0, rowTop - Math.floor(viewportHeight * 0.25));
    el.scrollTo({ top: targetScrollTop, behavior: "smooth" });
    setScrollTop(targetScrollTop);
  }, [jumpRequest, layout.offsets, utterances, viewportHeight]);

  const { startIndex, endIndex, topSpacerHeight } = useMemo(() => {
    const count = utterances.length;
    if (count === 0) {
      return { startIndex: 0, endIndex: -1, topSpacerHeight: 0 };
    }
    const rawStart = binarySearchStart(layout.offsets, scrollTop);
    const start = Math.max(0, rawStart - OVERSCAN_COUNT);
    const viewBottom = scrollTop + viewportHeight;
    let end = start;
    while (end < count - 1 && (layout.offsets[end + 1] ?? 0) < viewBottom) {
      end += 1;
    }
    end = Math.min(count - 1, end + OVERSCAN_COUNT);
    return {
      startIndex: start,
      endIndex: end,
      topSpacerHeight: layout.offsets[start] ?? 0,
    };
  }, [layout.offsets, scrollTop, utterances.length, viewportHeight]);

  const handleScroll = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    const nextTop = el.scrollTop;
    setScrollTop(nextTop);

    // Opportunistically load next page when nearing bottom.
    if (
      hasMore &&
      !loadingMore &&
      el.scrollHeight - el.clientHeight - nextTop < 260
    ) {
      onLoadMore();
    }
  }, [hasMore, loadingMore, onLoadMore]);

  const visibleItems = useMemo(() => {
    if (endIndex < startIndex) return [];
    return utterances.slice(startIndex, endIndex + 1);
  }, [endIndex, startIndex, utterances]);

  const handleRubyTokenClick = useCallback(
    (
      utterance: UtteranceRecord,
      rubyToken: RubyToken,
      event: ReactMouseEvent<HTMLSpanElement>,
      tokenIndex: number,
    ) => {
      event.stopPropagation();
      const targetEl = event.currentTarget;
      const rect = targetEl.getBoundingClientRect();
      const fullToken: SubtitleToken = utterance.tokens[tokenIndex] ?? {
        surface: rubyToken.surface,
        lemma: rubyToken.lemma || rubyToken.surface,
        reading: rubyToken.reading || "",
        pos: rubyToken.pos || "",
        ruby: rubyToken.ruby.map((seg) => ({
          text: seg.text,
          reading: seg.reading ?? null,
        })),
        lookup_able: rubyToken.lookup_able,
      };
      onTokenClick({
        utterance,
        token: fullToken,
        tokenIndex,
        anchorRect: rect,
        anchorEl: targetEl,
      });
    },
    [onTokenClick],
  );

  return (
    <div
      ref={scrollRef}
      data-subtitle-scroll-container
      onScroll={handleScroll}
      className="min-h-0 flex-1 overflow-y-auto px-4 pb-6 pt-2"
    >
      <div
        className="relative w-full"
        style={{ height: `${Math.max(layout.totalHeight, 1)}px` }}
      >
        <div
          style={{ transform: `translateY(${topSpacerHeight}px)` }}
          className="absolute inset-x-0 top-0"
        >
          {visibleItems.map((utterance) => {
            const isPlaying = audioPlayer.isPlaying("history", utterance.id);
            const isLoadingAudio = audioPlayer.isLoading("history", utterance.id);
            const isRowSelected = selectedToken?.utteranceId === utterance.id;
            const isHighlighted = highlightedUtteranceId === utterance.id;
            const queryLower = highlightQuery.trim().toLowerCase();
            const jaMatches =
              Boolean(queryLower) &&
              utterance.text_ja.toLowerCase().includes(queryLower);

            return (
              <RowMeasurer
                key={utterance.id}
                utteranceId={utterance.id}
                onMeasure={handleMeasure}
              >
                <article
                  data-history-utterance-id={utterance.id}
                  className={`group flex items-start gap-3 border-b border-[var(--border-subtle)] px-2.5 py-3 transition-colors duration-[150ms] ${
                    isHighlighted
                      ? "rounded-[var(--radius-control)] bg-[var(--accent-soft)] ring-1 ring-inset ring-[var(--accent-border)]"
                      : "hover:bg-[color-mix(in_srgb,var(--bg-subtle)_45%,transparent)]"
                  }`}
                >
                  {/* Left rail: timestamp + audio replay */}
                  <div className="flex w-[64px] shrink-0 flex-col items-end gap-1.5 pt-0.5">
                    <time className="kl-tabular kl-font-mono rounded-full border border-sky-500/20 bg-sky-500/[0.08] px-2 py-0.5 text-[10.5px] font-medium leading-none text-sky-700 dark:border-sky-400/25 dark:bg-sky-400/12 dark:text-sky-300">
                      {formatUtteranceTimestamp(
                        utterance.timestamp_ms,
                        sessionStartedAt,
                      )}
                    </time>

                    {utterance.has_audio_clip && (
                      <IconButton
                        size="sm"
                        active={isPlaying}
                        aria-label={isPlaying ? "停止原声回放" : "回放该句原声"}
                        title={isPlaying ? "停止回放" : "播放该句原声"}
                        onClick={() =>
                          void audioPlayer.togglePlay("history", utterance.id)
                        }
                        className={`!h-6 !w-6 ${
                          isPlaying || isLoadingAudio
                            ? ""
                            : "opacity-65 group-hover:opacity-100"
                        }`}
                      >
                        {isLoadingAudio ? (
                          <Loader2
                            className="h-3 w-3 animate-spin"
                            strokeWidth={1.5}
                          />
                        ) : isPlaying ? (
                          <VolumeX className="h-3 w-3" strokeWidth={1.6} />
                        ) : (
                          <Volume2 className="h-3 w-3" strokeWidth={1.5} />
                        )}
                      </IconButton>
                    )}
                  </div>

                  {/* Right content: RubyText JA + translation */}
                  <div className="min-w-0 flex-1">
                    <div
                      data-review-subtitle-tokens
                      className={`text-[15.5px] font-medium tracking-[-0.005em] text-[var(--text-primary)] ${
                        jaMatches
                          ? "decoration-[var(--accent-border)] underline underline-offset-4"
                          : ""
                      }`}
                    >
                      {utterance.tokens.length > 0 ? (
                        <RubyText
                          tokens={utterance.tokens}
                          showFurigana={showFurigana}
                          selectedTokenIndex={
                            isRowSelected ? selectedToken.tokenIndex : null
                          }
                          onTokenClick={(token, event, idx) =>
                            handleRubyTokenClick(utterance, token, event, idx)
                          }
                        />
                      ) : (
                        <span className="kl-font-jp leading-[1.72]">
                          <HighlightedText
                            text={utterance.text_ja}
                            query={highlightQuery}
                          />
                        </span>
                      )}
                    </div>

                    {utterance.translation && (
                      <p className="mt-1.5 border-l-2 border-[var(--accent-border)] pl-2.5 text-[13px] leading-relaxed text-[var(--text-secondary)]">
                        <HighlightedText
                          text={utterance.translation}
                          query={highlightQuery}
                        />
                      </p>
                    )}
                  </div>
                </article>
              </RowMeasurer>
            );
          })}
        </div>
      </div>

      {/* Pagination Footer */}
      <div className="flex items-center justify-between gap-2 pt-3 text-[11.5px] text-[var(--text-muted)]">
        <span className="kl-tabular">
          已加载 {utterances.length}
          {totalCount > 0 ? ` / ${Math.max(totalCount, utterances.length)}` : ""} 句
        </span>
        {hasMore && (
          <Button
            size="sm"
            variant="ghost"
            loading={loadingMore}
            onClick={onLoadMore}
          >
            加载更多字幕
          </Button>
        )}
      </div>
    </div>
  );
}
