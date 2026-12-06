import { useLayoutEffect, useRef, useState } from "react";
import { flushSync } from "react-dom";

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
/** The focused opponent's rows viewport: the hint keeps clear of all of it. */
const OPPONENT_ROWS_SELECTOR = "[data-opponent-rows]";
/** An opponent's row outside that viewport: the hint keeps clear of its cards. */
const OPPONENT_CARDS_SELECTOR = "[data-opponent-cards]";
/**
 * The roots of what a row paints: each card, each element that stands for one
 * object or a group of them (a collapsed lands or support summary, a commander
 * card, an emblem chip), each control, the command dock, and each surface
 * marked `data-board-surface` (a card group with its badges, a summary tile
 * with its grip, a creature-grid header chip). A root counts with everything
 * inside it, so a card's exile ghosts, keyword strip, attachments, arrow and
 * corner badges count even where they reach past the card.
 */
const SURFACE_ROOT_SELECTOR = [
  "[data-permanent-card]", "[data-grouped-ids]", "[data-object-id]", "[data-command-dock]",
  "[data-board-surface]", "button", '[role="button"]', '[role="slider"]',
].join(", ");

/**
 * Every box an opponent row paints: each surface root and each element inside
 * it, as much of it as its scrollports show. Boxes are kept apart (never one
 * union), and empty ones are skipped, so a hidden element never stretches a box.
 */
function paintedBoxes(holder: Element): DOMRect[] {
  const elements = new Set<Element>();
  for (const root of Array.from(holder.querySelectorAll(SURFACE_ROOT_SELECTOR))) {
    if (elements.has(root)) continue;
    elements.add(root);
    for (const inner of Array.from(root.querySelectorAll("*"))) elements.add(inner);
  }
  const boxes: DOMRect[] = [];
  for (const element of elements) {
    const box = visibleRect(element);
    if (box.width > 0 && box.height > 0) boxes.push(box);
  }
  return boxes;
}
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
 * A first-run hint in the action rail (Learn Flow, then Sandbox tools, then
 * Report a card) yields (is not drawn) only while drawing it would put it over
 * an opponent's battlefield rows, so a land or an attached card there is never
 * covered. Everywhere the rail has room it shows as before. Measured from the
 * live rectangles, never a height constant. `wantedNudge` names the hint the
 * game wants in the rail (null for none); `boardLayout` names the board layout
 * in effect, since switching between the split and focused multiplayer boards
 * remounts the opponent rows.
 *
 * What it keeps clear of, in every board layout: the focused opponent's rows
 * viewport (`data-opponent-rows`: other, lands, support and command) as a
 * whole, and everything painted in the rows marked `data-opponent-cards`:
 * each opponent's creatures (the row of cards, or the crowded creature grid)
 * and a split pane's other row and middle row. What a row paints is each
 * surface root (`SURFACE_ROOT_SELECTOR`) with every element inside it, each as
 * its live rectangle as much as its scrollports show: a tapped or attached
 * card, its decorations, a collapsed summary, the command dock, a group's
 * badges. Those rows' empty space does not count, so the hint still shows
 * beside them.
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
 * mounting above another. A card turns (taps, untaps, lunges) by writing its
 * own `style` transform, and a decoration mounts or changes class without
 * resizing anything, so each card row's subtree is observed for `style`,
 * `class` and children too; that measure runs as the change is written, before
 * the frame is painted, and applies its answer at once, so a turning card or a
 * new decoration is never painted under the hint.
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
    // Observer callbacks apply a changed answer at once (`flushSync`); measures
    // inside this effect need not, and must not.
    let applyNow = false;
    let current: boolean | null = null;
    // Kept apart: an element first observed for size, as a sibling on one path,
    // still gets its mutation subscription when it lies on another path.
    const sized = new Set<Element>();
    const mutated = new Set<Element>();
    const resizeObserver = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => measure());
    // A drag, a Flex Layout scale or a band resize moves the rail or a row by
    // writing an ancestor's style, without resizing the rail or the row.
    const mutationObserver = typeof MutationObserver === "undefined" ? null : new MutationObserver(() => measure());
    // A card turns by writing its own transform, and a decoration (an attack
    // arrow, an exile ghost, a badge) mounts or changes class without resizing
    // anything, so each card row's subtree is watched for all three. One
    // observer per effect: a second observe() call on the same target with the
    // path observer would replace that observer's options there.
    const cardObserver = typeof MutationObserver === "undefined" ? null : new MutationObserver(() => measure());
    const cardRows = new Set<Element>();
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
      // The rows viewport counts whole (its cards are clipped to it); a card row
      // counts as what it paints.
      const rows = Array.from(document.querySelectorAll<HTMLElement>(OPPONENT_ROWS_SELECTOR));
      const cardHolders = Array.from(document.querySelectorAll<HTMLElement>(OPPONENT_CARDS_SELECTOR));
      for (const holder of rows) observePath(holder);
      for (const holder of cardHolders) {
        observePath(holder);
        if (!cardRows.has(holder)) {
          cardRows.add(holder);
          cardObserver?.observe(holder, { subtree: true, childList: true, attributes: true, attributeFilter: ["style", "class"] });
        }
      }
      const boxes = [
        ...rows.map((row) => row.getBoundingClientRect()),
        ...cardHolders.flatMap(paintedBoxes),
      ];
      const next = nudgeWouldCoverOpponentRows(
        railRect, nudge !== null, rememberedFootprint(footprints.get(wantedNudge), viewport), scale, boxes);
      // From an observer, apply a change before the frame is painted.
      if (next !== current && applyNow) flushSync(() => setYields(next));
      else setYields(next);
      current = next;
    };
    measure();
    const stopViewport = observeViewportSize(measure);
    // The measures above ran in this layout effect, already before paint.
    applyNow = true;
    document.addEventListener("scroll", measure, { capture: true, passive: true });
    return () => {
      resizeObserver?.disconnect();
      mutationObserver?.disconnect();
      cardObserver?.disconnect();
      stopViewport();
      document.removeEventListener("scroll", measure, { capture: true });
    };
  }, [wantedNudge, boardLayout]);

  return wantedNudge !== null && yields;
}
