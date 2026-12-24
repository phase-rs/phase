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
 * How far past its predicted band a hidden reading reaches: more than the
 * layout rounding between the rail laid out with and without the hint (0.11 px
 * measured on a 4-seat split board at 1600 x 1200), in viewport pixels.
 */
export const HIDDEN_ROUNDING_PX = 1;

/**
 * Whether a first-run hint in the action rail would sit over a card or row it
 * must keep clear of. The rail is bottom- and right-anchored, so the hint's band
 * is its footprint (at the rail's live scale) on top of the rest of the rail,
 * against the rail's right edge. The band includes the gap below the hint, so
 * the shown and hidden readings cover the same pixels (no flicker), up to
 * layout rounding: the rail laid out without the hint can sit a fraction of a
 * pixel off the one its footprint predicts. A hidden reading's band reaches
 * `HIDDEN_ROUNDING_PX` further up, so a row edge inside that sliver reads as
 * covered both ways and the hint stays yielded instead of returning and
 * yielding again. Only that band counts: the rail's own controls are not the
 * hint's to clear.
 */
export function nudgeWouldCoverCards(
  rail: Box,
  nudgeShown: boolean,
  footprint: NudgeFootprint | null,
  scale: RailScale,
  boxes: readonly Box[],
): boolean {
  if (footprint === null || footprint.height <= 0) return false;
  const height = footprint.height * scale.y;
  const top = nudgeShown ? rail.top : rail.top - height - HIDDEN_ROUNDING_PX;
  const bottom = nudgeShown ? rail.top + height : rail.top;
  const band: Box = { left: rail.right - footprint.width * scale.x, right: rail.right, top, bottom };
  return boxes.some((box) =>
    box.right > band.left && box.left < band.right
    && box.bottom > band.top && box.top < band.bottom);
}

const RAIL_SELECTOR = "[data-mobile-action-right]";
const NUDGE_SELECTOR = "[data-rail-nudge]";
/** The focused opponent's rows viewport: the hint keeps clear of all of it. */
const OPPONENT_ROWS_SELECTOR = "[data-opponent-rows]";
/**
 * The roots of the cards the hint keeps clear of: an opponent's rows outside a
 * focused viewport (`data-opponent-cards`), and the viewer's own battlefield
 * rows (`data-player-cards`, marked on the row content so the HUD over it is
 * not a card) and hand (`data-player-hand`). The marks survive
 * `useFitSeatZoom`'s still copy (`PAINTED_DATA`).
 */
const CARD_HOLDERS_SELECTOR = "[data-opponent-cards], [data-player-cards], [data-player-hand]";
/** The viewer's creature rows: with the hand, what a hint with no free spot still tries to leave clear. */
const OWN_CREATURES_SELECTOR = '[data-battlefield-row="creatures"], [data-debug-label="Creatures"]';
/**
 * The roots of what a row paints: each card, each element that stands for one
 * object or a group of them (a collapsed lands or support summary, a commander
 * card, an emblem chip), each control, the command dock, each surface marked
 * `data-board-surface` (a card group with its badges, a summary tile with its
 * grip, a creature-grid header chip), and a companion card. Everything inside
 * a root that shows counts (`paintedBoxes`), so a card's exile ghosts, keyword strip,
 * attachments, arrow and corner badges count even where they reach past the
 * card.
 */
const SURFACE_ROOT_SELECTOR = [
  "[data-permanent-card]", "[data-grouped-ids]", "[data-object-id]", "[data-command-dock]",
  "[data-board-surface]", "[data-companion-fan-card]", "button", '[role="button"]', '[role="slider"]',
].join(", ");

/** Computed `visibility` values that paint nothing. */
const VEILED: ReadonlySet<string> = new Set(["hidden", "collapse"]);

/** What a player can press, drag or focus: it counts whole, whatever it paints. */
const INTERACTIVE_SELECTOR = [
  "[role]", "[tabindex]", "button", "a", "input", "select", "textarea", "[data-permanent-card]",
].join(", ");

/** Computed `position` values that take a box out of its parent's flow. */
const OUT_OF_FLOW: ReadonlySet<string> = new Set(["absolute", "fixed"]);

/**
 * Whether a computed colour draws nothing: `transparent`, or a functional
 * colour whose alpha, where it has one, is 0 or 0%. The alpha is the fourth
 * part of a comma form (`rgba(0, 0, 0, 0)`) or what follows the slash of a
 * space form (`rgb(0 0 0 / 0)`, `color(srgb 1 0 0 / 0)`); a colour with
 * neither (`rgb(255, 0, 0)`) is opaque. An empty value is what a test DOM
 * without a cascade returns for an unset property; a browser always computes one.
 */
export function isClearColor(color: string): boolean {
  const value = color.trim().toLowerCase();
  if (value === "" || value === "transparent") return true;
  const open = value.indexOf("(");
  if (open < 0 || !value.endsWith(")")) return false;
  const inner = value.slice(open + 1, -1);
  const slash = inner.lastIndexOf("/");
  const commaParts = inner.split(",");
  const alpha = slash >= 0 ? inner.slice(slash + 1) : commaParts.length === 4 ? commaParts[3] : undefined;
  return alpha !== undefined && /^\s*[+-]?0*\.?0*%?\s*$/.test(alpha) && /0/.test(alpha);
}

/** Computed values that draw nothing, for properties whose initial value is `none`. */
const DRAWS_NOTHING: ReadonlySet<string> = new Set(["", "none"]);

/** A computed `content` that generates no pseudo-element. */
const NO_CONTENT: ReadonlySet<string> = new Set(["", "none", "normal"]);

/**
 * Whether an element draws nothing of its own: no background colour or image,
 * no border, outline or shadow, and no `::before` or `::after`. Anything else
 * it draws over its whole box, so it counts by that box.
 */
function drawsNothingItself(element: Element): boolean {
  const style = getComputedStyle(element);
  const value = (property: string) => style.getPropertyValue(property).trim();
  const noBorder = ["top", "right", "bottom", "left"].every((side) =>
    ["none", "hidden", ""].includes(value(`border-${side}-style`))
    || parseFloat(value(`border-${side}-width`) || "0") === 0);
  const noOutline = DRAWS_NOTHING.has(value("outline-style")) || parseFloat(value("outline-width") || "0") === 0;
  return isClearColor(value("background-color"))
    && DRAWS_NOTHING.has(value("background-image"))
    && noBorder
    && noOutline
    && DRAWS_NOTHING.has(value("box-shadow"))
    && ["::before", "::after"].every((pseudo) =>
      NO_CONTENT.has(getComputedStyle(element, pseudo).getPropertyValue("content").trim()));
}

/**
 * Every box a protected card row or the hand shows: each element under a
 * surface root, as much of it as its scrollports show. Boxes are kept apart (never one union), and
 * empty ones are skipped, so a hidden element never stretches a box. Two
 * kinds of element do not count, though their boxes remain:
 * - one whose computed `visibility` is `hidden` or `collapse`: a card veiled
 *   while its flight or animation stands in for it, and its exile ghosts. A
 *   child that sets `visibility: visible` inside it still counts;
 * - a wrapper around only those: an element that nobody presses or focuses,
 *   with no text of its own, that draws nothing itself (no background, border,
 *   outline, shadow or generated content), whose children in the flow (the
 *   ones its box is laid out from) are each veiled or such a wrapper
 *   themselves. A collapsed group's surface and ring wrappers around its
 *   veiled card are these; its ×N button, positioned over the wrapper, counts
 *   for itself. A wrapper that draws anything counts by its box.
 * An element with no children in the flow, and anything a player can press,
 * drag or focus, counts by its box alone: what it paints there (a font glyph
 * drawn by a pseudo-element, a transparent touch target) is never guessed at.
 * Opacity is not read: an element at `opacity: 0` counts. One fading in (an
 * attack arrow as it mounts, faded in natively by Motion) must count from its
 * first frame, and nothing tells this hook when such a fade starts.
 */
function paintedBoxes(holder: Element): { element: Element; box: DOMRect }[] {
  const elements = new Set<Element>();
  for (const root of Array.from(holder.querySelectorAll(SURFACE_ROOT_SELECTOR))) {
    if (elements.has(root) || root.closest("[data-layout-control]")) continue;
    elements.add(root);
    for (const inner of Array.from(root.querySelectorAll("*"))) elements.add(inner);
  }
  const isHidden = (element: Element) => VEILED.has(getComputedStyle(element).visibility);
  // Each answer is kept for this walk: a wrapper is asked about by each of its ancestors.
  const hollow = new Map<Element, boolean>();
  const isHollowWrapper = (element: Element): boolean => {
    const known = hollow.get(element);
    if (known !== undefined) return known;
    let answer = false;
    if (!element.matches(INTERACTIVE_SELECTOR)
      && !Array.from(element.childNodes).some((node) => node.nodeType === Node.TEXT_NODE && node.textContent?.trim())
      && drawsNothingItself(element)) {
      const inFlow = Array.from(element.children).filter((child) => !OUT_OF_FLOW.has(getComputedStyle(child).position));
      answer = inFlow.length > 0 && inFlow.every((child) => isHidden(child) || isHollowWrapper(child));
    }
    hollow.set(element, answer);
    return answer;
  };
  const boxes: { element: Element; box: DOMRect }[] = [];
  for (const element of elements) {
    const box = visibleRect(element);
    if (box.width <= 0 || box.height <= 0) continue;
    if (isHidden(element) || isHollowWrapper(element)) continue;
    boxes.push({ element, box });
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
 * an opponent's battlefield rows or cards. Among the places left it prefers one
 * clear of the viewer's own cards, then one clear of their creatures and hand,
 * and otherwise stands over their cards. Measured from the live
 * rectangles, never a height constant. `wantedNudge` names the hint the game
 * wants in the rail (null for none); `boardLayout` names the board layout in
 * effect, since switching between the split and focused multiplayer boards
 * remounts the protected rows.
 *
 * What it keeps clear of, in every board layout: the focused opponent's rows
 * viewport (`data-opponent-rows`: other, lands, support and command) as a
 * whole, and everything painted in the rows marked `data-opponent-cards`:
 * each opponent's creatures (the row of cards, or the crowded creature grid)
 * and a split pane's other row and middle row. The viewer's own cards count the
 * same way: everything painted in the battlefield rows marked
 * `data-player-cards` (creatures, lands, support, command and the other row),
 * including exile ghosts and decorations, and everything painted in the hand
 * marked `data-player-hand` (its cards, castable wings and companion). The
 * middle-row mark sits on the row itself, not the wrapper that also holds the
 * HUD, so the HUD is not counted as a card; the commander's home in the rail
 * (`data-commander-home`) is above this column, never under the hint's band.
 * What a row paints is each element under a surface root
 * (`SURFACE_ROOT_SELECTOR`), each as its live rectangle as much as its
 * scrollports show: a tapped or attached card, its decorations, a collapsed
 * summary, the command dock, a group's badges. Those rows' empty space does not
 * count, so the hint still shows beside them, and neither does what is veiled
 * (`visibility`) or a wrapper around only such things (`paintedBoxes`).
 *
 * The first-run order breaks ties only: a hint with a better spot is drawn
 * before an earlier one, and one passed over is not dismissed.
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
 * resizing anything, so each card holder's subtree is observed for `style`,
 * `class` and children too; that measure runs as the change is written, before
 * the frame is painted, and applies its answer at once, so a turning card or a
 * new decoration is never painted under the hint. Targets that leave the
 * document (a yielded hint, a remounted row) are let go at the next measure.
 *
 * A measure never leaves the hint painted over an opponent's card. The mutation records its own commit writes (the hint mounting or
 * unmounting) are dropped rather than measured again, and a hint just drawn is
 * read again: drawing it re-renders the page, which can move a card, and if it
 * now covers it yields in the same measure. A hidden reading takes the layout
 * rounding as covered (`nudgeWouldCoverCards`), so an edge between the
 * drawn and the predicted band does not draw it again. A measure whose draws
 * end back at the hint they began with is not repeated until what it measured
 * changes. The rail's resize after
 * such a commit still reaches the size observer on the next frame, so a card
 * whose box changes with each draw is measured again each frame while that
 * lasts, each time ending yielded.
 */
export function useFittingRailNudge(wanted: readonly string[], boardLayout: string): string | null {
  // undefined: not measured yet, so the first wanted hint is drawn to be measured.
  const [choice, setChoice] = useState<string | null | undefined>(undefined);
  // The hint last drawn with room; it keeps its place while it still has it.
  const heldRef = useRef<string | null>(null);
  const wantedKey = wanted.join(" ");
  const footprintsRef = useRef<Map<string, RememberedFootprint> | null>(null);
  // The hints that were clear of the opponents' cards when last drawn.
  const drawnClearRef = useRef<Set<string> | null>(null);

  useLayoutEffect(() => {
    const ids = wantedKey ? wantedKey.split(" ") : [];
    if (ids.length === 0) {
      heldRef.current = null;
      setChoice(undefined);
      return;
    }
    const footprints = (footprintsRef.current ??= new Map());
    const drawnClear = (drawnClearRef.current ??= new Set());
    // Observer callbacks apply a changed answer at once (`flushSync`); measures
    // inside this effect need not, and must not.
    let applyNow = false;
    let current: string | null | undefined;
    // What the last `read` measured, and the measured board whose draws ended back at the hint they began with.
    let measured: () => string = () => "";
    let triedInVain: string | null = null;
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
    // GamePage unmounts a yielded hint and mounts a new one when it returns, and
    // a row can remount, so each measure first lets go of every target that has
    // left the document: one priority window may yield and return many times.
    // A MutationObserver holds its targets weakly (the target holds the
    // registration), so dropping them from the sets is enough there.
    const forgetDetached = () => {
      for (const element of sized) {
        if (element.isConnected) continue;
        sized.delete(element);
        resizeObserver?.unobserve(element);
      }
      for (const element of mutated) if (!element.isConnected) mutated.delete(element);
      for (const element of cardRows) if (!element.isConnected) cardRows.delete(element);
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
    /** The hint to draw: the held one while it has room, else the first that does;
     *  null when none has, undefined with no rail. */
    const read = (rejected: Set<string>, crowded: Set<string>): string | null | undefined => {
      forgetDetached();
      const rail = document.querySelector<HTMLElement>(RAIL_SELECTOR);
      if (!rail) return undefined;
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
      const drawn = nudge ? nudge.getAttribute("data-rail-nudge") || ids[0] : null;
      if (nudge && drawn) {
        const gap = Number.parseFloat(getComputedStyle(rail).rowGap) || 0;
        footprints.set(drawn, {
          footprint: nudgeFootprint(nudge.getBoundingClientRect(), railRect, gap, scale),
          viewport,
        });
      }
      // The rows viewport counts whole (its cards are clipped to it); a card row
      // counts as what it paints.
      const rows = Array.from(document.querySelectorAll<HTMLElement>(OPPONENT_ROWS_SELECTOR));
      // A seat being measured again (useFitSeatZoom) is not what is on screen: its still copy is, and carries the same marks.
      const cardHolders = Array.from(document.querySelectorAll<HTMLElement>(CARD_HOLDERS_SELECTOR))
        .filter((holder) => !holder.closest("[data-seat-held]"));
      for (const holder of rows) observePath(holder);
      for (const holder of cardHolders) {
        observePath(holder);
        if (!cardRows.has(holder)) {
          cardRows.add(holder);
          cardObserver?.observe(holder, { subtree: true, childList: true, attributes: true, attributeFilter: ["style", "class"] });
        }
      }
      // The opponents' rows and cards, which no hint covers; the viewer's own, and of those the hand and creatures.
      const theirs: Box[] = rows.map((row) => row.getBoundingClientRect());
      const own: Box[] = [];
      const ownGuarded: Box[] = [];
      for (const holder of cardHolders) {
        const painted = paintedBoxes(holder);
        if (holder.matches("[data-opponent-cards]")) {
          theirs.push(...painted.map(({ box }) => box));
          continue;
        }
        for (const { element, box } of painted) {
          own.push(box);
          if (holder.matches("[data-player-hand]") || element.closest(OWN_CREATURES_SELECTOR)) ownGuarded.push(box);
        }
      }
      measured = () => JSON.stringify([drawn, viewport, [railRect, ...theirs, ...own].map(({ left, right, top, bottom }) => [left, right, top, bottom])]);
      const footprintOf = (id: string) => rememberedFootprint(footprints.get(id), viewport);
      // The rail without the hint it draws now: another hint would stand on that.
      const bare = {
        left: railRect.left,
        right: railRect.right,
        bottom: railRect.bottom,
        top: railRect.top + (drawn ? (footprintOf(drawn)?.height ?? 0) * scale.y : 0),
      };
      // A hint never drawn at this size counts as fitting, so that drawing it measures it.
      const clearOf = (id: string, boxes: readonly Box[]) =>
        !nudgeWouldCoverCards(id === drawn ? railRect : bare, id === drawn, footprintOf(id), scale, boxes);
      const allowed = (id: string) => !rejected.has(id) && clearOf(id, theirs);
      const free = (id: string) => !crowded.has(id) && allowed(id) && clearOf(id, own);
      // Found covering as drawn: not chosen as such again in this measure.
      if (drawn && !allowed(drawn)) {
        rejected.add(drawn);
        drawnClear.delete(drawn);
      } else if (drawn) {
        drawnClear.add(drawn);
        if (!free(drawn)) crowded.add(drawn);
      }
      // Best first: a free spot, then clear of the viewer's creatures and hand, then anywhere the opponents' cards allow.
      // With no free spot a hint still shows: better over some of the viewer's own cards than never seen.
      const rank = (id: string) =>
        !allowed(id) ? null : free(id) ? 0 : clearOf(id, ownGuarded) ? 1 : 2;
      const ranked = ids.map((id) => ({ id, tier: rank(id) })).filter((entry) => entry.tier !== null);
      const best = Math.min(...ranked.map((entry) => entry.tier!));
      // The hint last drawn keeps its place among the best; a better spot for another takes over.
      // With none predicted to fit, one last seen clear is drawn again and judged on screen: a hidden
      // reading's rounding allowance can refuse a hint that does fit, leaving none showing.
      const next = ranked.find((entry) => entry.tier === best && entry.id === heldRef.current)?.id
        ?? ranked.find((entry) => entry.tier === best)?.id
        ?? ids.find((id) => drawnClear.has(id) && !rejected.has(id)) ?? null;
      if (nudge) {
        // A hint standing over a card closes on a tap anywhere on it.
        const tip = nudge.getBoundingClientRect();
        nudge.toggleAttribute("data-rail-covering", own.some((box) =>
          box.right > tip.left && box.left < tip.right && box.bottom > tip.top && box.top < tip.bottom));
      }
      if (next === null) heldRef.current = null;
      else if (next === drawn) heldRef.current = drawn;
      return next;
    };
    // From an observer, apply a change before the frame is painted. The commit
    // (the hint mounting or unmounting, and what renders with it) writes to
    // observed elements: those records echo this answer, so they are dropped.
    const apply = (next: string | null) => {
      flushSync(() => setChoice(next));
      current = next;
      mutationObserver?.takeRecords();
      cardObserver?.takeRecords();
      // A hint that just yielded has left the document: let it go now.
      forgetDetached();
    };
    const measure = () => {
      const rejected = new Set<string>();
      const crowded = new Set<string>();
      let next = read(rejected, crowded);
      if (next === undefined) return;
      if (!applyNow) {
        setChoice(next);
        current = next;
        return;
      }
      if (next === current) {
        triedInVain = null;
        return;
      }
      // An animation can write its styles just after a commit, too late for `takeRecords`: the measure those records start would
      // draw the same hints in vain again, forever and without a frame between. Only a board that has changed is worth another try.
      const before = measured();
      if (before === triedInVain) return;
      const began = current;
      // A hint just drawn is read again: drawing it re-renders the page, which
      // can move what is read (a card re-rendered mid-turn). If it now covers,
      // it gives way, so it is never painted over a card; each hint is rejected
      // at most once, so a measure cannot go back and forth.
      for (let tries = 0; tries <= ids.length && next !== undefined && next !== current; tries++) {
        apply(next);
        next = read(rejected, crowded);
      }
      triedInVain = current === began ? before : null;
    };
    measure();
    const stopViewport = observeViewportSize(measure);
    // The measures above ran in this layout effect, already before paint.
    applyNow = true;
    document.addEventListener("scroll", measure, { capture: true, passive: true });
    // A row or the hand can slide to its place by CSS alone (the hand's centring), with no write on the way there.
    const settled = (event: Event) => {
      const { propertyName } = event as TransitionEvent;
      if (propertyName === "left" || propertyName === "transform") measure();
    };
    document.addEventListener("transitionend", settled, { capture: true, passive: true });
    document.addEventListener("transitioncancel", settled, { capture: true, passive: true });
    return () => {
      resizeObserver?.disconnect();
      mutationObserver?.disconnect();
      cardObserver?.disconnect();
      stopViewport();
      document.removeEventListener("scroll", measure, { capture: true });
      document.removeEventListener("transitionend", settled, { capture: true });
      document.removeEventListener("transitioncancel", settled, { capture: true });
    };
  }, [wantedKey, boardLayout]);

  if (choice === null) return null;
  return choice !== undefined && wanted.includes(choice) ? choice : wanted[0] ?? null;
}
