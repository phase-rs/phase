import { type RefObject, useLayoutEffect } from "react";

/** Longer than the permanent tap spring takes to settle. */
const TILT_SETTLE_MS = 900;
/** Never move a row further than a small tilt can reach. */
const MAX_NUDGE_PX = 24;

/**
 * A small tilt reserves no height, so the viewer's tapped creatures and the opponent's can reach each other across the middle line.
 * Move the viewer's creature row down by exactly what their painted boxes need, and not at all when they are clear: nothing shrinks.
 * Only the viewer's row does this (it sets `--tilt-away`); the opponent's row has lands above it.
 */
export function useTiltClearance(rowRef: RefObject<HTMLDivElement | null>, enabled: boolean): void {
  useLayoutEffect(() => {
    const row = rowRef.current;
    if (!row || !enabled || getComputedStyle(row).getPropertyValue("--tilt-away").trim() !== "1") return;
    const clear = () => {
      row.style.top = "";
      const facing = Array.from(document.querySelectorAll('[data-debug-label="Opp Creatures"] [data-permanent-card]'), (card) => card.getBoundingClientRect());
      let need = 0;
      for (const card of row.querySelectorAll("[data-permanent-card]")) {
        const own = card.getBoundingClientRect();
        for (const other of facing) {
          if (Math.min(own.right, other.right) <= Math.max(own.left, other.left) || other.top >= own.top) continue;
          need = Math.max(need, other.bottom - own.top);
        }
      }
      if (need > 0) row.style.top = `${Math.min(MAX_NUDGE_PX, Math.ceil(need))}px`;
    };
    clear();
    // The cards spring to their tilt after this commit.
    const settled = window.setTimeout(clear, TILT_SETTLE_MS);
    window.addEventListener("resize", clear);
    return () => {
      window.clearTimeout(settled);
      window.removeEventListener("resize", clear);
      row.style.top = "";
    };
  });
}
