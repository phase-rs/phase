import { useLayoutEffect, useRef, useState } from "react";

import { observeViewportSize } from "../utils/screenScale.ts";
import { visibleRect } from "../utils/visibleRect.ts";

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
/** Every opponent battlefield row band the hint must not cover, in any board layout. */
const OPPONENT_ROWS_SELECTOR = "[data-opponent-rows]";
const CARD_SELECTOR = "[data-permanent-card]";
const BOARD_SELECTOR = ".contain-paint";

/** A remembered footprint and the viewport width it was measured at. */
interface RememberedFootprint {
  footprint: NudgeFootprint;
  viewportWidth: number;
}

/**
 * The footprint to predict with while `nudge` is hidden: the remembered one,
 * unless the viewport width changed since it was measured. The hint's text
 * wraps to the viewport width, so a footprint from another width is stale; it
 * is dropped, the hint is drawn once and measured afresh. A rail-scale change
 * alone keeps it (the footprint is stored in the rail's own pixels).
 */
export function rememberedFootprint(remembered: RememberedFootprint | undefined, viewportWidth: number): NudgeFootprint | null {
  return remembered && remembered.viewportWidth === viewportWidth ? remembered.footprint : null;
}

/**
 * A first-run hint in the action rail (Learn Flow, then Sandbox tools, then
 * Report a card) yields (is not drawn) only while drawing it would put it over
 * an opponent's battlefield rows, so a land or an attached card there is never
 * covered. Everywhere the rail has room it shows as before. Measured from the
 * live rectangles, never a height constant. `wantedNudge` names the hint the
 * game wants in the rail (null for none); `boardLayout` names the board layout
 * in effect, since switching between the split and focused multiplayer boards
 * remounts the opponent rows.
 *
 * The rows are every element marked `data-opponent-rows`, in every board
 * layout: each opponent's creatures (the row of cards, or the crowded creature
 * grid), and the rows above them (other, lands, support and command): the
 * focused opponent's rows viewport, or a split pane's other row and middle row.
 * Each card in them counts too, as much as its scrollports show, since a
 * tapped or attached card can reach past its row's box.
 *
 * The hints stay in their first-run order: a yielded hint is "not now", and
 * the next one still waits for it to be dismissed (deliberate).
 *
 * Each hint's footprint is remembered across priority windows at one viewport
 * width, and the first measurement runs in a layout effect, so a hint that must
 * yield as it mounts is not painted. Later changes reach it through observers.
 * The contract: anything that moves a row or the rail without a viewport
 * resize changes the size, `style`, `class` or children of an element on the
 * path from that row or the rail up to the board, or the size of one of those
 * elements' children, or scrolls. So every element on those paths is observed
 * (size, and `style`/`class`/child changes), each one's children are observed
 * for size, and scrolling remeasures. That covers a Customize Layout drag or
 * scale (the rail wrapper's transform), a band resize (the board grid's
 * `gridTemplateRows`), the game log opening (the board shrinks) and a row
 * mounting above another.
 */
export function useNudgeYieldsToOpponentRows(wantedNudge: string | null, boardLayout: string): boolean {
  const [yields, setYields] = useState(false);
  const footprintsRef = useRef<Map<string, RememberedFootprint> | null>(null);

  useLayoutEffect(() => {
    if (wantedNudge === null) {
      setYields(false);
      return;
    }
    const footprints = (footprintsRef.current ??= new Map());
    const observed = new Set<Element>();
    const resizeObserver = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => measure());
    // A drag, a Flex Layout scale or a band resize moves the rail or a row by
    // writing an ancestor's style, without resizing the rail or the row.
    const mutationObserver = typeof MutationObserver === "undefined" ? null : new MutationObserver(() => measure());
    const observeSize = (element: Element) => {
      if (observed.has(element)) return;
      observed.add(element);
      resizeObserver?.observe(element);
    };
    const observePath = (from: Element | null) => {
      const board = from?.closest(BOARD_SELECTOR) ?? document.body;
      for (let element = from; element; element = element.parentElement) {
        if (!observed.has(element)) {
          observeSize(element);
          mutationObserver?.observe(element, { attributes: true, attributeFilter: ["style", "class"], childList: true });
        }
        for (const child of Array.from(element.children)) observeSize(child);
        if (element === board) break;
      }
    };
    const measure = () => {
      const rail = document.querySelector<HTMLElement>(RAIL_SELECTOR);
      if (!rail) return;
      observePath(rail);
      const railRect = rail.getBoundingClientRect();
      // offsetWidth/offsetHeight are untransformed; the rect carries the wrapper's scale.
      const scale: RailScale = {
        x: rail.offsetWidth > 0 ? railRect.width / rail.offsetWidth : 1,
        y: rail.offsetHeight > 0 ? railRect.height / rail.offsetHeight : 1,
      };
      const viewportWidth = document.documentElement.clientWidth;
      const nudge = rail.querySelector<HTMLElement>(NUDGE_SELECTOR);
      if (nudge) {
        const gap = Number.parseFloat(getComputedStyle(rail).rowGap) || 0;
        footprints.set(wantedNudge, {
          footprint: nudgeFootprint(nudge.getBoundingClientRect(), railRect, gap, scale),
          viewportWidth,
        });
      }
      const rows = Array.from(document.querySelectorAll<HTMLElement>(OPPONENT_ROWS_SELECTOR));
      for (const row of rows) observePath(row);
      // A tapped or attached card can reach past its row's box: count each card
      // too, as much of it as its scrollports show.
      const boxes = rows.flatMap((row) => [
        row.getBoundingClientRect(),
        ...Array.from(row.querySelectorAll(CARD_SELECTOR), (card) => visibleRect(card)),
      ]);
      setYields(nudgeWouldCoverOpponentRows(
        railRect, nudge !== null, rememberedFootprint(footprints.get(wantedNudge), viewportWidth), scale, boxes));
    };
    measure();
    const stopViewport = observeViewportSize(measure);
    document.addEventListener("scroll", measure, { capture: true, passive: true });
    return () => {
      resizeObserver?.disconnect();
      mutationObserver?.disconnect();
      stopViewport();
      document.removeEventListener("scroll", measure, { capture: true });
    };
  }, [wantedNudge, boardLayout]);

  return wantedNudge !== null && yields;
}
