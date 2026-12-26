import { type RefObject, useLayoutEffect } from "react";

/** Longer than the permanent tap spring takes to settle. */
const TILT_SETTLE_MS = 900;
/** Never move a row further than a small tilt can reach. */
const MAX_NUDGE_PX = 24;

/**
 * Where a card paints once its tap animation has finished: its tap angle about its current centre. Measuring the live transform
 * instead would read the card mid-spring (or before the spring starts) and nudge by the wrong amount.
 */
function restingBox(card: Element): { left: number; right: number; top: number; bottom: number } {
  const now = card.getBoundingClientRect();
  // An attached permanent turns with its host, so only an outermost card is projected.
  if (!(card instanceof HTMLElement) || !card.offsetHeight || card.parentElement?.closest("[data-permanent-card]")) return now;
  const { offsetWidth: width, offsetHeight: height } = card;
  const transform = getComputedStyle(card).transform;
  const matrix = transform === "none" ? null : new DOMMatrixReadOnly(transform);
  const live = matrix ? Math.abs(Math.atan2(matrix.b, matrix.a)) : 0;
  const rest = Number(card.dataset.tapAngle ?? 0) * Math.PI / 180;
  // Screen pixels per layout pixel (the seat may be zoomed).
  const scale = now.height / (width * Math.sin(live) + height * Math.cos(live));
  const halfWidth = scale * (width * Math.cos(rest) + height * Math.sin(rest)) / 2;
  const halfHeight = scale * (width * Math.sin(rest) + height * Math.cos(rest)) / 2;
  const x = (now.left + now.right) / 2, y = (now.top + now.bottom) / 2;
  return { left: x - halfWidth, right: x + halfWidth, top: y - halfHeight, bottom: y + halfHeight };
}

const isTilted = (card: Element): boolean => card.closest("[data-tap-angle]") !== null;

/** What scrolls creatures out of view: the crowded panel, or a row that scrolls itself. */
export const SCROLLPORT = '[data-card-swing-clip], [data-battlefield-row][style*="overflow-y"]';

/** The part of a card's resting box its scrolled row actually shows: a card scrolled out of view touches nothing. */
function shownBox(card: Element): ReturnType<typeof restingBox> {
  const box = restingBox(card);
  const clip = card.closest(SCROLLPORT)?.getBoundingClientRect();
  return clip ? { ...box, top:Math.max(box.top, clip.top), bottom: Math.min(box.bottom, clip.bottom) } : box;
}

/**
 * A small tilt reserves no height, so the viewer's tapped creatures and the opponent's can reach each other across the middle line.
 * Move the viewer's creature row down by exactly what their painted boxes need, and not at all when they are clear: nothing shrinks.
 * Only the viewer's row does this (it sets `--tilt-away`); the opponent's row has lands above it.
 */
export function useTiltClearance(rowRef: RefObject<HTMLDivElement | null>, enabled: boolean, onlyIntoFreeSpace: boolean): void {
  useLayoutEffect(() => {
    const row = rowRef.current;
    if (!row || !enabled || getComputedStyle(row).getPropertyValue("--tilt-away").trim() !== "1") return;
    const facingCards = () => document.querySelectorAll('[data-debug-label="Opp Creatures"] [data-permanent-card]');
    const clear = () => {
      row.style.top = "";
      const facing = Array.from(facingCards(), (card) => ({ ...shownBox(card), tilted: isTilted(card) }));
      let need = 0;
      // Free space under this row: how far it can drop before a card reaches one of your own below it. A phone has none to spare,
      // and there keeping the two sides apart comes first.
      let room = MAX_NUDGE_PX;
      const below = Array.from(row.closest('[data-testid^="player-area-"]')?.querySelectorAll("[data-permanent-card]") ?? [])
        .filter((card) => !row.contains(card)).map(restingBox);
      for (const card of row.querySelectorAll("[data-permanent-card]")) {
        const own = restingBox(card);
        for (const other of below) {
          if (Math.min(own.right, other.right) <= Math.max(own.left, other.left) || other.top < own.top) continue;
          room = Math.min(room, Math.max(0, other.top - own.bottom));
        }
        for (const other of facing) {
          // Only a tilt is this nudge's business: two untapped rows are where the layout put them.
          if (!other.tilted && !isTilted(card)) continue;
          if (other.bottom <= other.top || Math.min(own.right, other.right) <= Math.max(own.left, other.left) || other.top >= own.top) continue;
          need = Math.max(need, other.bottom - own.top);
        }
      }
      const drop = Math.min(Math.ceil(need), onlyIntoFreeSpace ? Math.floor(room) : MAX_NUDGE_PX);
      // The boxes are measured on screen; inside a zoomed seat a CSS pixel is smaller than a screen pixel.
      const zoom = Number(row.closest<HTMLElement>('[style*="--seat-zoom:"]')?.style.zoom || 1);
      if (drop > 0) row.style.top = `${drop / zoom}px`;
    };
    clear();
    // Either side's rows can be sized after this commit, without this row rendering again.
    const resized = new ResizeObserver(clear);
    const bands = [row.parentElement, ...document.querySelectorAll('[data-debug-label="Opp Creatures"]')].filter((band) => band !== null);
    for (const box of [...bands, ...row.querySelectorAll("[data-permanent-card]"), ...facingCards()]) resized.observe(box);
    // A card can still be sliding (an attack, a reorder) after this commit.
    const settled = window.setTimeout(clear, TILT_SETTLE_MS);
    window.addEventListener("resize", clear);
    // Scrolling the opponent's creatures brings other cards to face this row.
    const panels = Array.from(document.querySelectorAll('[data-debug-label="Opp Creatures"]')).flatMap((band) => Array.from(band.querySelectorAll(SCROLLPORT)));
    for (const panel of panels) panel.addEventListener("scroll", clear, { passive: true });
    return () => {
      resized.disconnect();
      window.clearTimeout(settled);
      window.removeEventListener("resize", clear);
      for (const panel of panels) panel.removeEventListener("scroll", clear);
      row.style.top = "";
    };
  });
}
