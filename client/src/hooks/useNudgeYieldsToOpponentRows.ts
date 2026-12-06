import { useLayoutEffect, useRef, useState } from "react";

import { observeViewportSize } from "../utils/screenScale.ts";

/** A rectangle in viewport pixels, as `getBoundingClientRect` returns it. */
export interface Box {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

/** The rail's live Flex Layout scale: its viewport size over its untransformed size. */
export interface RailScale {
  x: number;
  y: number;
}

/**
 * The room a first-run hint takes in the action rail, in the rail's own
 * (unscaled) pixels: its height plus the column gap below it, and its width
 * measured in from the rail's right edge. Kept unscaled so a footprint
 * remembered while the hint is hidden stays right after a rail-scale change.
 */
export interface NudgeFootprint {
  height: number;
  width: number;
}

/**
 * Measures a shown hint's footprint from its viewport rectangle.
 * `layoutRowGap` is the rail's computed `row-gap`, already in rail pixels.
 */
export function nudgeFootprint(nudge: Box, rail: Box, layoutRowGap: number, scale: RailScale): NudgeFootprint {
  return {
    height: (nudge.bottom - nudge.top) / scale.y + layoutRowGap,
    width: (rail.right - nudge.left) / scale.x,
  };
}

/**
 * Whether a first-run hint in the action rail would sit over an opponent's
 * battlefield rows. The rail is bottom- and right-anchored, so the hint's band
 * is its footprint (at the rail's live scale) on top of the rest of the rail,
 * against the rail's right edge. The band includes the gap below the hint, so
 * the shown and hidden readings cover the same pixels (no flicker). Only that
 * band counts: the rail's own controls are not the hint's to clear.
 */
export function nudgeWouldCoverOpponentRows(
  rail: Box,
  nudgeShown: boolean,
  footprint: NudgeFootprint | null,
  scale: RailScale,
  opponentRows: readonly Box[],
): boolean {
  if (footprint === null || footprint.height <= 0) return false;
  const height = footprint.height * scale.y;
  const top = nudgeShown ? rail.top : rail.top - height;
  const band: Box = { left: rail.right - footprint.width * scale.x, right: rail.right, top, bottom: top + height };
  return opponentRows.some((row) =>
    row.right > band.left && row.left < band.right
    && row.bottom > band.top && row.top < band.bottom);
}

const RAIL_SELECTOR = "[data-mobile-action-right]";
const NUDGE_SELECTOR = "[data-rail-nudge]";
const OPPONENT_ROWS_SELECTOR = "[data-opponent-rows-scroller]";
const BOARD_SELECTOR = ".contain-paint";

/**
 * A first-run hint in the action rail (Learn Flow, then Sandbox tools, then
 * Report a card) yields (is not drawn) only while drawing it would put it over
 * an opponent's battlefield rows, so a land or an attached card there is never
 * covered. Everywhere the rail has room it shows as before. Measured from the
 * live rectangles, never a height constant. `wantedNudge` names the hint the
 * game wants in the rail (null for none); `boardLayout` names the board layout
 * in effect, since switching between the split and focused multiplayer boards
 * mounts or removes the opponent rows scroller.
 *
 * The hints stay in their first-run order: a yielded hint is "not now", and
 * the next one still waits for it to be dismissed (deliberate).
 *
 * Each hint's footprint is remembered across priority windows, and the first
 * measurement runs in a layout effect, so a hint that must yield as it mounts
 * is not painted. Later changes reach it through observers: the rail, its
 * draggable wrapper, the board and an opponent's rows resizing or restyling (a
 * Customize Layout drag or scale writes the wrapper's transform; opening the
 * game log shrinks the board, which carries the fixed rail), and the viewport.
 * The split multiplayer overview has no opponent rows scroller, so there the
 * hint never yields.
 */
export function useNudgeYieldsToOpponentRows(wantedNudge: string | null, boardLayout: string): boolean {
  const [yields, setYields] = useState(false);
  const footprintsRef = useRef<Map<string, NudgeFootprint> | null>(null);

  useLayoutEffect(() => {
    if (wantedNudge === null) {
      setYields(false);
      return;
    }
    const footprints = (footprintsRef.current ??= new Map());
    const observed = new Set<Element>();
    const resizeObserver = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => measure());
    // A drag or a Flex Layout scale moves the rail without resizing its box.
    const styleObserver = typeof MutationObserver === "undefined" ? null : new MutationObserver(() => measure());
    const observe = (element: Element | null | undefined) => {
      if (!element || observed.has(element)) return;
      observed.add(element);
      resizeObserver?.observe(element);
      styleObserver?.observe(element, { attributes: true, attributeFilter: ["style"] });
    };
    const measure = () => {
      const rail = document.querySelector<HTMLElement>(RAIL_SELECTOR);
      if (!rail) return;
      const railRect = rail.getBoundingClientRect();
      // offsetWidth/offsetHeight are untransformed; the rect carries the wrapper's scale.
      const scale: RailScale = {
        x: rail.offsetWidth > 0 ? railRect.width / rail.offsetWidth : 1,
        y: rail.offsetHeight > 0 ? railRect.height / rail.offsetHeight : 1,
      };
      const nudge = rail.querySelector<HTMLElement>(NUDGE_SELECTOR);
      if (nudge) {
        const gap = Number.parseFloat(getComputedStyle(rail).rowGap) || 0;
        footprints.set(wantedNudge, nudgeFootprint(nudge.getBoundingClientRect(), railRect, gap, scale));
      }
      const rows = Array.from(document.querySelectorAll<HTMLElement>(OPPONENT_ROWS_SELECTOR));
      for (const row of rows) {
        observe(row);
        observe(row.closest(BOARD_SELECTOR));
      }
      setYields(nudgeWouldCoverOpponentRows(
        railRect, nudge !== null, footprints.get(wantedNudge) ?? null, scale,
        rows.map((row) => row.getBoundingClientRect())));
    };
    const rail = document.querySelector<HTMLElement>(RAIL_SELECTOR);
    observe(rail);
    observe(rail?.parentElement);
    measure();
    const stopViewport = observeViewportSize(measure);
    return () => {
      resizeObserver?.disconnect();
      styleObserver?.disconnect();
      stopViewport();
    };
  }, [wantedNudge, boardLayout]);

  return wantedNudge !== null && yields;
}
