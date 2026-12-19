import {
  type MouseEvent as ReactMouseEvent,
  useCallback,
  useEffect,
  useLayoutEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { ArrowDown, Volume2, VolumeX } from "lucide-react";
import { Badge, IconButton, RubyText, type RubyToken } from "@/design-system";
import type {
  SubtitleDisplayMode,
  SubtitleEvent,
  SubtitleToken,
} from "@/lib/ipc";

const OVERSCAN_COUNT = 6;
const BOTTOM_STICKY_THRESHOLD_PX = 48;

export interface ActiveWorkbenchTokenSelection {
  utteranceId: string;
  tokenIndex: number;
}

export interface VirtualizedSubtitleListProps {
  items: SubtitleEvent[];
  displayMode: SubtitleDisplayMode;
  showFurigana: boolean;
  selectedToken: ActiveWorkbenchTokenSelection | null;
  playingUtteranceId: string | null;
  onTokenClick: (payload: {
    utterance: SubtitleEvent;
    token: SubtitleToken;
    tokenIndex: number;
    anchorRect: DOMRect;
    anchorEl: HTMLElement;
  }) => void;
  onTogglePlayClip: (utteranceId: string) => void;
}

function formatClockTime(timestampMs: number): string {
  if (!Number.isFinite(timestampMs) || timestampMs <= 0) return "--:--:--";
  const d = new Date(timestampMs);
  const hh = String(d.getHours()).padStart(2, "0");
  const mm = String(d.getMinutes()).padStart(2, "0");
  const ss = String(d.getSeconds()).padStart(2, "0");
  return `${hh}:${mm}:${ss}`;
}

function estimateRowHeight(
  item: SubtitleEvent,
  displayMode: SubtitleDisplayMode,
  showFurigana: boolean,
): number {
  const showOrig = displayMode !== "translated_only";
  const showTrans =
    displayMode !== "original_only" &&
    (Boolean(item.translation) || item.translation_streaming);
  const basePadding = 28;
  const origLineH = showFurigana ? 38 : 31;
  const origLines = showOrig
    ? Math.max(1, Math.ceil((item.text_ja?.length || 12) / 30))
    : 0;
  const transLineH = displayMode === "translated_only" ? 30 : 25;
  const transLines = showTrans
    ? Math.max(1, Math.ceil((item.translation?.length || 18) / 34))
    : 0;
  return basePadding + origLines * origLineH + transLines * transLineH;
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

interface SubtitleRowMeasureProps {
  utteranceId: string;
  onMeasure: (utteranceId: string, height: number) => void;
  children: React.ReactNode;
}

function SubtitleRowMeasurer({
  utteranceId,
  onMeasure,
  children,
}: SubtitleRowMeasureProps) {
  const elRef = useRef<HTMLDivElement | null>(null);

  useLayoutEffect(() => {
    const el = elRef.current;
    if (!el) return;

    const report = () => {
      const h = Math.ceil(el.getBoundingClientRect().height);
      if (h > 0) {
        onMeasure(utteranceId, h);
      }
    };

    report();

    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(report);
    observer.observe(el);
    return () => observer.disconnect();
  }, [onMeasure, utteranceId]);

  return <div ref={elRef}>{children}</div>;
}

export function VirtualizedSubtitleList({
  items,
  displayMode,
  showFurigana,
  selectedToken,
  playingUtteranceId,
  onTokenClick,
  onTogglePlayClip,
}: VirtualizedSubtitleListProps) {
  const scrollRef = useRef<HTMLDivElement | null>(null);
  const measuredHeightsRef = useRef<Map<string, number>>(new Map());
  const [measureVersion, setMeasureVersion] = useState(0);
  const [scrollTop, setScrollTop] = useState(0);
  const [viewportHeight, setViewportHeight] = useState(480);
  const [isAtBottom, setIsAtBottom] = useState(true);
  const [unseenCount, setUnseenCount] = useState(0);

  const isAtBottomRef = useRef(true);
  const prevItemCountRef = useRef(items.length);
  const lastUtteranceIdRef = useRef<string | null>(
    items[items.length - 1]?.utterance_id ?? null,
  );
  const prevContainerWidthRef = useRef(0);
  const bottomRafRef = useRef<number | null>(null);
  const scrollAnchorRef = useRef<{
    utteranceId: string;
    offsetWithinRow: number;
  } | null>(null);

  // Drop cached heights when display mode / furigana changes so rows re-measure cleanly.
  useEffect(() => {
    measuredHeightsRef.current.clear();
    setMeasureVersion((v) => v + 1);
  }, [displayMode, showFurigana]);

  // Prune evicted utterance IDs from measured height cache so long streams stay memory-bounded.
  useEffect(() => {
    const cache = measuredHeightsRef.current;
    if (cache.size === 0) return;
    if (items.length === 0) {
      cache.clear();
      return;
    }
    if (cache.size > items.length + 32) {
      const liveIds = new Set(items.map((item) => item.utterance_id));
      for (const id of cache.keys()) {
        if (!liveIds.has(id)) {
          cache.delete(id);
        }
      }
    }
  }, [items]);

  const handleMeasure = useCallback((utteranceId: string, height: number) => {
    const prev = measuredHeightsRef.current.get(utteranceId);
    if (prev === undefined || Math.abs(prev - height) >= 2) {
      measuredHeightsRef.current.set(utteranceId, height);
      setMeasureVersion((v) => v + 1);
    }
  }, []);

  // Track viewport container height AND width (width changes alter Japanese/Chinese text wrapping).
  useLayoutEffect(() => {
    const el = scrollRef.current;
    if (!el) return;
    const syncSize = () => {
      setViewportHeight(Math.max(160, el.clientHeight));
      const nextWidth = el.clientWidth;
      if (
        prevContainerWidthRef.current > 0 &&
        Math.abs(nextWidth - prevContainerWidthRef.current) >= 2
      ) {
        measuredHeightsRef.current.clear();
        setMeasureVersion((v) => v + 1);
      }
      prevContainerWidthRef.current = nextWidth;
    };
    syncSize();
    if (typeof ResizeObserver === "undefined") return;
    const observer = new ResizeObserver(syncSize);
    observer.observe(el);
    return () => observer.disconnect();
  }, []);

  // Build prefix sums for variable-height virtualization.
  const layout = useMemo(() => {
    // Depend on measureVersion to recompute when ResizeObserver updates row heights.
    void measureVersion;
    const count = items.length;
    const offsets = new Array<number>(count + 1);
    offsets[0] = 0;
    for (let i = 0; i < count; i += 1) {
      const item = items[i]!;
      const h =
        measuredHeightsRef.current.get(item.utterance_id) ??
        estimateRowHeight(item, displayMode, showFurigana);
      offsets[i + 1] = offsets[i]! + h;
    }
    return {
      offsets,
      totalHeight: offsets[count] ?? 0,
    };
  }, [displayMode, items, measureVersion, showFurigana]);

  const layoutRef = useRef(layout);
  layoutRef.current = layout;
  const itemsRef = useRef(items);
  itemsRef.current = items;

  // Compute visible slice [startIndex, endIndex].
  const { startIndex, endIndex, topSpacerHeight } = useMemo(() => {
    const count = items.length;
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
  }, [items.length, layout.offsets, scrollTop, viewportHeight]);

  // Preserve reading position when scrolled up and older rows are evicted or resized above viewport.
  useLayoutEffect(() => {
    if (isAtBottomRef.current) return;
    const el = scrollRef.current;
    const anchor = scrollAnchorRef.current;
    if (!el || !anchor) return;
    const idx = items.findIndex((item) => item.utterance_id === anchor.utteranceId);
    if (idx < 0) return;
    const rowTop = layout.offsets[idx] ?? 0;
    const targetTop = Math.max(0, rowTop + anchor.offsetWithinRow);
    if (Math.abs(el.scrollTop - targetTop) >= 1) {
      el.scrollTop = targetTop;
      setScrollTop(el.scrollTop);
    }
  }, [items, layout]);

  // Clean up any scheduled bottom-stick rAF on unmount.
  useEffect(() => {
    return () => {
      if (bottomRafRef.current !== null) {
        window.cancelAnimationFrame(bottomRafRef.current);
        bottomRafRef.current = null;
      }
    };
  }, []);

  const scrollToBottom = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    el.scrollTop = el.scrollHeight;
    setScrollTop(el.scrollTop);
    isAtBottomRef.current = true;
    scrollAnchorRef.current = null;
    setIsAtBottom(true);
    setUnseenCount(0);
  }, []);

  // Smart auto-scroll when new utterances or streaming translations arrive.
  // Uses a single-flight rAF so rapid high-frequency updates coalesce without starving scroll.
  const latestSignature = useMemo(() => {
    const last = items[items.length - 1];
    if (!last) return "empty";
    return `${items.length}:${last.utterance_id}:${last.text_ja.length}:${last.translation?.length ?? 0}`;
  }, [items]);

  useEffect(() => {
    const latestId = items[items.length - 1]?.utterance_id ?? null;
    const addedCount =
      items.length > prevItemCountRef.current
        ? items.length - prevItemCountRef.current
        : latestId && latestId !== lastUtteranceIdRef.current
          ? 1
          : 0;
    prevItemCountRef.current = items.length;
    lastUtteranceIdRef.current = latestId;

    if (isAtBottomRef.current) {
      if (bottomRafRef.current === null) {
        bottomRafRef.current = window.requestAnimationFrame(() => {
          bottomRafRef.current = null;
          const el = scrollRef.current;
          if (el && isAtBottomRef.current) {
            el.scrollTop = el.scrollHeight;
            setScrollTop(el.scrollTop);
          }
        });
      }
      return;
    }

    if (addedCount > 0) {
      setUnseenCount((prev) => prev + addedCount);
    }
  }, [items, latestSignature, layout.totalHeight]);

  const handleScroll = useCallback(() => {
    const el = scrollRef.current;
    if (!el) return;
    const nextTop = el.scrollTop;
    setScrollTop(nextTop);
    const distanceToBottom = el.scrollHeight - el.clientHeight - nextTop;
    const nearBottom = distanceToBottom <= BOTTOM_STICKY_THRESHOLD_PX;
    if (nearBottom !== isAtBottomRef.current) {
      isAtBottomRef.current = nearBottom;
      setIsAtBottom(nearBottom);
    }
    if (nearBottom) {
      scrollAnchorRef.current = null;
      setUnseenCount(0);
    } else {
      const currentItems = itemsRef.current;
      const currentOffsets = layoutRef.current.offsets;
      if (currentItems.length > 0) {
        const anchorIdx = Math.min(
          currentItems.length - 1,
          binarySearchStart(currentOffsets, nextTop),
        );
        const anchorItem = currentItems[anchorIdx];
        if (anchorItem) {
          scrollAnchorRef.current = {
            utteranceId: anchorItem.utterance_id,
            offsetWithinRow: nextTop - (currentOffsets[anchorIdx] ?? 0),
          };
        }
      }
    }
  }, []);

  const visibleItems = useMemo(() => {
    if (endIndex < startIndex) return [];
    return items.slice(startIndex, endIndex + 1);
  }, [endIndex, items, startIndex]);

  const handleRubyTokenClick = useCallback(
    (
      utterance: SubtitleEvent,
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
    <div className="relative flex min-h-0 flex-1 flex-col">
      <div
        ref={scrollRef}
        data-subtitle-scroll-container
        onScroll={handleScroll}
        className="kl-scroll-fade-top min-h-0 flex-1 overflow-y-auto px-5 pb-4 pt-5"
      >
        <div
          className="relative mx-auto w-full max-w-4xl"
          style={{ height: `${Math.max(layout.totalHeight, 1)}px` }}
        >
          <div
            style={{ transform: `translateY(${topSpacerHeight}px)` }}
            className="absolute inset-x-0 top-0"
          >
            {visibleItems.map((utterance) => {
              const isPartial = utterance.stage === "partial";
              const isPlaying = playingUtteranceId === utterance.utterance_id;
              const isRowSelected =
                selectedToken?.utteranceId === utterance.utterance_id;

              const showOriginal = displayMode !== "translated_only";
              const showTranslation =
                displayMode !== "original_only" &&
                (Boolean(utterance.translation) ||
                  utterance.translation_streaming);
              const showTranslatedFallbackOriginal =
                displayMode === "translated_only" &&
                !utterance.translation &&
                !utterance.translation_streaming;

              return (
                <SubtitleRowMeasurer
                  key={utterance.utterance_id}
                  utteranceId={utterance.utterance_id}
                  onMeasure={handleMeasure}
                >
                  <div className="pb-2">
                  <article
                    data-utterance-id={utterance.utterance_id}
                    className={`kl-subtitle-card group flex items-start gap-2.5 rounded-[var(--radius-panel)] px-3.5 py-3 ${
                      isRowSelected
                        ? "!border-[var(--accent-border)] !bg-[color-mix(in_srgb,var(--accent-soft)_58%,var(--bg-surface))]"
                        : ""
                    }`}
                  >
                    {/* Left meta: compact timestamp + audio clip replay */}
                    <div className="flex w-[66px] shrink-0 flex-col items-end gap-1.5 pt-1">
                      <time className="kl-tabular kl-font-mono rounded-full border border-[var(--accent-border)] bg-[var(--accent-soft)] px-2 py-0.5 text-[10.5px] font-medium leading-none text-[var(--accent-text)]">
                        {formatClockTime(utterance.timestamp_ms)}
                      </time>

                      {utterance.has_audio_clip && !isPartial && (
                        <IconButton
                          size="sm"
                          active={isPlaying}
                          aria-label={
                            isPlaying ? "停止原声回放" : "回放该句原声"
                          }
                          title={isPlaying ? "停止回放" : "回放原声"}
                          onClick={() =>
                            onTogglePlayClip(utterance.utterance_id)
                          }
                          className={`!h-6 !w-6 ${
                            isPlaying
                              ? ""
                              : "opacity-55 group-hover:opacity-100"
                          }`}
                        >
                          {isPlaying ? (
                            <VolumeX className="h-3 w-3" strokeWidth={1.6} />
                          ) : (
                            <Volume2 className="h-3 w-3" strokeWidth={1.5} />
                          )}
                        </IconButton>
                      )}
                    </div>

                    {/* Right text stack: Japanese RubyText + Chinese translation */}
                    <div className="min-w-0 flex-1">
                      {(showOriginal || showTranslatedFallbackOriginal) && (
                        <div className="flex flex-wrap items-baseline gap-2">
                          <div
                            data-workbench-subtitle-tokens
                            className={`text-[18.5px] font-medium tracking-[-0.005em] ${
                              showFurigana ? "leading-[1.85]" : "leading-[1.55]"
                            } ${
                              showTranslatedFallbackOriginal
                                ? "text-[var(--text-muted)]"
                                : "text-[var(--text-primary)]"
                            }`}
                          >
                            {utterance.tokens.length > 0 ? (
                              <RubyText
                                tokens={utterance.tokens}
                                showFurigana={showFurigana}
                                selectedTokenIndex={
                                  isRowSelected
                                    ? selectedToken.tokenIndex
                                    : null
                                }
                                onTokenClick={(token, event, idx) =>
                                  handleRubyTokenClick(
                                    utterance,
                                    token,
                                    event,
                                    idx,
                                  )
                                }
                              />
                            ) : (
                              <span className="kl-font-jp">
                                {utterance.text_ja}
                              </span>
                            )}
                          </div>
                          {isPartial && (
                            <Badge
                              tone="neutral"
                              className="!px-1.5 !py-[1px] !text-[10px]"
                            >
                              识别中
                            </Badge>
                          )}
                        </div>
                      )}

                      {showTranslation && (
                        <p
                          className={`mt-1.5 leading-relaxed ${
                            displayMode === "translated_only"
                              ? "text-[18px] font-medium text-[var(--text-primary)]"
                              : "border-l-2 border-[var(--accent-border)] pl-2.5 text-[15.5px] text-[var(--text-primary)] opacity-88"
                          }`}
                        >
                          {utterance.translation || "正在翻译…"}
                          {utterance.translation_streaming && (
                            <span
                              aria-hidden="true"
                              className="ml-1 inline-block h-3.5 w-[2px] align-middle bg-[var(--accent-solid)] opacity-75"
                            />
                          )}
                        </p>
                      )}
                    </div>
                  </article>
                  </div>
                </SubtitleRowMeasurer>
              );
            })}
          </div>
        </div>
      </div>

      {/* Smart auto-scroll resume pill */}
      {!isAtBottom && (
        <div className="pointer-events-none absolute inset-x-0 bottom-3 flex justify-center">
          <button
            type="button"
            onClick={scrollToBottom}
            className="kl-pop-in pointer-events-auto inline-flex h-8 items-center gap-1.5 rounded-full border border-[var(--accent-border)] bg-[var(--bg-elevated)] px-3.5 text-xs font-medium text-[var(--accent-text)] shadow-[var(--shadow-popover)] transition-colors duration-[130ms] hover:bg-[var(--accent-soft)] cursor-pointer"
          >
            <ArrowDown className="h-3.5 w-3.5" strokeWidth={1.6} />
            <span>回到最新</span>
            {unseenCount > 0 && (
              <span className="kl-tabular rounded-full bg-[var(--accent-soft)] px-1.5 py-0.5 text-[10.5px] leading-none">
                +{unseenCount}
              </span>
            )}
          </button>
        </div>
      )}
    </div>
  );
}
