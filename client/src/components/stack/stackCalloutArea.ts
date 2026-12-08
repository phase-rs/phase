import { STACK_CALLOUT_GAP_PX, STACK_CALLOUT_MIN_WIDTH_PX } from "./stackLayout.ts";

/** A callout keeps this far in from the board's and the viewport's edges. */
export const STACK_CALLOUT_EDGE_PX = 8;

/** The screen rectangle a callout may use, already inset from its edges. */
export interface StackCalloutArea {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

/**
 * The game board the stack sits on (its `.contain-paint` board, as StackDisplay measures
 * it), inside the viewport: an open game log or other chrome beside the board paints over
 * it, so a callout stays on the board.
 */
export function stackCalloutArea(within: HTMLElement): StackCalloutArea {
  const board = within.closest<HTMLElement>(".contain-paint")?.getBoundingClientRect();
  return {
    left: Math.max(STACK_CALLOUT_EDGE_PX, (board?.left ?? 0) + STACK_CALLOUT_EDGE_PX),
    right: Math.min(window.innerWidth, board?.right ?? window.innerWidth) - STACK_CALLOUT_EDGE_PX,
    top: Math.max(STACK_CALLOUT_EDGE_PX, (board?.top ?? 0) + STACK_CALLOUT_EDGE_PX),
    bottom: Math.min(window.innerHeight, board?.bottom ?? window.innerHeight) - STACK_CALLOUT_EDGE_PX,
  };
}

/** The room beside the panel, left and right of it, for a callout after its gap. */
export function stackCalloutSideRoom(panelBox: DOMRect, area: StackCalloutArea): { left: number; right: number } {
  return {
    left: panelBox.left - STACK_CALLOUT_GAP_PX - area.left,
    right: area.right - panelBox.right - STACK_CALLOUT_GAP_PX,
  };
}

/**
 * Whether a readable callout fits beside the stack panel on the board. Only then does the
 * entry that resolves next show its callout unasked: anywhere else it would cover other
 * rows, the panel's own controls or the board's, so it waits to be hovered, focused or
 * tapped. The one rule for StackDisplay (whether to open) and StackCallout (where to sit).
 */
export function stackCalloutFitsBeside(panel: HTMLElement): boolean {
  const room = stackCalloutSideRoom(panel.getBoundingClientRect(), stackCalloutArea(panel));
  return Math.max(room.left, room.right) >= STACK_CALLOUT_MIN_WIDTH_PX;
}
