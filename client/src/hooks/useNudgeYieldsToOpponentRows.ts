import { useLayoutEffect, useRef, useState } from "react";

import { tapSweepHalfExtents, tapSweepOrbit } from "../components/board/tapGeometry.ts";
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

/** The viewport size a footprint was measured at. */
export interface ViewportSize {
  width: number;
  height: number;
}

/** A remembered footprint and the viewport size it was measured at. */
interface RememberedFootprint {
  footprint: NudgeFootprint;
  viewport: ViewportSize;
}

/**
 * The footprint to predict with while `nudge` is hidden: the remembered one,
 * unless the viewport size changed since it was measured. The rail's width,
 * and so the hint's wrapping, follows media rules on both the viewport's width
 * and its height (orientation, aspect ratio, short screens), so a footprint
 * from another size is stale; it is dropped, the hint is drawn once and
 * measured afresh. A rail-scale change alone keeps it (the footprint is stored
 * in the rail's own pixels).
 */
export function rememberedFootprint(remembered: RememberedFootprint | undefined, viewport: ViewportSize): NudgeFootprint | null {
  return remembered && remembered.viewport.width === viewport.width && remembered.viewport.height === viewport.height
    ? remembered.footprint
    : null;
}

/**
 * The box a card can paint while it taps or untaps, so a card caught mid-turn,
 * or starting to turn after this measurement, stays inside it. `scale` is the
 * board's scale (viewport pixels per layout pixel).
 *
 * A card on its own turns only through its own tap angle (`data-tap-sweep`):
 * its untransformed size swept through that angle about its center. A card
 * attached to another card is drawn inside its host, so it turns with each
 * host as well as by itself, to angles their sweeps add up to: it counts as
 * the circle round its corners, which holds it at every angle; and its
 * center rides each host round, so the box grows by how far that center can
 * swing about each host's center.
 */
export function sweptCardBox(card: HTMLElement, scale: RailScale): DOMRect {
  const rect = card.getBoundingClientRect();
  const center = { x: (rect.left + rect.right) / 2, y: (rect.top + rect.bottom) / 2 };
  const width = card.offsetWidth * scale.x;
  const height = card.offsetHeight * scale.y;
  let swing = 0;
  let attached = false;
  for (let host = card.parentElement?.closest<HTMLElement>(CARD_SELECTOR); host; host = host.parentElement?.closest<HTMLElement>(CARD_SELECTOR)) {
    attached = true;
    const hostRect = host.getBoundingClientRect();
    const distance = Math.hypot(center.x - (hostRect.left + hostRect.right) / 2, center.y - (hostRect.top + hostRect.bottom) / 2);
    swing += tapSweepOrbit(distance, tapSweep(host));
  }
  const corner = Math.hypot(width, height) / 2;
  const reach = attached ? { inline: corner, block: corner } : tapSweepHalfExtents(width, height, tapSweep(card));
  const halfWidth = Math.max(reach.inline + swing, rect.width / 2);
  const halfHeight = Math.max(reach.block + swing, rect.height / 2);
  return new DOMRect(center.x - halfWidth, center.y - halfHeight, halfWidth * 2, halfHeight * 2);
}

function tapSweep(card: Element): number {
  return Number.parseFloat(card.getAttribute("data-tap-sweep") ?? "") || 0;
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
 * Each card in them counts too, as the box it fills through its whole tap or
 * untap (`sweptCardBox`), as much as its scrollports show: a tapped or attached
 * card can reach past its row's box, and a card turns by a transform that no
 * observer reports, so the box already holds every angle it can turn to.
 *
 * The hints stay in their first-run order: a yielded hint is "not now", and
 * the next one still waits for it to be dismissed (deliberate).
 *
 * Each hint's footprint is remembered across priority windows at one viewport
 * size, and the first measurement runs in a layout effect, so a hint that must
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
    // Kept apart: an element first observed for size, as a sibling on one path,
    // still gets its mutation subscription when it lies on another path.
    const sized = new Set<Element>();
    const mutated = new Set<Element>();
    const resizeObserver = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => measure());
    // A drag, a Flex Layout scale or a band resize moves the rail or a row by
    // writing an ancestor's style, without resizing the rail or the row.
    const mutationObserver = typeof MutationObserver === "undefined" ? null : new MutationObserver(() => measure());
    const observeSize = (element: Element) => {
      if (sized.has(element)) return;
      sized.add(element);
      resizeObserver?.observe(element);
    };
    const observeMutations = (element: Element) => {
      if (mutated.has(element)) return;
      mutated.add(element);
      mutationObserver?.observe(element, { attributes: true, attributeFilter: ["style", "class"], childList: true });
    };
    const observePath = (from: Element | null) => {
      const board = from?.closest(BOARD_SELECTOR) ?? document.body;
      for (let element = from; element; element = element.parentElement) {
        observeSize(element);
        observeMutations(element);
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
      const viewport: ViewportSize = {
        width: document.documentElement.clientWidth,
        height: document.documentElement.clientHeight,
      };
      const nudge = rail.querySelector<HTMLElement>(NUDGE_SELECTOR);
      if (nudge) {
        const gap = Number.parseFloat(getComputedStyle(rail).rowGap) || 0;
        footprints.set(wantedNudge, {
          footprint: nudgeFootprint(nudge.getBoundingClientRect(), railRect, gap, scale),
          viewport,
        });
      }
      const rows = Array.from(document.querySelectorAll<HTMLElement>(OPPONENT_ROWS_SELECTOR));
      for (const row of rows) observePath(row);
      // A tapped or attached card can reach past its row's box, and turns
      // without resizing anything: count each card's swept box too, as much of
      // it as its scrollports show.
      const boxes = rows.flatMap((row) => {
        const rowRect = row.getBoundingClientRect();
        const boardScale: RailScale = {
          x: row.offsetWidth > 0 ? rowRect.width / row.offsetWidth : 1,
          y: row.offsetHeight > 0 ? rowRect.height / row.offsetHeight : 1,
        };
        return [
          rowRect,
          ...Array.from(row.querySelectorAll<HTMLElement>(CARD_SELECTOR), (card) =>
            visibleRect(card, sweptCardBox(card, boardScale))),
        ];
      });
      setYields(nudgeWouldCoverOpponentRows(
        railRect, nudge !== null, rememberedFootprint(footprints.get(wantedNudge), viewport), scale, boxes));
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
