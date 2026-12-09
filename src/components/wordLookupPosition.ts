export interface AnchorRectLike {
  top: number;
  bottom: number;
  left: number;
  right: number;
  width: number;
  height: number;
}

export type PopoverPlacement = "top" | "bottom";

export interface PopoverLayoutInput {
  anchorRect: AnchorRectLike;
  viewportWidth: number;
  viewportHeight: number;
  popoverWidth: number;
  popoverHeight: number;
  preferredPlacement?: PopoverPlacement;
  forcedPlacement?: PopoverPlacement | null;
  edgePadding?: number;
  gap?: number;
  minMaxHeight?: number;
  maxHeightCap?: number;
}

export interface PopoverLayoutResult {
  placement: PopoverPlacement;
  left: number;
  top: number;
  width: number;
  maxHeight: number;
  /** Horizontal offset of the anchor center relative to the popover left edge. */
  anchorCenterOffset: number;
}

const DEFAULT_EDGE_PADDING = 10;
const DEFAULT_GAP = 8;
const DEFAULT_MIN_MAX_HEIGHT = 180;
const DEFAULT_MAX_HEIGHT_CAP = 380;

/**
 * Computes a collision-safe fixed position for `WordLookupPopover` that never covers
 * the clicked word (`anchorRect`), flips between top and bottom when vertical space
 * is tight, and clamps horizontally within the viewport.
 */
export function computeWordLookupLayout(
  input: PopoverLayoutInput,
): PopoverLayoutResult {
  const edgePadding = input.edgePadding ?? DEFAULT_EDGE_PADDING;
  const gap = input.gap ?? DEFAULT_GAP;
  const minMaxHeight = input.minMaxHeight ?? DEFAULT_MIN_MAX_HEIGHT;
  const maxHeightCap = input.maxHeightCap ?? DEFAULT_MAX_HEIGHT_CAP;
  const preferred = input.preferredPlacement ?? "top";

  const maxAvailableWidth = Math.max(120, input.viewportWidth - edgePadding * 2);
  const width = Math.min(input.popoverWidth, maxAvailableWidth);

  const spaceAbove = Math.max(0, input.anchorRect.top - gap - edgePadding);
  const spaceBelow = Math.max(
    0,
    input.viewportHeight - input.anchorRect.bottom - gap - edgePadding,
  );

  const desiredHeight = Math.min(maxHeightCap, Math.max(220, input.popoverHeight));
  const minUsableHeight = Math.min(minMaxHeight, 140);

  let placement: PopoverPlacement;
  if (input.forcedPlacement) {
    const forcedSpace = input.forcedPlacement === "top" ? spaceAbove : spaceBelow;
    const otherSpace = input.forcedPlacement === "top" ? spaceBelow : spaceAbove;
    placement =
      forcedSpace < minUsableHeight && otherSpace > forcedSpace
        ? input.forcedPlacement === "top"
          ? "bottom"
          : "top"
        : input.forcedPlacement;
  } else if (preferred === "top") {
    placement =
      spaceAbove >= Math.min(desiredHeight, 260) || spaceAbove >= spaceBelow
        ? "top"
        : "bottom";
  } else {
    placement =
      spaceBelow >= Math.min(desiredHeight, 260) || spaceBelow >= spaceAbove
        ? "bottom"
        : "top";
  }

  const availableVertical = placement === "top" ? spaceAbove : spaceBelow;
  const viewportCap = Math.max(48, input.viewportHeight - edgePadding * 2);
  const maxHeight = Math.min(
    maxHeightCap,
    viewportCap,
    availableVertical > 0
      ? availableVertical
      : Math.min(viewportCap, minUsableHeight),
  );

  const renderedHeight = Math.min(input.popoverHeight, maxHeight);
  const anchorCenterX = input.anchorRect.left + input.anchorRect.width / 2;
  const rawLeft = anchorCenterX - width / 2;
  const maxLeft = Math.max(edgePadding, input.viewportWidth - width - edgePadding);
  const left = Math.round(Math.min(Math.max(edgePadding, rawLeft), maxLeft));

  const rawTop =
    placement === "top"
      ? input.anchorRect.top - gap - renderedHeight
      : input.anchorRect.bottom + gap;

  const maxTop = Math.max(edgePadding, input.viewportHeight - renderedHeight - edgePadding);
  const top = Math.round(Math.min(Math.max(edgePadding, rawTop), maxTop));

  const anchorCenterOffset = Math.round(
    Math.min(Math.max(18, anchorCenterX - left), width - 18),
  );

  return {
    placement,
    left,
    top,
    width: Math.round(width),
    maxHeight: Math.round(maxHeight),
    anchorCenterOffset,
  };
}
