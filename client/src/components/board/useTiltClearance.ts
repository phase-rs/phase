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

/**
 * A small tilt reserves no height, so the viewer's tapped creatures and the opponent's can reach each other across the middle line.
 * Move the viewer's creature row down by exactly what their painted boxes need, and not at all when they are clear: nothing shrinks.
 * Only the viewer's row does this (it sets `--tilt-away`); the opponent's row has lands above it.
 */
export function useTiltClearance(rowRef: RefObject<HTMLDivElement | null>, enabled: boolean): void {
  useLayoutEffect(() => {
    const row = rowRef.current;
    if (!row || !enabled || getComputedStyle(row).getPropertyValue("--tilt-away").trim() !== "1") return;
    const facingCards = () => document.querySelectorAll('[data-debug-label="Opp Creatures"] [data-permanent-card]');
    const clear = () => {
      row.style.top = "";
      const facing = Array.from(facingCards(), restingBox);
      let need = 0;
      for (const card of row.querySelectorAll("[data-permanent-card]")) {
        const own = restingBox(card);
        for (const other of facing) {
          if (Math.min(own.right, other.right) <= Math.max(own.left, other.left) || other.top >= own.top) continue;
          need = Math.max(need, other.bottom - own.top);
        }
      }
      if (need > 0) row.style.top = `${Math.min(MAX_NUDGE_PX, Math.ceil(need))}px`;
    };
    clear();
    // Either side's rows can be sized after this commit, without this row rendering again.
    const resized = new ResizeObserver(clear);
    const bands = [row.parentElement, ...document.querySelectorAll('[data-debug-label="Opp Creatures"]')].filter((band) => band !== null);
    for (const box of [...bands, ...row.querySelectorAll("[data-permanent-card]"), ...facingCards()]) resized.observe(box);
    // A card can still be sliding (an attack, a reorder) after this commit.
    const settled = window.setTimeout(clear, TILT_SETTLE_MS);
    window.addEventListener("resize", clear);
    return () => {
      resized.disconnect();
      window.clearTimeout(settled);
      window.removeEventListener("resize", clear);
      row.style.top = "";
    };
  });
}
