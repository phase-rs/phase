import { scrollportRect } from "../utils/visibleRect.ts";
import type { ObjectId } from "../adapter/types.ts";
import type { CardPose } from "../components/animation/cardVfx/cardAnchors.ts";
import {
  stackCornerBadgeGeometry, stackNameTagHitTopPx, stackNameTagLeftPx, stackNameTagMaxWidthPx,
  stackNameTagPillHeightPx, stackNameTagPillOffsetPx, STACK_CORNER_BADGE_RIGHT_REACH_PX,
  STACK_NAME_TAG_CARD_WIDTH_SHARE,
} from "../components/stack/stackLayout.ts";
import { cardImageDecoded } from "../components/card/DecodedCardImage.tsx";

export const PENDING_CAST_HOLD_STYLE = { left: "clamp(16px, 5vw, 96px)", top: "38vh", width: 80, height: 112 } as const;
/** Smallest readable fitted card width before the copy falls back to the side pose. */
export const PENDING_CAST_HOLD_MIN_WIDTH = 40;
/** The held copy's "Casting…" tag sticks `-right-1` (4px) past its right edge. */
export const PENDING_CAST_HOLD_TAG_RIGHT_REACH = STACK_CORNER_BADGE_RIGHT_REACH_PX;

/** How far the held copy's "Casting…" tag and controller pill reach outside
 *  its card box. The tag's reach is read from its own style geometry: its top
 *  offset above the card and its height (top offset + badge height = the
 *  badge's bottom edge, which can only cross below a card shorter than the
 *  badge), plus `-right-1` past the card's right edge. The pill's reaches come
 *  from `pendingCastHoldNameReach`. The fit reserves these reaches inside the
 *  panel's visible box. */
export function pendingCastHoldTagReach(cardWidth: number, cardHeight: number): { top: number; bottom: number; right: number } {
  const badge = stackCornerBadgeGeometry(cardWidth, cardHeight);
  const name = pendingCastHoldNameReach(cardWidth, cardHeight);
  return {
    top: Math.max(0, -badge.top, name.top),
    bottom: Math.max(0, badge.top + badge.height - cardHeight, name.bottom),
    right: Math.max(PENDING_CAST_HOLD_TAG_RIGHT_REACH, name.right),
  };
}

/** How far the held copy's controller pill reaches outside its card box, read
 *  from the name tag geometry the stack entry uses for a spell: the pill sits
 *  at the hit box's top plus its pill offset, `stackNameTagLeftPx` in, no wider
 *  than its own cap and the card-width share (and never narrower than its own
 *  minimum width, which wins over `max-width`). */
export function pendingCastHoldNameReach(cardWidth: number, cardHeight: number): { top: number; bottom: number; left: number; right: number } {
  const cardSize = { width: cardWidth, height: cardHeight };
  const left = stackNameTagLeftPx(cardSize, true, "left", false, false);
  const top = stackNameTagHitTopPx(cardHeight) + stackNameTagPillOffsetPx(cardHeight);
  const pillHeight = stackNameTagPillHeightPx(cardHeight);
  const width = Math.max(
    pillHeight,
    Math.min(stackNameTagMaxWidthPx(cardHeight), cardWidth * STACK_NAME_TAG_CARD_WIDTH_SHARE),
  );
  return {
    top: Math.max(0, -top),
    bottom: Math.max(0, top + pillHeight - cardHeight),
    left: Math.max(0, -left),
    right: Math.max(0, left + width - cardWidth),
  };
}

export interface PendingCastHoldReach {
  top: number;
  bottom: number;
  left: number;
  right: number;
}

/** Everything the held copy paints outside its card box: its "Casting…" tag
 *  and its controller pill. The fit reserves all four reaches inside the
 *  panel's visible box. */
export function pendingCastHoldReach(cardWidth: number, cardHeight: number): PendingCastHoldReach {
  const tag = pendingCastHoldTagReach(cardWidth, cardHeight);
  const name = pendingCastHoldNameReach(cardWidth, cardHeight);
  return {
    top: tag.top,
    bottom: tag.bottom,
    left: name.left,
    right: tag.right,
  };
}

const COLLAPSED_TAB_SELECTOR = '[data-testid="stack-collapsed-tab"]';
const STACK_PANEL_SELECTOR = '[data-testid="stack-panel"]';
const STACK_PILE_SCROLLER_SELECTOR = "[data-stack-pile-scroller]";
const FALLBACK_BLOCKER_SELECTOR = '[data-game-log-panel], [data-hand-card], [data-zone-fan-card], [data-hand-lift]';
const CLIPPING_OVERFLOW: Record<string, true> = { auto: true, clip: true, hidden: true, scroll: true };

/** What the hold draws: the copy standing in the stack slot, the clamped side
 *  fallback when there is no stack UI at all, or nothing when the stack UI
 *  cannot fit the copy (or the fallback has no clear spot). */
export type PendingCastHoldMode = "in-slot" | "none" | "fallback";

/** Where the held copy is drawn. `mode === "none"` draws no copy (zero rect);
 *  `mode === "fallback"` has no panel box (zero panel). */
export interface PendingCastSlot {
  mode: PendingCastHoldMode;
  rect: DOMRect;
  /** The stack panel's visible box the copy was fitted inside.
   *  Zero-sized unless the stack UI is measurable. */
  panel: DOMRect;
}

/** The element whose box is the pending cast's stack slot: its stack entry, else
 *  the collapsed stack tab. Null when neither can be measured. */
export function pendingCastHoldSlotElement(id: ObjectId): Element | null {
  const entry = document.querySelector(`[data-stack-entry="${id}"], [data-stack-entry][data-grouped-ids~="${id}"]`);
  const tab = document.querySelector(COLLAPSED_TAB_SELECTOR);
  for (const element of [entry, tab]) {
    const rect = element?.getBoundingClientRect();
    if (rect && rect.width > 0 && rect.height > 0) return element;
  }
  return null;
}

const clamp = (value: number, min: number, max: number) => Math.min(Math.max(value, min), max);

const ZERO_RECT = () => new DOMRect(0, 0, 0, 0);

function intersectRects(a: DOMRect, b: DOMRect): DOMRect {
  const left = Math.max(a.left, b.left);
  const top = Math.max(a.top, b.top);
  const right = Math.min(a.right, b.right);
  const bottom = Math.min(a.bottom, b.bottom);
  return right > left && bottom > top ? new DOMRect(left, top, right - left, bottom - top) : ZERO_RECT();
}

function overlaps(a: DOMRect, b: DOMRect): boolean {
  return a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
}

/** The part of `rect` not clipped by the viewport or by any ancestor between
 *  `element` and the body whose overflow is other than visible. */
export function visibleSlotBand(element: Element, rect: DOMRect): DOMRect {
  let left = Math.max(rect.left, 0);
  let top = Math.max(rect.top, 0);
  let right = Math.min(rect.right, window.innerWidth || Number.POSITIVE_INFINITY);
  let bottom = Math.min(rect.bottom, window.innerHeight || Number.POSITIVE_INFINITY);
  for (let node = element.parentElement; node !== null && node !== document.body; node = node.parentElement) {
    const style = getComputedStyle(node);
    const clipsX = CLIPPING_OVERFLOW[style.overflowX] === true;
    const clipsY = CLIPPING_OVERFLOW[style.overflowY] === true;
    if (!clipsX && !clipsY) continue;
    const port = scrollportRect(node);
    if (clipsX) {
      left = Math.max(left, port.left);
      right = Math.min(right, port.right);
    }
    if (clipsY) {
      top = Math.max(top, port.top);
      bottom = Math.min(bottom, port.bottom);
    }
  }
  return right > left && bottom > top
    ? new DOMRect(left, top, right - left, bottom - top)
    : ZERO_RECT();
}

/** The box the stack paints for its panel: the panel, its clipping shell and
 *  the pile scroller, intersected with every clipping ancestor and the viewport.
 *  The collapsed tab is the panel when the stack is collapsed. */
function panelVisibleBox(element: Element, entryRect: DOMRect): DOMRect {
  if (element.matches(COLLAPSED_TAB_SELECTOR)) return visibleSlotBand(element, entryRect);
  const panel = document.querySelector(STACK_PANEL_SELECTOR);
  if (panel === null) return ZERO_RECT();
  const panelRect = panel.getBoundingClientRect();
  if (!(panelRect.width > 0 && panelRect.height > 0)) return ZERO_RECT();
  let box = visibleSlotBand(panel, panelRect);
  const scroller = document.querySelector(STACK_PILE_SCROLLER_SELECTOR);
  if (scroller !== null) {
    const port = scrollportRect(scroller);
    if (!(port.width > 0 && port.height > 0)) return ZERO_RECT();
    // The scroller's own ancestors include the panel's clipping inner shell.
    box = intersectRects(box, visibleSlotBand(scroller, port));
  }
  return box;
}

/** Largest copy that stays inside the panel's visible box together with its
 *  "Casting…" tag: the tag's reach (from its own style geometry) above the
 *  card and past its right edge; the entry itself when it fits, else scaled
 *  from its aspect ratio and anchored at its left/top, moved inward only as
 *  needed. The tag's geometry depends on the card size, so the scale is
 *  iterated to the size the copy actually draws. Null when the copy (or its
 *  tag) cannot fit at the minimum readable width. */
function fittedSlotRect(entry: DOMRect, panel: DOMRect): DOMRect | null {
  let scale = 1;
  let reach = pendingCastHoldReach(entry.width, entry.height);
  let settled = false;
  for (let pass = 0; pass < 16; pass++) {
    const innerWidth = panel.width - reach.left - reach.right;
    const innerHeight = panel.height - reach.top - reach.bottom;
    if (!(innerWidth > 0 && innerHeight > 0)) return null;
    const fitted = Math.min(1, innerWidth / entry.width, innerHeight / entry.height);
    const next = pendingCastHoldReach(entry.width * fitted, entry.height * fitted);
    settled = Math.abs(fitted - scale) < 1e-9
      && next.top === reach.top && next.bottom === reach.bottom
      && next.left === reach.left && next.right === reach.right;
    scale = fitted;
    reach = next;
    if (settled) break;
  }
  if (!settled) return null;
  const width = entry.width * scale;
  const height = entry.height * scale;
  if (width + 1e-6 < PENDING_CAST_HOLD_MIN_WIDTH) return null;
  const innerLeft = panel.left + reach.left;
  const innerTop = panel.top + reach.top;
  const innerRight = panel.right - reach.right;
  const innerBottom = panel.bottom - reach.bottom;
  const left = clamp(entry.left, innerLeft, innerRight - width);
  const top = clamp(entry.top, innerTop, innerBottom - height);
  return new DOMRect(left, top, width, height);
}

/** The old left-edge fallback pose at 80x112, shrunk only if the viewport is
 *  smaller, clamped fully on screen in pixels and kept clear of the game log
 *  panel, hand cards and the hand lift container. Null when no clear spot
 *  exists. */
export function pendingCastHoldFallbackRect(): DOMRect | null {
  const viewportWidth = window.innerWidth;
  const viewportHeight = window.innerHeight;
  const { width: baseWidth, height: baseHeight } = PENDING_CAST_HOLD_STYLE;
  const scale = Math.min(1, viewportWidth / baseWidth, viewportHeight / baseHeight);
  const width = baseWidth * scale;
  const height = baseHeight * scale;
  const maxLeft = Math.max(0, viewportWidth - width);
  const maxTop = Math.max(0, viewportHeight - height);
  const left = clamp(clamp(viewportWidth * 0.05, 16, 96), 0, maxLeft);
  const top = clamp(viewportHeight * 0.38, 0, maxTop);
  const base = new DOMRect(left, top, width, height);
  const blockers = Array.from(document.querySelectorAll(FALLBACK_BLOCKER_SELECTOR), (node) => node.getBoundingClientRect())
    .filter((rect) => rect.width > 0 && rect.height > 0);
  if (!blockers.some((blocker) => overlaps(base, blocker))) return base;
  // Prefer shifting vertically (above the log or hand), then horizontally.
  const tops = Array.from(new Set([
    top,
    ...blockers.flatMap((blocker) => [blocker.top - height, blocker.bottom]),
  ].map((value) => clamp(value, 0, maxTop)))).sort((a, b) => Math.abs(a - top) - Math.abs(b - top));
  const lefts = Array.from(new Set([
    left,
    ...blockers.flatMap((blocker) => [blocker.left - width, blocker.right]),
  ].map((value) => clamp(value, 0, maxLeft)))).sort((a, b) => Math.abs(a - left) - Math.abs(b - left));
  for (const nextTop of tops) {
    for (const nextLeft of lefts) {
      const candidate = new DOMRect(nextLeft, nextTop, width, height);
      if (!blockers.some((blocker) => overlaps(candidate, blocker))) return candidate;
    }
  }
  return null;
}

/** The pending cast's stack slot: its stack entry fitted inside the stack
 *  panel's visible box, else the collapsed tab fitted inside its own visible box.
 *  Any measurable stack UI that cannot fit the card together with its "Casting…"
 *  tag (including the tag's reach and minimum 40px width) draws no held copy.
 *  Only when there is no stack UI at all does the clamped left-edge fallback
 *  apply, and only when it has a clear spot. */
export function pendingCastHoldSlot(id: ObjectId): PendingCastSlot {
  const element = pendingCastHoldSlotElement(id);
  if (element === null) {
    const panelEl = document.querySelector(STACK_PANEL_SELECTOR);
    const panelRect = panelEl?.getBoundingClientRect();
    if (panelEl && panelRect && panelRect.width > 0 && panelRect.height > 0) {
      const visible = visibleSlotBand(panelEl, panelRect);
      if (visible.width > 0 && visible.height > 0) {
        return { mode: "none", rect: ZERO_RECT(), panel: visible };
      }
    }
    const rect = pendingCastHoldFallbackRect();
    return rect === null
      ? { mode: "none", rect: ZERO_RECT(), panel: ZERO_RECT() }
      : { mode: "fallback", rect, panel: ZERO_RECT() };
  }
  const entry = element.getBoundingClientRect();
  const panel = panelVisibleBox(element, entry);
  if (!(panel.width > 0 && panel.height > 0)) return { mode: "none", rect: ZERO_RECT(), panel };
  const fitted = fittedSlotRect(entry, panel);
  if (fitted === null) return { mode: "none", rect: ZERO_RECT(), panel };
  return { mode: "in-slot", rect: fitted, panel };
}

/** An element the flight veil has hidden (`visibility: hidden`) is not a
 *  painted surface: a flight neither starts from it nor treats it as a drawn
 *  copy. */
function paintedSurface<T extends HTMLElement>(el: T | null): T | null {
  if (!el) return null;
  return el.style.visibility === "hidden" || getComputedStyle(el).visibility === "hidden" ? null : el;
}

/** The first stack entry element carrying `id` or grouping it. With `live`, a row
 *  that is on its way out is passed over: it can still group an id that the row
 *  taking its place now stands for. */
function stackEntryElement(id: ObjectId, live = false): HTMLElement | null {
  for (const entry of document.querySelectorAll<HTMLElement>("[data-stack-entry]")) {
    if (live && entry.hasAttribute("data-stack-departing")) continue;
    if (entry.dataset.stackEntry === String(id) || entry.dataset.groupedIds?.split(" ").includes(String(id))) return entry;
  }
  return null;
}

/** A pending cast's held copy, while it is actually drawn (not hidden behind
 *  a cast flight's own mask). Its hold veil replaces the stack entry. */
export function drawnPendingCastHold(id: ObjectId): HTMLElement | null {
  return paintedSurface(document.querySelector<HTMLElement>(`[data-pending-cast-hold="${id}"]`));
}

/** Whether the stack entry that supplies a cancelled cast's start pose is
 *  hidden behind its incoming cast flight. The veiled entry keeps its layout,
 *  so `stackCardPose` alone would still measure it. An unmounted entry leaves
 *  the pose to the collapsed tab or panel, which the veil never hides. */
export function stackEntryHidden(id: ObjectId): boolean {
  const entry = stackEntryElement(id);
  return entry !== null && paintedSurface(entry) === null;
}

/** Where the held copy stands: its mounted box, else the slot's fitted or
 *  fallback rect. When no copy is drawn because the stack UI cannot fit it, a
 *  flight to the stack aims at the stack entry/tab (`stackCardPose`). Null when
 *  neither a copy nor a stack pose can be measured. */
export function pendingCastHoldPose(id?: ObjectId): CardPose | null {
  const selector = id === undefined ? "[data-pending-cast-hold]" : `[data-pending-cast-hold="${id}"]`;
  const hold = document.querySelector(selector)?.getBoundingClientRect();
  if (hold && hold.width > 0) return pose(hold);
  if (id !== undefined) {
    const slot = pendingCastHoldSlot(id);
    if (slot.mode === "in-slot" || slot.mode === "fallback") return pose(slot.rect);
    return stackCardPose(id);
  }
  const fallback = pendingCastHoldFallbackRect();
  return fallback === null ? null : pose(fallback);
}

function pose(rect: DOMRect, w = rect.width, h = rect.height): CardPose {
  return { x: rect.left + rect.width / 2, y: rect.top + rect.height / 2, w, h, angleDeg: 0 };
}

/** Whether the stack shows all of an entry. */
function wholeStackEntry(rect: DOMRect): boolean {
  const clip = document.querySelector("[data-stack-pile-scroller]")?.getBoundingClientRect();
  return rect.width > 0 && rect.height > 0
    && rect.left >= Math.max(0, clip?.left ?? 0) && rect.right <= Math.min(window.innerWidth, clip?.right ?? Infinity)
    && rect.top >= Math.max(0, clip?.top ?? 0) && rect.bottom <= Math.min(window.innerHeight, clip?.bottom ?? Infinity);
}

/** The entry the open stack shows whole, if it does. */
function shownStackEntry(id: ObjectId): HTMLElement | null {
  const tab = document.querySelector('[data-testid="stack-collapsed-tab"]')?.getBoundingClientRect();
  const entry = tab && tab.width > 0 ? null : stackEntryElement(id, true);
  return entry && wholeStackEntry(entry.getBoundingClientRect()) ? entry : null;
}

/** What a shown entry paints its card with: its image, whose `currentSrc` is the rung the browser chose,
 *  or the name it writes once it has settled without one. Null while it is still loading or is not shown. */
export function stackEntryShownPicture(id: ObjectId): HTMLImageElement | { label: string } | null {
  const entry = shownStackEntry(id);
  if (!entry) return null;
  const image = entry.querySelector("img");
  if (image) return image;
  if (entry.querySelector("[data-stack-art-loading]")) return null;
  return { label: entry.querySelector<HTMLElement>("[data-stack-art-label]")?.dataset.stackArtLabel ?? "" };
}

/** Whether an entry the open stack shows still has its picture on the way. One
 *  that has settled without a picture has nothing more to wait for. */
export function stackEntryPicturePending(id: ObjectId): boolean {
  const entry = shownStackEntry(id);
  if (!entry) return false;
  const picture = entry.querySelector("img");
  return picture ? !cardImageDecoded(picture) : entry.querySelector("[data-stack-art-loading]") !== null;
}

/** A clipped or collapsed stack's control is a better anchor than its offscreen entries:
 *  an entry is an anchor only while the stack shows all of it. */
export function stackCardPose(id: ObjectId, { live = false } = {}): CardPose | null {
  const tab = document.querySelector('[data-testid="stack-collapsed-tab"]')?.getBoundingClientRect();
  if (tab && tab.width > 0) return pose(tab, 80, 112);
  const panel = document.querySelector('[data-testid="stack-panel"]')?.getBoundingClientRect();
  const panelPose = panel && panel.width > 0 ? pose(panel, 80, 112) : null;
  const entry = stackEntryElement(id, live);
  if (entry === null) return null;
  const rect = entry.getBoundingClientRect();
  return wholeStackEntry(rect) ? pose(rect) : panelPose;
}
