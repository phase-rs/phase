import { useLayoutEffect, useRef, useState } from "react";

import { observeViewportSize } from "../utils/screenScale.ts";

/** A rectangle in viewport pixels, as `getBoundingClientRect` returns it. */
export interface Box {
  left: number;
  right: number;
  top: number;
  bottom: number;
}

/**
 * The room a first-run hint takes in the action rail, in viewport pixels
 * (after the rail's drag translate and Flex Layout scale): its height plus the
 * column gap below it, and its width measured in from the rail's right edge.
 */
export interface NudgeFootprint {
  height: number;
  width: number;
}

/**
 * Measures a shown hint's footprint. `layoutRowGap` is the rail's computed
 * `row-gap` (layout pixels); `railScaleY` converts it to viewport pixels, so
 * the footprint is in one unit at every rail scale.
 */
export function nudgeFootprint(nudge: Box, rail: Box, layoutRowGap: number, railScaleY: number): NudgeFootprint {
  return {
    height: nudge.bottom - nudge.top + layoutRowGap * railScaleY,
    width: rail.right - nudge.left,
  };
}

/**
 * Whether a first-run hint in the action rail would sit over an opponent's
 * battlefield rows. The rail is bottom- and right-anchored, so the hint's band
 * is its footprint on top of the rest of the rail, against the rail's right
 * edge. Only that band counts: the rail's own controls are not the hint's to
 * clear. The footprint is the one last measured while the hint was shown, so
 * the answer is the same whether it is shown right now or not (no flicker).
 */
export function nudgeWouldCoverOpponentRows(
  rail: Box,
  nudgeShown: boolean,
  footprint: NudgeFootprint | null,
  opponentRows: readonly Box[],
): boolean {
  if (footprint === null || footprint.height <= 0) return false;
  const top = nudgeShown ? rail.top : rail.top - footprint.height;
  const band: Box = { left: rail.right - footprint.width, right: rail.right, top, bottom: top + footprint.height };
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
 * game wants in the rail (null for none).
 *
 * Measures before paint, and remembers each hint's footprint across priority
 * windows, so a hint that must yield is never painted for a frame. Remeasures
 * when the rail, its draggable wrapper, the board or an opponent's rows change
 * size; when the rail, its wrapper or the board change style (a Customize
 * Layout drag or scale); and when the viewport changes. Opening the game log
 * shrinks the board, which carries the fixed rail without resizing it.
 * The split multiplayer overview has no opponent rows scroller, so there the
 * hint never yields.
 */
export function useNudgeYieldsToOpponentRows(wantedNudge: string | null): boolean {
  const [yields, setYields] = useState(false);
  const footprints = useRef(new Map<string, NudgeFootprint>());

  useLayoutEffect(() => {
    if (wantedNudge === null) {
      setYields(false);
      return;
    }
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
      const nudge = rail.querySelector<HTMLElement>(NUDGE_SELECTOR);
      if (nudge) {
        const gap = Number.parseFloat(getComputedStyle(rail).rowGap) || 0;
        // offsetHeight is untransformed; the rect carries the wrapper's scale.
        const scaleY = rail.offsetHeight > 0 ? railRect.height / rail.offsetHeight : 1;
        footprints.current.set(wantedNudge, nudgeFootprint(nudge.getBoundingClientRect(), railRect, gap, scaleY));
      }
      const rows = Array.from(document.querySelectorAll<HTMLElement>(OPPONENT_ROWS_SELECTOR));
      for (const row of rows) {
        observe(row);
        observe(row.closest(BOARD_SELECTOR));
      }
      setYields(nudgeWouldCoverOpponentRows(
        railRect, nudge !== null, footprints.current.get(wantedNudge) ?? null,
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
  }, [wantedNudge]);

  return wantedNudge !== null && yields;
}
