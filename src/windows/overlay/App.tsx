import {
  type CSSProperties,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { getCurrentWindow } from "@tauri-apps/api/window";
import { Lock, Unlock } from "lucide-react";
import { RubyText, type RubyToken, useThemeSync } from "@/design-system";
import {
  type AppConfig,
  type LogicalRect,
  type OverlayBounds,
  type OverlaySettings,
  type ShortcutSettings,
  type SubtitleEvent,
  type SubtitleToken,
  ipc,
} from "@/lib/ipc";
import {
  OverlayControlBar,
  type SelectedOverlayToken,
} from "./OverlayControlBar";
import {
  selectVisibleSubtitles,
  useSubtitleStream,
} from "./useSubtitleStream";

const DEFAULT_OVERLAY: OverlaySettings = {
  font_size: 24,
  ruby_size: 12,
  opacity: 0.84,
  max_lines: 2,
  show_furigana: true,
  display_mode: "bilingual",
  click_through_locked: false,
  font_family: null,
  original_color: null,
  translation_color: null,
  use_accent_highlight: true,
};

const DEFAULT_SHORTCUTS: ShortcutSettings = {
  toggle_overlay: "Alt+Shift+O",
  toggle_click_through_lock: "Alt+Shift+L",
  toggle_capture: "Alt+Shift+R",
};

const MIN_WIDTH_LOGICAL = 360;
const MAX_WIDTH_LOGICAL = 1600;
const MIN_HEIGHT_LOGICAL = 120;
const MAX_HEIGHT_LOGICAL = 720;
const TOOLBAR_RESERVE_LOGICAL = 42;
const CANVAS_PADDING_LOGICAL = 22;

export interface OverlayTokenClickPayload {
  token: SubtitleToken;
  utterance: SubtitleEvent;
  tokenIndex: number;
  anchorRect: DOMRect;
}

export interface OverlayAppProps {
  /** Extension hook for T10 WordLookupPopover integration. */
  onTokenSelect?: (payload: OverlayTokenClickPayload | null) => void;
  /** External interactive rectangles (e.g. an open T10 lookup popover). */
  externalInteractiveRects?: LogicalRect[];
}

function rectsEqual(a: LogicalRect[], b: LogicalRect[]): boolean {
  if (a.length !== b.length) return false;
  for (let i = 0; i < a.length; i += 1) {
    const ra = a[i];
    const rb = b[i];
    if (!ra || !rb) return false;
    if (
      Math.abs(ra.x - rb.x) >= 0.5 ||
      Math.abs(ra.y - rb.y) >= 0.5 ||
      Math.abs(ra.width - rb.width) >= 0.5 ||
      Math.abs(ra.height - rb.height) >= 0.5
    ) {
      return false;
    }
  }
  return true;
}

function toLogicalRect(domRect: DOMRect): LogicalRect | null {
  if (domRect.width <= 0 || domRect.height <= 0) {
    return null;
  }
  return {
    x: Math.round(domRect.left * 10) / 10,
    y: Math.round(domRect.top * 10) / 10,
    width: Math.round(domRect.width * 10) / 10,
    height: Math.round(domRect.height * 10) / 10,
  };
}

export function OverlayApp({
  onTokenSelect,
  externalInteractiveRects = [],
}: OverlayAppProps = {}) {
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [fallbackOverlay, setFallbackOverlay] =
    useState<OverlaySettings>(DEFAULT_OVERLAY);
  const [hovered, setHovered] = useState(false);
  const [locked, setLocked] = useState(false);
  const [manuallyPaused, setManuallyPaused] = useState(false);
  const [selectedToken, setSelectedToken] =
    useState<SelectedOverlayToken | null>(null);
  const [lockNotice, setLockNotice] = useState<string | null>(null);

  const subtitleCardRef = useRef<HTMLDivElement | null>(null);
  const toolbarBridgeRef = useRef<HTMLDivElement | null>(null);
  const lastReportedRectsRef = useRef<LogicalRect[]>([]);
  const resizingRef = useRef(false);
  const resizeRafRef = useRef<number | null>(null);
  const lockNoticeTimerRef = useRef<number | null>(null);
  const boundsCacheRef = useRef<OverlayBounds | null>(null);

  const isTauri =
    typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

  const handleRemoteConfig = useCallback((next: AppConfig) => {
    setConfig(next);
    setFallbackOverlay(next.overlay);
    setLocked(next.overlay.click_through_locked);
  }, []);

  useThemeSync(
    config ? { theme: config.theme, appearance: config.appearance } : null,
    handleRemoteConfig,
  );

  const showTransientLockNotice = useCallback((message: string) => {
    setLockNotice(message);
    if (lockNoticeTimerRef.current !== null) {
      window.clearTimeout(lockNoticeTimerRef.current);
    }
    lockNoticeTimerRef.current = window.setTimeout(() => {
      setLockNotice(null);
      lockNoticeTimerRef.current = null;
    }, 1600);
  }, []);

  useEffect(() => {
    if (!isTauri) {
      return;
    }

    let disposed = false;

    void Promise.all([ipc.configGet(), ipc.overlayGetState()])
      .then(([cfg, state]) => {
        if (disposed) return;
        setConfig(cfg);
        setFallbackOverlay(cfg.overlay);
        setLocked(state.locked);
        setHovered(state.hovered);
        boundsCacheRef.current = state.bounds;
      })
      .catch(() => {});

    const unlistenHover = ipc
      .onOverlayHoverState((ev) => {
        if (!disposed) {
          setHovered(ev.hovered);
        }
      })
      .catch(() => () => {});

    const unlistenLock = ipc
      .onOverlayLockState((ev) => {
        if (disposed) return;
        setLocked(ev.locked);
        if (ev.locked) {
          setHovered(false);
          setSelectedToken(null);
          onTokenSelect?.(null);
        }
        showTransientLockNotice(
          ev.locked ? "已锁定全穿透" : "已解锁智能悬停",
        );
      })
      .catch(() => () => {});

    const unlistenVisibility = ipc
      .onOverlayVisibility((visible) => {
        if (disposed) return;
        if (!visible) {
          setHovered(false);
          setSelectedToken(null);
          onTokenSelect?.(null);
        } else {
          void ipc
            .overlayGetState()
            .then((st) => {
              if (!disposed) {
                boundsCacheRef.current = st.bounds;
                setLocked(st.locked);
              }
            })
            .catch(() => {});
        }
      })
      .catch(() => () => {});

    return () => {
      disposed = true;
      if (lockNoticeTimerRef.current !== null) {
        window.clearTimeout(lockNoticeTimerRef.current);
      }
      void unlistenHover.then((fn) => fn());
      void unlistenLock.then((fn) => fn());
      void unlistenVisibility.then((fn) => fn());
    };
  }, [isTauri, onTokenSelect, showTransientLockNotice]);

  // Esc clears active word selection cleanly.
  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape" && selectedToken) {
        setSelectedToken(null);
        onTokenSelect?.(null);
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [selectedToken, onTokenSelect]);

  const overlay = config?.overlay ?? fallbackOverlay;
  const shortcuts = config?.shortcuts ?? DEFAULT_SHORTCUTS;

  const isHoverToolbarVisible = hovered && !locked;
  const isFrozen =
    (hovered && !locked) ||
    manuallyPaused ||
    selectedToken !== null ||
    externalInteractiveRects.length > 0;

  const { displayItems, hasLiveSubtitles, pendingCount } =
    useSubtitleStream(isFrozen);

  const visibleItems = useMemo(
    () =>
      selectVisibleSubtitles(
        displayItems,
        overlay.max_lines,
        overlay.display_mode,
      ),
    [displayItems, overlay.max_lines, overlay.display_mode],
  );

  // Report accurate interactive DOM rectangles to Rust 30Hz hit-tester.
  const pushInteractiveRects = useCallback(() => {
    if (!isTauri) return;

    const rects: LogicalRect[] = [];
    if (subtitleCardRef.current) {
      const cardRect = toLogicalRect(
        subtitleCardRef.current.getBoundingClientRect(),
      );
      if (cardRect) rects.push(cardRect);
    }
    if (isHoverToolbarVisible && toolbarBridgeRef.current) {
      const barRect = toLogicalRect(
        toolbarBridgeRef.current.getBoundingClientRect(),
      );
      if (barRect) rects.push(barRect);
    }
    for (const extra of externalInteractiveRects) {
      if (extra.width > 0 && extra.height > 0) {
        rects.push(extra);
      }
    }

    if (!rectsEqual(lastReportedRectsRef.current, rects)) {
      lastReportedRectsRef.current = rects;
      void ipc.overlaySetInteractiveRects(rects).catch(() => {});
    }
  }, [externalInteractiveRects, isHoverToolbarVisible, isTauri]);

  // Fit window height smoothly if large font_size / 3 lines exceed current canvas,
  // keeping the bottom edge pinned above video player controls.
  const ensureWindowHeightFits = useCallback(() => {
    if (!isTauri || resizingRef.current || !subtitleCardRef.current) return;
    const cardHeight = subtitleCardRef.current.getBoundingClientRect().height;
    if (cardHeight <= 0) return;

    const neededHeight = Math.min(
      MAX_HEIGHT_LOGICAL,
      Math.max(
        MIN_HEIGHT_LOGICAL,
        Math.ceil(cardHeight + TOOLBAR_RESERVE_LOGICAL + CANVAS_PADDING_LOGICAL),
      ),
    );
    const currentHeight = window.innerHeight;
    if (Math.abs(neededHeight - currentHeight) <= 18 && neededHeight <= currentHeight) {
      return;
    }
    if (neededHeight <= currentHeight && currentHeight - neededHeight < 64) {
      return;
    }

    void ipc
      .overlayGetState()
      .then((state) => {
        if (resizingRef.current) return;
        const b = state.bounds;
        const deltaLogical = neededHeight - b.height;
        if (Math.abs(deltaLogical) < 12) return;
        const nextY = b.y - Math.round(deltaLogical * b.scale_factor);
        return ipc
          .overlaySetGeometry(b.x, nextY, b.width, neededHeight)
          .then((updated) => {
            boundsCacheRef.current = updated;
          });
      })
      .catch(() => {});
  }, [isTauri]);

  useEffect(() => {
    let rafId = window.requestAnimationFrame(() => {
      pushInteractiveRects();
      ensureWindowHeightFits();
    });

    const observer = new ResizeObserver(() => {
      window.cancelAnimationFrame(rafId);
      rafId = window.requestAnimationFrame(() => {
        pushInteractiveRects();
        ensureWindowHeightFits();
      });
    });

    if (subtitleCardRef.current) observer.observe(subtitleCardRef.current);
    if (toolbarBridgeRef.current) observer.observe(toolbarBridgeRef.current);

    const handleResize = () => {
      window.cancelAnimationFrame(rafId);
      rafId = window.requestAnimationFrame(() => pushInteractiveRects());
    };
    window.addEventListener("resize", handleResize);

    return () => {
      window.cancelAnimationFrame(rafId);
      observer.disconnect();
      window.removeEventListener("resize", handleResize);
    };
  }, [
    pushInteractiveRects,
    ensureWindowHeightFits,
    visibleItems,
    overlay.font_size,
    overlay.ruby_size,
    overlay.max_lines,
    overlay.display_mode,
    overlay.show_furigana,
  ]);

  const patchOverlayConfig = useCallback(
    async (patch: Partial<OverlaySettings>) => {
      setFallbackOverlay((prev) => ({ ...prev, ...patch }));
      if (!config) return;
      const next: AppConfig = {
        ...config,
        overlay: {
          ...config.overlay,
          ...patch,
        },
      };
      setConfig(next);
      if (!isTauri) return;
      try {
        const saved = await ipc.configUpdate(next);
        setConfig(saved);
        setFallbackOverlay(saved.overlay);
      } catch {
        // Keep responsive optimistic UI; next config sync reconciles.
      }
    },
    [config, isTauri],
  );

  const handleStartDrag = useCallback(() => {
    if (!isTauri || locked) return;
    void getCurrentWindow()
      .startDragging()
      .catch(() => {});
  }, [isTauri, locked]);

  // Smooth left/right edge resize keeping opposite edge anchored.
  const handleResizePointerDown = useCallback(
    (edge: "left" | "right", event: ReactPointerEvent<HTMLDivElement>) => {
      if (!isTauri || locked || event.button !== 0) return;
      event.preventDefault();
      event.stopPropagation();

      const target = event.currentTarget;
      const pointerId = event.pointerId;
      const startScreenX = event.screenX;
      target.setPointerCapture(pointerId);
      resizingRef.current = true;

      let startBounds: OverlayBounds | null = boundsCacheRef.current;
      let latestBounds: OverlayBounds | null = startBounds;
      let disposed = false;

      void ipc
        .overlayGetState()
        .then((st) => {
          if (!disposed) {
            startBounds = st.bounds;
            latestBounds = st.bounds;
            boundsCacheRef.current = st.bounds;
          }
        })
        .catch(() => {});

      const onMove = (moveEvent: PointerEvent) => {
        if (!startBounds) return;
        const base = startBounds;
        const deltaLogical = moveEvent.screenX - startScreenX;

        const nextWidth = Math.round(
          Math.max(
            MIN_WIDTH_LOGICAL,
            Math.min(
              MAX_WIDTH_LOGICAL,
              edge === "right"
                ? base.width + deltaLogical
                : base.width - deltaLogical,
            ),
          ),
        );

        const nextX =
          edge === "right"
            ? base.x
            : base.x + Math.round((base.width - nextWidth) * base.scale_factor);

        if (resizeRafRef.current !== null) {
          window.cancelAnimationFrame(resizeRafRef.current);
        }
        resizeRafRef.current = window.requestAnimationFrame(() => {
          resizeRafRef.current = null;
          void ipc
            .overlaySetGeometry(nextX, base.y, nextWidth, base.height)
            .then((applied) => {
              latestBounds = applied;
              boundsCacheRef.current = applied;
            })
            .catch(() => {});
        });
      };

      const finish = () => {
        disposed = true;
        resizingRef.current = false;
        if (resizeRafRef.current !== null) {
          window.cancelAnimationFrame(resizeRafRef.current);
          resizeRafRef.current = null;
        }
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", finish);
        window.removeEventListener("pointercancel", finish);
        try {
          if (target.hasPointerCapture(pointerId)) {
            target.releasePointerCapture(pointerId);
          }
        } catch {
          // Ignore release errors when window loses focus.
        }
        if (latestBounds) {
          void ipc
            .overlaySaveBounds(latestBounds)
            .then((saved) => {
              boundsCacheRef.current = saved;
            })
            .catch(() => {});
        }
        pushInteractiveRects();
      };

      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", finish);
      window.addEventListener("pointercancel", finish);
    },
    [isTauri, locked, pushInteractiveRects],
  );

  const handleTokenClick = useCallback(
    (
      utterance: SubtitleEvent,
      token: RubyToken,
      event: ReactMouseEvent<HTMLSpanElement>,
      tokenIndex: number,
    ) => {
      if (locked) return;
      event.stopPropagation();

      const fullToken: SubtitleToken =
        utterance.tokens[tokenIndex] ?? {
          surface: token.surface,
          lemma: token.lemma ?? token.surface,
          reading: token.reading ?? "",
          pos: token.pos ?? "",
          ruby: token.ruby.map((seg) => ({
            text: seg.text,
            reading: seg.reading ?? null,
          })),
          lookup_able: token.lookup_able,
        };

      const isSame =
        selectedToken?.utteranceId === utterance.utterance_id &&
        selectedToken?.tokenIndex === tokenIndex;

      if (isSame) {
        setSelectedToken(null);
        onTokenSelect?.(null);
        return;
      }

      const nextSelection: SelectedOverlayToken = {
        utteranceId: utterance.utterance_id,
        tokenIndex,
        token: fullToken,
      };
      setSelectedToken(nextSelection);
      onTokenSelect?.({
        token: fullToken,
        utterance,
        tokenIndex,
        anchorRect: event.currentTarget.getBoundingClientRect(),
      });
    },
    [locked, onTokenSelect, selectedToken],
  );

  const clampedOpacity = Math.max(0, Math.min(1, overlay.opacity));
  const showOriginal = overlay.display_mode !== "translated_only";
  const showTranslation = overlay.display_mode !== "original_only";
  const translationFontSize =
    overlay.display_mode === "translated_only"
      ? overlay.font_size
      : Math.max(13, Math.round(overlay.font_size * 0.68));
  const originalLineMinHeight = Math.ceil(
    overlay.font_size * 1.32 + (overlay.show_furigana ? overlay.ruby_size + 6 : 6),
  );

  const resolvedFontFamily = overlay.font_family?.trim()
    ? `${overlay.font_family.trim()}, var(--font-jp)`
    : undefined;
  const resolvedTranslationFamily = overlay.font_family?.trim()
    ? `${overlay.font_family.trim()}, var(--font-sans)`
    : undefined;

  const cardBorderColor = isHoverToolbarVisible
    ? overlay.use_accent_highlight
      ? "color-mix(in srgb, var(--overlay-accent) 44%, transparent)"
      : "rgba(255, 255, 255, 0.28)"
    : clampedOpacity > 0.08
      ? "rgba(255, 255, 255, 0.12)"
      : "transparent";

  const cardStyle: CSSProperties = {
    backgroundColor: `rgba(16, 18, 26, ${clampedOpacity.toFixed(2)})`,
    borderColor: cardBorderColor,
    boxShadow:
      clampedOpacity > 0.12
        ? "0 12px 30px -10px rgba(0, 0, 0, 0.52)"
        : "none",
    ["--overlay-ruby-size" as string]: `${overlay.ruby_size}px`,
    ["--overlay-ruby-color" as string]: overlay.original_color
      ? `color-mix(in srgb, ${overlay.original_color} 82%, transparent)`
      : "rgba(224, 231, 248, 0.86)",
  };

  return (
    <div
      className="flex h-screen w-screen flex-col justify-end bg-transparent px-3 pb-2.5 pt-1.5"
      onMouseEnter={() => {
        if (!isTauri && !locked) setHovered(true);
      }}
      onMouseLeave={() => {
        if (!isTauri) setHovered(false);
      }}
    >
      {/* Floating minimal hover micro-toolbar */}
      <OverlayControlBar
        bridgeRef={toolbarBridgeRef}
        visible={isHoverToolbarVisible}
        overlay={overlay}
        shortcuts={shortcuts}
        manuallyPaused={manuallyPaused}
        pendingCount={pendingCount}
        isStandby={!hasLiveSubtitles}
        selectedToken={selectedToken}
        onClearSelectedToken={() => {
          setSelectedToken(null);
          onTokenSelect?.(null);
        }}
        onStartDrag={handleStartDrag}
        onChangeDisplayMode={(display_mode) =>
          void patchOverlayConfig({ display_mode })
        }
        onToggleFurigana={() =>
          void patchOverlayConfig({ show_furigana: !overlay.show_furigana })
        }
        onTogglePause={() => setManuallyPaused((p) => !p)}
        onLockClickThrough={() => {
          if (isTauri) {
            void ipc.overlaySetLocked(true).catch(() => {});
          } else {
            setLocked(true);
          }
        }}
        onHideOverlay={() => {
          if (isTauri) {
            void ipc.overlayToggleVisibility(false).catch(() => {});
          }
        }}
      />

      {/* Subtitle card (anchored cleanly at bottom of overlay canvas) */}
      <div
        ref={subtitleCardRef}
        style={cardStyle}
        className="relative flex w-full flex-col gap-1.5 rounded-[var(--radius-panel)] border px-5 py-3 text-white transition-[border-color,background-color] duration-[150ms] ease-[var(--ease-out)]"
      >
        {/* Left width-resize handle (visible only on hover) */}
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="向左调整字幕宽度"
          title="拖动调整宽度"
          onPointerDown={(e) => handleResizePointerDown("left", e)}
          className={`group absolute inset-y-2 left-0 flex w-3 cursor-ew-resize items-center justify-center transition-opacity duration-[140ms] ${
            isHoverToolbarVisible
              ? "pointer-events-auto opacity-100"
              : "pointer-events-none opacity-0"
          }`}
        >
          <span
            className="h-6 w-[2.5px] rounded-full transition-colors duration-[130ms]"
            style={{
              backgroundColor: overlay.use_accent_highlight
                ? "color-mix(in srgb, var(--overlay-accent) 55%, transparent)"
                : "rgba(255, 255, 255, 0.36)",
            }}
          />
        </div>

        {/* Right width-resize handle (visible only on hover) */}
        <div
          role="separator"
          aria-orientation="vertical"
          aria-label="向右调整字幕宽度"
          title="拖动调整宽度"
          onPointerDown={(e) => handleResizePointerDown("right", e)}
          className={`group absolute inset-y-2 right-0 flex w-3 cursor-ew-resize items-center justify-center transition-opacity duration-[140ms] ${
            isHoverToolbarVisible
              ? "pointer-events-auto opacity-100"
              : "pointer-events-none opacity-0"
          }`}
        >
          <span
            className="h-6 w-[2.5px] rounded-full transition-colors duration-[130ms]"
            style={{
              backgroundColor: overlay.use_accent_highlight
                ? "color-mix(in srgb, var(--overlay-accent) 55%, transparent)"
                : "rgba(255, 255, 255, 0.36)",
            }}
          />
        </div>

        {/* Transient non-blocking lock/unlock state notice */}
        {lockNotice && (
          <div className="pointer-events-none absolute right-3 top-2 inline-flex items-center gap-1 rounded-full border border-white/15 bg-black/55 px-2 py-0.5 text-[10.5px] font-medium text-white/90">
            {locked ? (
              <Lock className="h-2.5 w-2.5" strokeWidth={1.6} />
            ) : (
              <Unlock className="h-2.5 w-2.5" strokeWidth={1.6} />
            )}
            <span>{lockNotice}</span>
          </div>
        )}

        {/* Subtitle rows */}
        <div className="flex flex-col gap-2">
          {visibleItems.map((item, idx) => {
            const isPartial = item.stage === "partial";
            const isLatest = idx === visibleItems.length - 1;
            const hasTranslationText = Boolean(item.translation?.trim());

            return (
              <div
                key={item.utterance_id}
                className={`flex flex-col gap-0.5 transition-opacity duration-[150ms] ease-[var(--ease-out)] ${
                  isPartial
                    ? "opacity-78"
                    : isLatest
                      ? "opacity-100"
                      : "opacity-86"
                }`}
              >
                {showOriginal && (
                  <div
                    style={{
                      fontSize: `${overlay.font_size}px`,
                      color: overlay.original_color ?? "#F6F8FD",
                      fontFamily: resolvedFontFamily,
                      minHeight: `${originalLineMinHeight}px`,
                    }}
                    className="kl-overlay-ruby kl-overlay-text-shadow flex items-baseline break-words font-medium"
                  >
                    {item.tokens.length > 0 ? (
                      <RubyText
                        tokens={item.tokens}
                        showFurigana={overlay.show_furigana}
                        selectedTokenIndex={
                          selectedToken?.utteranceId === item.utterance_id
                            ? selectedToken.tokenIndex
                            : null
                        }
                        overlayStyle
                        useAccentHighlight={overlay.use_accent_highlight}
                        onTokenClick={(token, event, tokenIndex) =>
                          handleTokenClick(item, token, event, tokenIndex)
                        }
                      />
                    ) : (
                      <span className="kl-font-jp leading-[1.72]">
                        {item.text_ja}
                      </span>
                    )}
                  </div>
                )}

                {showTranslation && (
                  hasTranslationText ? (
                    <p
                      style={{
                        fontSize: `${translationFontSize}px`,
                        color:
                          overlay.translation_color ??
                          (overlay.display_mode === "translated_only"
                            ? "#F6F8FD"
                            : "rgba(218, 225, 244, 0.90)"),
                        fontFamily: resolvedTranslationFamily,
                      }}
                      className="kl-overlay-text-shadow break-words leading-snug font-normal"
                    >
                      {item.translation}
                    </p>
                  ) : overlay.display_mode === "translated_only" ? (
                    <p
                      style={{
                        fontSize: `${Math.max(14, Math.round(overlay.font_size * 0.72))}px`,
                        color:
                          overlay.translation_color ??
                          "rgba(218, 225, 244, 0.62)",
                      }}
                      className="kl-overlay-text-shadow leading-snug"
                    >
                      等待译文…
                    </p>
                  ) : null
                )}
              </div>
            );
          })}
        </div>
      </div>
    </div>
  );
}
