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
import {
  type AnchorRectLike,
  WordLookupPopover,
  type WordLookupSavePayload,
  type WordLookupSentenceContext,
} from "@/components";
import { RubyText, type RubyToken, useThemeSync } from "@/design-system";
import {
  type AppConfig,
  type LogicalRect,
  type OverlayAnchorState,
  type OverlayBounds,
  type OverlaySettings,
  type OverlaySettingsPatch,
  type ShortcutSettings,
  type SubtitleDisplayMode,
  type SubtitleEvent,
  type SubtitleToken,
  ipc,
} from "@/lib/ipc";
import { needsTranslationApiKey } from "@/lib/translationEndpoint";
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
const POPOVER_CANVAS_RESERVE_LOGICAL = 408;
const MIN_TOP_POPOVER_SPACE_LOGICAL = 250;
const CONTROL_PILL_BRIDGE_GAP_LOGICAL = 10;
const EMPTY_EXTERNAL_RECTS: LogicalRect[] = [];

type OverlayCanvasMode = "normal" | "expanded-top" | "expanded-bottom";

interface ActiveOverlayLookup {
  utterance: SubtitleEvent;
  tokenIndex: number;
  token: SubtitleToken;
  anchorRect: AnchorRectLike;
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

function anchorRectsEqual(a: AnchorRectLike, b: AnchorRectLike): boolean {
  return (
    Math.abs(a.top - b.top) < 0.5 &&
    Math.abs(a.bottom - b.bottom) < 0.5 &&
    Math.abs(a.left - b.left) < 0.5 &&
    Math.abs(a.right - b.right) < 0.5
  );
}

export interface OverlayTokenClickPayload {
  token: SubtitleToken;
  utterance: SubtitleEvent;
  tokenIndex: number;
  anchorRect: DOMRect;
}

export interface OverlayAppProps {
  /** Extension hook for external consumers observing overlay token selection. */
  onTokenSelect?: (payload: OverlayTokenClickPayload | null) => void;
  /** External interactive rectangles merged into overlay hit testing. */
  externalInteractiveRects?: LogicalRect[];
  /** Optional vocabulary save handler passed through to WordLookupPopover (T12). */
  onSaveVocab?: (
    payload: WordLookupSavePayload,
  ) => void | boolean | Promise<void | boolean>;
  /** Optional predicate/flag indicating whether the active token is saved in vocab. */
  isSavedVocab?: boolean;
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
  externalInteractiveRects = EMPTY_EXTERNAL_RECTS,
  onSaveVocab,
  isSavedVocab,
}: OverlayAppProps = {}) {
  const [config, setConfig] = useState<AppConfig | null>(null);
  const [fallbackOverlay, setFallbackOverlay] =
    useState<OverlaySettings>(DEFAULT_OVERLAY);
  const [hovered, setHovered] = useState(false);
  const [toolbarDismissedForHover, setToolbarDismissedForHover] =
    useState(false);
  const [locked, setLocked] = useState(false);
  const [manuallyPaused, setManuallyPaused] = useState(false);
  const [activeLookup, setActiveLookup] = useState<ActiveOverlayLookup | null>(
    null,
  );
  const [popoverRects, setPopoverRects] = useState<LogicalRect[]>([]);
  const [canvasMode, setCanvasMode] = useState<OverlayCanvasMode>("normal");
  const [popoverCanvasReady, setPopoverCanvasReady] = useState(true);
  const [lockNotice, setLockNotice] = useState<string | null>(null);
  const [anchorState, setAnchorState] = useState<OverlayAnchorState | null>(
    null,
  );
  const anchorStateRef = useRef<OverlayAnchorState | null>(null);
  anchorStateRef.current = anchorState;
  const lastAnchorRevRef = useRef(-1);
  const lookupOpenedAnchorGenRef = useRef<number | null>(null);
  const lookupOpenedWhileAnchoredRef = useRef(false);
  const lockEventSeqRef = useRef(0);

  const subtitleCardRef = useRef<HTMLDivElement | null>(null);
  const mainPillRef = useRef<HTMLDivElement | null>(null);
  const contextPillRef = useRef<HTMLDivElement | null>(null);
  const selectedAnchorElRef = useRef<HTMLSpanElement | null>(null);
  const lastReportedRectsRef = useRef<LogicalRect[]>([]);
  const rectsInFlightRef = useRef(false);
  const pendingRectsRef = useRef<LogicalRect[] | null>(null);
  const rectsRetryTimerRef = useRef<number | null>(null);
  const hoverEventSeqRef = useRef(0);
  const refreshSubtitlesRef = useRef<() => Promise<void>>(async () => {});
  const resizingRef = useRef(false);
  const activeResizeCleanupRef = useRef<((save: boolean) => void) | null>(null);
  const lockNoticeTimerRef = useRef<number | null>(null);
  const boundsCacheRef = useRef<OverlayBounds | null>(null);
  const prePopoverBoundsRef = useRef<OverlayBounds | null>(null);
  const canvasExpandedRef = useRef(false);
  const canvasChainRef = useRef<Promise<void>>(Promise.resolve());
  const activeLookupRef = useRef<ActiveOverlayLookup | null>(null);
  const canvasOpSeqRef = useRef(0);
  const lookupOpenedAtRef = useRef(0);
  const latestConfigRevRef = useRef(0);

  const isTauri =
    typeof window !== "undefined" && "__TAURI_INTERNALS__" in window;

  const applyConfirmedConfig = useCallback(
    (next: AppConfig, syncLocked = false, force = false) => {
      const rev = next.config_revision;
      if (typeof rev === "number" && rev > 0) {
        if (
          force
            ? rev < latestConfigRevRef.current
            : rev <= latestConfigRevRef.current
        ) {
          return;
        }
        latestConfigRevRef.current = rev;
      }
      setConfig(next);
      setFallbackOverlay(next.overlay);
      if (syncLocked) {
        setLocked(next.overlay.click_through_locked);
      }
    },
    [],
  );

  const handleRemoteConfig = useCallback(
    (next: AppConfig) => {
      applyConfirmedConfig(next, true);
    },
    [applyConfirmedConfig],
  );

  useThemeSync(
    config
      ? {
          theme: config.theme,
          appearance: config.appearance,
          configRevision: config.config_revision,
        }
      : null,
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

  const syncSelectedAnchorRect = useCallback(() => {
    const el = selectedAnchorElRef.current;
    if (!el || !el.isConnected) return;
    const nextRect = toAnchorRectLike(el.getBoundingClientRect());
    if (nextRect.width <= 0 || nextRect.height <= 0) return;
    setActiveLookup((prev) => {
      if (!prev || anchorRectsEqual(prev.anchorRect, nextRect)) {
        return prev;
      }
      return { ...prev, anchorRect: nextRect };
    });
  }, []);

  const restoreCanvasAfterLookup = useCallback(() => {
    canvasOpSeqRef.current += 1;
    setCanvasMode("normal");
    setPopoverCanvasReady(true);

    if (!isTauri) {
      prePopoverBoundsRef.current = null;
      canvasExpandedRef.current = false;
      return;
    }

    canvasChainRef.current = canvasChainRef.current
      .catch(() => {})
      .then(async () => {
        const savedBase = prePopoverBoundsRef.current;
        const wasAnchoredOnOpen = lookupOpenedWhileAnchoredRef.current;
        const openAnchorGen = lookupOpenedAnchorGenRef.current;
        lookupOpenedWhileAnchoredRef.current = false;
        lookupOpenedAnchorGenRef.current = null;
        if (!savedBase) {
          canvasExpandedRef.current = false;
          if (openAnchorGen !== null) {
            void ipc
              .overlaySetLookupExpanded(false, null, openAnchorGen)
              .catch(() => {});
          }
          return;
        }
        try {
          if (wasAnchoredOnOpen || anchorStateRef.current?.active) {
            // If anchored (or unbound mid-lookup), delegate collapse to backend with the exact
            // opening generation so stale closes never alter a newly bound or unbound overlay.
            const restored = await ipc.overlaySetLookupExpanded(
              false,
              savedBase.height,
              openAnchorGen,
            );
            boundsCacheRef.current = restored;
          } else {
            if (openAnchorGen !== null) {
              await ipc
                .overlaySetLookupExpanded(false, null, openAnchorGen)
                .catch(() => {});
            }
            const restored = await ipc.overlaySetGeometry(
              savedBase.x,
              savedBase.y,
              savedBase.width,
              savedBase.height,
              openAnchorGen,
            );
            boundsCacheRef.current = restored;
          }
        } catch {
          // Ignore transient/stale restore IPC failure; next expand reads authoritative state.
        } finally {
          prePopoverBoundsRef.current = null;
          canvasExpandedRef.current = false;
        }
      });
  }, [isTauri]);

  const closeLookup = useCallback(() => {
    activeLookupRef.current = null;
    selectedAnchorElRef.current = null;
    setActiveLookup(null);
    setPopoverRects([]);
    onTokenSelect?.(null);
    restoreCanvasAfterLookup();
  }, [onTokenSelect, restoreCanvasAfterLookup]);

  const expandCanvasForLookup = useCallback(() => {
    if (!isTauri || resizingRef.current) {
      setPopoverCanvasReady(true);
      return;
    }
    if (canvasExpandedRef.current && prePopoverBoundsRef.current !== null) {
      // Already expanded for an active lookup; just resync anchor on next frame.
      setPopoverCanvasReady(true);
      window.requestAnimationFrame(() => syncSelectedAnchorRect());
      return;
    }

    setPopoverCanvasReady(false);

    canvasChainRef.current = canvasChainRef.current
      .catch(() => {})
      .then(async () => {
        if (activeLookupRef.current === null || resizingRef.current) {
          return;
        }
        if (canvasExpandedRef.current && prePopoverBoundsRef.current !== null) {
          window.requestAnimationFrame(() => {
            if (activeLookupRef.current !== null) {
              syncSelectedAnchorRect();
              setPopoverCanvasReady(true);
            }
          });
          return;
        }

        const seq = ++canvasOpSeqRef.current;
        const cardDom = subtitleCardRef.current?.getBoundingClientRect();
        const cardHeight = cardDom?.height ?? 110;
        const existingTopSpace = Math.max(0, (cardDom?.top ?? 40) - 10);

        // Atomically sample bounds + anchor mode + generation under one backend lock.
        let baseBounds: OverlayBounds;
        let openedAnchored: boolean;
        let expandAnchorGen: number;
        try {
          const state = await ipc.overlayGetState();
          if (
            canvasOpSeqRef.current !== seq ||
            activeLookupRef.current === null
          ) {
            return;
          }
          baseBounds = state.bounds;
          boundsCacheRef.current = state.bounds;
          openedAnchored = Boolean(state.anchor_active);
          expandAnchorGen = state.anchor_generation ?? 0;
        } catch {
          if (
            canvasOpSeqRef.current === seq &&
            activeLookupRef.current !== null
          ) {
            setPopoverCanvasReady(true);
          }
          return;
        }

        const targetHeight = Math.min(
          MAX_HEIGHT_LOGICAL,
          Math.max(
            baseBounds.height,
            Math.ceil(cardHeight + POPOVER_CANVAS_RESERVE_LOGICAL),
          ),
        );
        const extraHeight = Math.max(0, targetHeight - baseBounds.height);

        // Notify backend in BOTH free and anchored modes so `pre_lookup_bounds` is preserved
        // against mid-lookup anchor binds, hides, and delayed native resize/DPI echoes.
        lookupOpenedWhileAnchoredRef.current = openedAnchored;
        lookupOpenedAnchorGenRef.current = expandAnchorGen;
        try {
          await ipc.overlaySetLookupExpanded(true, null, expandAnchorGen);
        } catch {
          lookupOpenedWhileAnchoredRef.current = false;
          lookupOpenedAnchorGenRef.current = null;
          if (
            canvasOpSeqRef.current === seq &&
            activeLookupRef.current !== null
          ) {
            setPopoverCanvasReady(true);
          }
          return;
        }
        if (
          canvasOpSeqRef.current !== seq ||
          activeLookupRef.current === null
        ) {
          lookupOpenedWhileAnchoredRef.current = false;
          lookupOpenedAnchorGenRef.current = null;
          await ipc
            .overlaySetLookupExpanded(false, null, expandAnchorGen)
            .catch(() => {});
          return;
        }

        // Prefer expanding upward so the subtitle card stays visually anchored in place.
        const desiredTopY =
          baseBounds.y - Math.round(extraHeight * baseBounds.scale_factor);
        let appliedTop: OverlayBounds;
        try {
          appliedTop = await ipc.overlaySetGeometry(
            baseBounds.x,
            desiredTopY,
            baseBounds.width,
            targetHeight,
            expandAnchorGen,
          );
        } catch {
          lookupOpenedWhileAnchoredRef.current = false;
          lookupOpenedAnchorGenRef.current = null;
          await ipc
            .overlaySetLookupExpanded(false, null, expandAnchorGen)
            .catch(() => {});
          // Expansion failed or anchor generation changed; do not store stale prePopoverBoundsRef.
          prePopoverBoundsRef.current = null;
          canvasExpandedRef.current = false;
          if (
            canvasOpSeqRef.current === seq &&
            activeLookupRef.current !== null
          ) {
            setCanvasMode("normal");
            setPopoverCanvasReady(true);
          }
          return;
        }

        // Window geometry changed; always record original bounds so any queued restore can undo it.
        prePopoverBoundsRef.current = baseBounds;

        if (
          canvasOpSeqRef.current !== seq ||
          activeLookupRef.current === null
        ) {
          return;
        }

        const topGainLogical =
          (baseBounds.y - appliedTop.y) / Math.max(0.5, appliedTop.scale_factor);

        if (existingTopSpace + topGainLogical >= MIN_TOP_POPOVER_SPACE_LOGICAL) {
          boundsCacheRef.current = appliedTop;
          canvasExpandedRef.current = true;
          setCanvasMode("expanded-top");
        } else {
          // Near top edge of screen: flip downward while keeping the top edge anchored.
          try {
            const appliedBottom = await ipc.overlaySetGeometry(
              baseBounds.x,
              baseBounds.y,
              baseBounds.width,
              targetHeight,
              expandAnchorGen,
            );
            if (
              canvasOpSeqRef.current !== seq ||
              activeLookupRef.current === null
            ) {
              return;
            }
            boundsCacheRef.current = appliedBottom;
            canvasExpandedRef.current = true;
            setCanvasMode("expanded-bottom");
          } catch {
            if (
              canvasOpSeqRef.current !== seq ||
              activeLookupRef.current === null
            ) {
              return;
            }
            // Downward flip failed; window remains at `appliedTop`, reflect actual top geometry.
            boundsCacheRef.current = appliedTop;
            canvasExpandedRef.current = true;
            setCanvasMode(topGainLogical > 0 ? "expanded-top" : "normal");
          }
        }

        window.requestAnimationFrame(() => {
          window.requestAnimationFrame(() => {
            if (
              canvasOpSeqRef.current === seq &&
              activeLookupRef.current !== null
            ) {
              syncSelectedAnchorRect();
              setPopoverCanvasReady(true);
            }
          });
        });
      });
  }, [isTauri, syncSelectedAnchorRect]);

  const handlePopoverRectsChange = useCallback((nextRects: LogicalRect[]) => {
    setPopoverRects((prev) => (rectsEqual(prev, nextRects) ? prev : nextRects));
  }, []);

  const shouldIgnorePopoverOutsideClick = useCallback(
    (target: EventTarget | null): boolean => {
      if (!(target instanceof Element)) return false;
      return Boolean(
        target.closest("[data-overlay-subtitle-tokens] [role='button']"),
      );
    },
    [],
  );

  useEffect(() => {
    if (!isTauri) {
      return;
    }

    let disposed = false;
    const unlisteners: Array<() => void> = [];

    void (async () => {
      try {
        const [uHover, uLock, uVis, uAnchor] = await Promise.all([
          ipc.onOverlayHoverState((ev) => {
            if (disposed) return;
            hoverEventSeqRef.current += 1;
            setHovered(ev.hovered);
            if (!ev.hovered) {
              setToolbarDismissedForHover(false);
            }
          }),
          ipc.onOverlayLockState((ev) => {
            if (disposed) return;
            hoverEventSeqRef.current += 1;
            lockEventSeqRef.current += 1;
            setLocked(ev.locked);
            if (ev.locked) {
              activeResizeCleanupRef.current?.(false);
              setHovered(false);
              setToolbarDismissedForHover(false);
              closeLookup();
            }
            showTransientLockNotice(
              ev.locked ? "已锁定防误触（鼠标可穿透）" : "已解锁（移上可点词）",
            );
          }),
          ipc.onOverlayVisibility((visible) => {
            if (disposed) return;
            if (!visible) {
              hoverEventSeqRef.current += 1;
              activeResizeCleanupRef.current?.(false);
              setHovered(false);
              setToolbarDismissedForHover(false);
              closeLookup();
            } else {
              const seqBeforeShow = hoverEventSeqRef.current;
              const lockSeqBeforeShow = lockEventSeqRef.current;
              setToolbarDismissedForHover(false);
              void refreshSubtitlesRef.current();
              void ipc
                .overlayGetState()
                .then((st) => {
                  if (disposed) return;
                  boundsCacheRef.current = st.bounds;
                  if (lockEventSeqRef.current === lockSeqBeforeShow) {
                    setLocked(st.locked);
                  }
                  if (hoverEventSeqRef.current === seqBeforeShow) {
                    setHovered(st.hovered);
                  }
                })
                .catch(() => {});
            }
          }),
          ipc.onOverlayAnchorState((nextAnchor) => {
            if (disposed) return;
            if (nextAnchor.state_rev < lastAnchorRevRef.current) {
              return;
            }
            lastAnchorRevRef.current = nextAnchor.state_rev;
            const prevGen = anchorStateRef.current?.generation;
            anchorStateRef.current = nextAnchor;
            setAnchorState(nextAnchor);
            if (
              nextAnchor.auto_hidden ||
              (prevGen !== undefined && prevGen !== nextAnchor.generation)
            ) {
              activeResizeCleanupRef.current?.(false);
              if (
                activeLookupRef.current !== null ||
                canvasExpandedRef.current ||
                prePopoverBoundsRef.current !== null
              ) {
                closeLookup();
              }
            }
          }),
        ]);

        if (disposed) {
          uHover();
          uLock();
          uVis();
          uAnchor();
          return;
        }
        unlisteners.push(uHover, uLock, uVis, uAnchor);

        const seqBeforeInit = hoverEventSeqRef.current;
        const lockSeqBeforeInit = lockEventSeqRef.current;
        const [cfg, state, initAnchor] = await Promise.all([
          ipc.configGet(),
          ipc.overlayGetState(),
          ipc.overlayGetAnchorState().catch(() => null),
        ]);
        if (disposed) return;
        applyConfirmedConfig(cfg, false);
        if (lockEventSeqRef.current === lockSeqBeforeInit) {
          setLocked(state.locked);
        }
        boundsCacheRef.current = state.bounds;
        if (initAnchor && initAnchor.state_rev >= lastAnchorRevRef.current) {
          lastAnchorRevRef.current = initAnchor.state_rev;
          anchorStateRef.current = initAnchor;
          setAnchorState(initAnchor);
        }
        if (hoverEventSeqRef.current === seqBeforeInit) {
          setHovered(state.hovered);
        }
      } catch {
        // Ignore transient init errors; listeners recover on next event.
      }
    })();

    return () => {
      disposed = true;
      activeResizeCleanupRef.current?.(false);
      if (lockNoticeTimerRef.current !== null) {
        window.clearTimeout(lockNoticeTimerRef.current);
      }
      if (rectsRetryTimerRef.current !== null) {
        window.clearTimeout(rectsRetryTimerRef.current);
        rectsRetryTimerRef.current = null;
      }
      for (const unlisten of unlisteners) {
        unlisten();
      }
    };
  }, [applyConfirmedConfig, closeLookup, isTauri, showTransientLockNotice]);

  // Close lookup popover when user clicks outside onto an underlying desktop window.
  useEffect(() => {
    if (!isTauri || !activeLookup) return;
    const openedAt = lookupOpenedAtRef.current;
    let deferredBlurTimer: number | null = null;

    const handleWindowBlur = () => {
      const elapsed = Date.now() - lookupOpenedAtRef.current;
      if (elapsed < 180) {
        if (deferredBlurTimer !== null) {
          window.clearTimeout(deferredBlurTimer);
        }
        deferredBlurTimer = window.setTimeout(() => {
          deferredBlurTimer = null;
          if (
            lookupOpenedAtRef.current === openedAt &&
            activeLookupRef.current !== null &&
            !document.hasFocus()
          ) {
            closeLookup();
          }
        }, 180 - elapsed + 10);
        return;
      }
      closeLookup();
    };
    window.addEventListener("blur", handleWindowBlur);
    return () => {
      if (deferredBlurTimer !== null) {
        window.clearTimeout(deferredBlurTimer);
      }
      window.removeEventListener("blur", handleWindowBlur);
    };
  }, [activeLookup, closeLookup, isTauri]);

  const overlay = config?.overlay ?? fallbackOverlay;
  const shortcuts = config?.shortcuts ?? DEFAULT_SHORTCUTS;

  const isHoverToolbarVisible =
    hovered && !locked && activeLookup === null && !toolbarDismissedForHover;
  const isFrozen =
    (hovered && !locked && !toolbarDismissedForHover) ||
    manuallyPaused ||
    activeLookup !== null ||
    popoverRects.length > 0 ||
    externalInteractiveRects.length > 0;

  useEffect(() => {
    if (!isHoverToolbarVisible) return;
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        event.preventDefault();
        setToolbarDismissedForHover(true);
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => window.removeEventListener("keydown", handleKeyDown);
  }, [isHoverToolbarVisible]);

  const { displayItems, hasLiveSubtitles, pendingCount, refreshSnapshot } =
    useSubtitleStream(isFrozen, closeLookup);
  refreshSubtitlesRef.current = refreshSnapshot;

  const visibleItems = useMemo(
    () =>
      selectVisibleSubtitles(
        displayItems,
        overlay.max_lines,
        overlay.display_mode,
      ),
    [displayItems, overlay.max_lines, overlay.display_mode],
  );

  const flushInteractiveRects = useCallback(() => {
    if (!isTauri || rectsInFlightRef.current) return;
    const next = pendingRectsRef.current;
    if (!next) return;
    pendingRectsRef.current = null;
    if (rectsEqual(lastReportedRectsRef.current, next)) {
      return;
    }

    rectsInFlightRef.current = true;
    void ipc
      .overlaySetInteractiveRects(next)
      .then(() => {
        lastReportedRectsRef.current = next;
      })
      .catch(() => {
        // Re-queue failed snapshot if no newer layout rects superseded it, then retry briefly.
        if (pendingRectsRef.current === null) {
          pendingRectsRef.current = next;
        }
        if (rectsRetryTimerRef.current === null) {
          rectsRetryTimerRef.current = window.setTimeout(() => {
            rectsRetryTimerRef.current = null;
            flushInteractiveRects();
          }, 160);
        }
      })
      .finally(() => {
        rectsInFlightRef.current = false;
        if (pendingRectsRef.current !== null && rectsRetryTimerRef.current === null) {
          flushInteractiveRects();
        }
      });
  }, [isTauri]);

  // Report accurate interactive DOM rectangles to Rust 30Hz hit-tester (strictly serialized,
  // excluding transparent right-hand empty space on the control bar).
  const pushInteractiveRects = useCallback(() => {
    if (!isTauri) return;

    const rects: LogicalRect[] = [];
    if (subtitleCardRef.current) {
      const cardRect = toLogicalRect(
        subtitleCardRef.current.getBoundingClientRect(),
      );
      if (cardRect) rects.push(cardRect);
    }
    if (isHoverToolbarVisible) {
      if (mainPillRef.current) {
        const pillRect = toLogicalRect(
          mainPillRef.current.getBoundingClientRect(),
        );
        if (pillRect) {
          rects.push({
            ...pillRect,
            height: pillRect.height + CONTROL_PILL_BRIDGE_GAP_LOGICAL,
          });
        }
      }
      if (contextPillRef.current) {
        const ctxRect = toLogicalRect(
          contextPillRef.current.getBoundingClientRect(),
        );
        if (ctxRect) {
          rects.push({
            ...ctxRect,
            height: ctxRect.height + CONTROL_PILL_BRIDGE_GAP_LOGICAL,
          });
        }
      }
    }
    for (const popRect of popoverRects) {
      if (popRect.width > 0 && popRect.height > 0) {
        rects.push(popRect);
      }
    }
    for (const extra of externalInteractiveRects) {
      if (extra.width > 0 && extra.height > 0) {
        rects.push(extra);
      }
    }

    pendingRectsRef.current = rects;
    flushInteractiveRects();
  }, [
    externalInteractiveRects,
    flushInteractiveRects,
    isHoverToolbarVisible,
    isTauri,
    popoverRects,
  ]);

  // Fit window height smoothly if large font_size / 3 lines exceed current canvas,
  // keeping the bottom edge pinned above video player controls.
  const ensureWindowHeightFits = useCallback(() => {
    if (
      !isTauri ||
      resizingRef.current ||
      activeLookup !== null ||
      activeLookupRef.current !== null ||
      canvasExpandedRef.current ||
      prePopoverBoundsRef.current !== null ||
      !subtitleCardRef.current
    ) {
      return;
    }
    const cardHeight = subtitleCardRef.current.getBoundingClientRect().height;
    if (cardHeight <= 0) return;

    const controlBarHeight =
      mainPillRef.current?.parentElement?.getBoundingClientRect().height ?? 0;
    const toolbarReserve = Math.max(
      TOOLBAR_RESERVE_LOGICAL,
      Math.ceil(controlBarHeight) + 4,
    );

    const neededHeight = Math.min(
      MAX_HEIGHT_LOGICAL,
      Math.max(
        MIN_HEIGHT_LOGICAL,
        Math.ceil(cardHeight + toolbarReserve + CANVAS_PADDING_LOGICAL),
      ),
    );
    const currentHeight = window.innerHeight;
    if (Math.abs(neededHeight - currentHeight) <= 18 && neededHeight <= currentHeight) {
      return;
    }
    if (neededHeight <= currentHeight && currentHeight - neededHeight < 64) {
      return;
    }

    const seq = ++canvasOpSeqRef.current;
    void ipc
      .overlayGetState()
      .then((state) => {
        if (
          canvasOpSeqRef.current !== seq ||
          resizingRef.current ||
          prePopoverBoundsRef.current !== null
        ) {
          return;
        }
        const b = state.bounds;
        const deltaLogical = neededHeight - b.height;
        if (Math.abs(deltaLogical) < 12) return;
        const nextY = b.y - Math.round(deltaLogical * b.scale_factor);
        return ipc
          .overlaySetGeometry(
            b.x,
            nextY,
            b.width,
            neededHeight,
            state.anchor_generation ?? null,
          )
          .then((updated) => {
            if (canvasOpSeqRef.current === seq) {
              boundsCacheRef.current = updated;
            }
          });
      })
      .catch(() => {});
  }, [activeLookup, isTauri]);

  useEffect(() => {
    let rafId = window.requestAnimationFrame(() => {
      pushInteractiveRects();
      ensureWindowHeightFits();
      syncSelectedAnchorRect();
    });

    const observer = new ResizeObserver(() => {
      window.cancelAnimationFrame(rafId);
      rafId = window.requestAnimationFrame(() => {
        pushInteractiveRects();
        ensureWindowHeightFits();
        syncSelectedAnchorRect();
      });
    });

    if (subtitleCardRef.current) observer.observe(subtitleCardRef.current);
    if (mainPillRef.current) {
      observer.observe(mainPillRef.current);
      if (mainPillRef.current.parentElement) {
        observer.observe(mainPillRef.current.parentElement);
      }
    }
    if (contextPillRef.current) observer.observe(contextPillRef.current);

    const handleResize = () => {
      window.cancelAnimationFrame(rafId);
      rafId = window.requestAnimationFrame(() => {
        pushInteractiveRects();
        syncSelectedAnchorRect();
      });
    };
    window.addEventListener("resize", handleResize);

    return () => {
      window.cancelAnimationFrame(rafId);
      observer.disconnect();
      window.removeEventListener("resize", handleResize);
    };
  }, [
    canvasMode,
    pushInteractiveRects,
    ensureWindowHeightFits,
    syncSelectedAnchorRect,
    visibleItems,
    overlay.font_size,
    overlay.ruby_size,
    overlay.max_lines,
    overlay.display_mode,
    overlay.show_furigana,
  ]);

  const setTranslationMode = useCallback(
    async (display_mode: SubtitleDisplayMode) => {
      setFallbackOverlay((prev) => ({ ...prev, display_mode }));
      setConfig((prev) =>
        prev
          ? {
              ...prev,
              translation: {
                ...prev.translation,
                enabled: display_mode !== "original_only",
              },
              overlay: {
                ...prev.overlay,
                display_mode,
              },
            }
          : prev,
      );
      if (!isTauri) return;
      try {
        const saved = await ipc.subtitleSetTranslationMode(display_mode);
        applyConfirmedConfig(saved, false);
      } catch {
        void ipc
          .configGet()
          .then((fresh) => {
            applyConfirmedConfig(fresh, true, true);
          })
          .catch(() => {});
      }
    },
    [applyConfirmedConfig, isTauri],
  );

  const patchOverlayConfig = useCallback(
    async (patch: OverlaySettingsPatch) => {
      setFallbackOverlay((prev) => ({ ...prev, ...patch }));
      setConfig((prev) =>
        prev
          ? {
              ...prev,
              overlay: {
                ...prev.overlay,
                ...patch,
              },
            }
          : prev,
      );
      if (!isTauri) return;
      try {
        const saved = await ipc.overlayPatchSettings(patch);
        applyConfirmedConfig(saved, false);
      } catch {
        // Roll back optimistic local state from authoritative backend config.
        void ipc
          .configGet()
          .then((fresh) => {
            applyConfirmedConfig(fresh, true, true);
          })
          .catch(() => {});
      }
    },
    [applyConfirmedConfig, isTauri],
  );

  const handleStartDrag = useCallback(() => {
    if (!isTauri || locked) return;
    if (activeLookup) {
      closeLookup();
    }
    void getCurrentWindow()
      .startDragging()
      .catch(() => {});
  }, [activeLookup, closeLookup, isTauri, locked]);

  // Smooth left/right edge resize keeping opposite edge anchored (single-flight geometry queue
  // with guaranteed final-target flush before `overlaySaveBounds` and full session cleanup).
  const handleResizePointerDown = useCallback(
    (edge: "left" | "right", event: ReactPointerEvent<HTMLDivElement>) => {
      if (!isTauri || locked || event.button !== 0) return;
      if (activeLookup) {
        closeLookup();
      }
      activeResizeCleanupRef.current?.(false);
      event.preventDefault();
      event.stopPropagation();

      const target = event.currentTarget;
      const pointerId = event.pointerId;
      const startScreenX = event.screenX;
      try {
        target.setPointerCapture(pointerId);
      } catch {
        // Ignore capture errors for synthetic or non-active pointers.
      }
      resizingRef.current = true;

      // Always seed resize from authoritative backend state so prior native drags or anchor
      // following never cause a stale-cache jump on the first pointermove frame.
      let startBounds: OverlayBounds | null = null;
      let latestBounds: OverlayBounds | null = null;
      let latestScreenX: number | null = null;
      let widthDragged = false;
      let resizeStartAnchorGen: number | null = null;
      let pendingTarget: { x: number; y: number; width: number; height: number } | null = null;
      let geometryInFlight: Promise<void> | null = null;
      let ended = false;
      let rafId: number | null = null;

      const pumpGeometry = (): Promise<void> => {
        if (geometryInFlight) {
          return geometryInFlight;
        }
        geometryInFlight = (async () => {
          while (pendingTarget !== null && resizeStartAnchorGen !== null) {
            const next = pendingTarget;
            pendingTarget = null;
            try {
              const applied = await ipc.overlaySetGeometry(
                next.x,
                next.y,
                next.width,
                next.height,
                resizeStartAnchorGen,
                true,
              );
              latestBounds = applied;
              boundsCacheRef.current = applied;
            } catch {
              // Ignore transient or stale-generation resize IPC error.
            }
          }
        })().finally(() => {
          geometryInFlight = null;
        });
        return geometryInFlight;
      };

      const scheduleTargetFromScreenX = (screenX: number) => {
        if (ended || !startBounds || resizeStartAnchorGen === null) return;
        const base = startBounds;
        const deltaLogical = screenX - startScreenX;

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

        if (Math.abs(nextWidth - base.width) >= 1) {
          widthDragged = true;
        }
        pendingTarget = {
          x: nextX,
          y: base.y,
          width: nextWidth,
          height: base.height,
        };

        if (rafId === null) {
          rafId = window.requestAnimationFrame(() => {
            rafId = null;
            void pumpGeometry();
          });
        }
      };

      void ipc
        .overlayGetState()
        .then((st) => {
          if (!ended) {
            startBounds = st.bounds;
            latestBounds = st.bounds;
            boundsCacheRef.current = st.bounds;
            resizeStartAnchorGen = st.anchor_generation ?? 0;
            if (latestScreenX !== null) {
              scheduleTargetFromScreenX(latestScreenX);
            }
          }
        })
        .catch(() => {});

      const onMove = (moveEvent: PointerEvent) => {
        if (ended) return;
        latestScreenX = moveEvent.screenX;
        scheduleTargetFromScreenX(moveEvent.screenX);
      };

      const finish = (shouldSave: boolean) => {
        if (ended) return;
        ended = true;
        resizingRef.current = false;
        if (activeResizeCleanupRef.current === finish) {
          activeResizeCleanupRef.current = null;
        }
        if (rafId !== null) {
          window.cancelAnimationFrame(rafId);
          rafId = null;
        }
        window.removeEventListener("pointermove", onMove);
        window.removeEventListener("pointerup", onPointerEnd);
        window.removeEventListener("pointercancel", onPointerEnd);
        target.removeEventListener("lostpointercapture", onLostCapture);
        try {
          if (target.hasPointerCapture(pointerId)) {
            target.releasePointerCapture(pointerId);
          }
        } catch {
          // Ignore release errors when window loses focus.
        }

        if (shouldSave && resizeStartAnchorGen !== null) {
          // Flush any pending final pointer target and wait for in-flight geometry before persisting.
          void pumpGeometry()
            .then(() => {
              if (!latestBounds || resizeStartAnchorGen === null) return;
              return ipc
                .overlaySaveBounds(
                  latestBounds,
                  widthDragged,
                  resizeStartAnchorGen,
                )
                .then((saved) => {
                  boundsCacheRef.current = saved;
                });
            })
            .catch(() => {})
            .finally(() => {
              pushInteractiveRects();
            });
        } else {
          pendingTarget = null;
          pushInteractiveRects();
        }
      };

      const onPointerEnd = () => finish(true);
      const onLostCapture = () => finish(true);

      activeResizeCleanupRef.current = finish;
      window.addEventListener("pointermove", onMove);
      window.addEventListener("pointerup", onPointerEnd);
      window.addEventListener("pointercancel", onPointerEnd);
      target.addEventListener("lostpointercapture", onLostCapture);
    },
    [activeLookup, closeLookup, isTauri, locked, pushInteractiveRects],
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
        activeLookup?.utterance.utterance_id === utterance.utterance_id &&
        activeLookup?.tokenIndex === tokenIndex;

      if (isSame) {
        closeLookup();
        return;
      }

      const domRect = event.currentTarget.getBoundingClientRect();
      selectedAnchorElRef.current = event.currentTarget;
      lookupOpenedAtRef.current = Date.now();

      const nextLookup: ActiveOverlayLookup = {
        utterance,
        tokenIndex,
        token: fullToken,
        anchorRect: toAnchorRectLike(domRect),
      };
      activeLookupRef.current = nextLookup;
      setActiveLookup(nextLookup);

      onTokenSelect?.({
        token: fullToken,
        utterance,
        tokenIndex,
        anchorRect: domRect,
      });

      expandCanvasForLookup();
    },
    [activeLookup, closeLookup, expandCanvasForLookup, locked, onTokenSelect],
  );

  const selectedControlToken: SelectedOverlayToken | null = null;
  const activeSentenceContext: WordLookupSentenceContext | null = activeLookup
    ? {
        utteranceId: activeLookup.utterance.utterance_id,
        textJa: activeLookup.utterance.text_ja,
        translation: activeLookup.utterance.translation,
        sessionId: activeLookup.utterance.session_id,
        timestampMs: activeLookup.utterance.timestamp_ms,
        hasAudioClip: activeLookup.utterance.has_audio_clip,
        tokenIndex: activeLookup.tokenIndex,
      }
    : null;
  const forcedPopoverPlacement =
    canvasMode === "expanded-top"
      ? "top"
      : canvasMode === "expanded-bottom"
        ? "bottom"
        : null;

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

  const customFontFamily = overlay.font_family?.trim() || "";
  const resolvedFontFamily = customFontFamily
    ? `${customFontFamily}, var(--font-jp)`
    : undefined;
  const resolvedTranslationFamily = customFontFamily
    ? `${customFontFamily}, var(--font-sans)`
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
      className={`flex h-screen w-screen flex-col bg-transparent px-3 pb-2.5 pt-1.5 ${
        canvasMode === "expanded-bottom" ? "justify-start" : "justify-end"
      }`}
      onMouseEnter={() => {
        if (!isTauri && !locked) setHovered(true);
      }}
      onMouseLeave={() => {
        if (!isTauri) {
          setHovered(false);
          setToolbarDismissedForHover(false);
        }
      }}
    >
      {/* Floating minimal hover micro-toolbar */}
      <OverlayControlBar
        mainPillRef={mainPillRef}
        contextPillRef={contextPillRef}
        visible={isHoverToolbarVisible}
        overlay={overlay}
        shortcuts={shortcuts}
        manuallyPaused={manuallyPaused}
        pendingCount={pendingCount}
        isStandby={!hasLiveSubtitles}
        missingApiKey={config ? needsTranslationApiKey(config) : false}
        onOpenTranslationSettings={() => {
          if (isTauri) {
            void ipc.mainOpenSettingsSection("translation").catch(() => {});
          }
        }}
        selectedToken={selectedControlToken}
        onClearSelectedToken={closeLookup}
        onStartDrag={handleStartDrag}
        onChangeDisplayMode={(display_mode) =>
          void setTranslationMode(display_mode)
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
        onDismissToolbar={() => setToolbarDismissedForHover(true)}
        onHideOverlay={() => {
          if (isTauri) {
            void ipc.overlayToggleVisibility(false).catch(() => {});
          }
        }}
        anchorState={anchorState}
        onUnbindAnchor={() => {
          if (isTauri) {
            void ipc.overlaySetAnchor(null).catch(() => {
              showTransientLockNotice("取消吸附失败，请重试");
            });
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
                    data-overlay-subtitle-tokens
                    style={{
                      fontSize: `${overlay.font_size}px`,
                      color: overlay.original_color ?? "#F6F8FD",
                      fontFamily: resolvedFontFamily,
                      minHeight: `${originalLineMinHeight}px`,
                      ...(resolvedFontFamily
                        ? { ["--kl-font-jp-override" as string]: resolvedFontFamily }
                        : {}),
                    }}
                    className="kl-overlay-ruby kl-overlay-text-shadow flex items-baseline break-words font-medium"
                  >
                    {item.tokens.length > 0 ? (
                      <RubyText
                        tokens={item.tokens}
                        showFurigana={overlay.show_furigana}
                        selectedTokenIndex={
                          activeLookup?.utterance.utterance_id ===
                          item.utterance_id
                            ? activeLookup.tokenIndex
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
                        fontFamily: resolvedTranslationFamily,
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

      {/* Unified cross-window WordLookupPopover (T10) */}
      <WordLookupPopover
        open={activeLookup !== null && popoverCanvasReady}
        anchorRect={activeLookup?.anchorRect ?? null}
        token={activeLookup?.token ?? null}
        sentenceContext={activeSentenceContext}
        mode="overlay"
        preferredPlacement="top"
        forcedPlacement={forcedPopoverPlacement}
        onClose={closeLookup}
        onRectsChange={handlePopoverRectsChange}
        onSaveVocab={onSaveVocab}
        isSavedVocab={isSavedVocab}
        shouldIgnoreOutsideClick={shouldIgnorePopoverOutsideClick}
      />
    </div>
  );
}
