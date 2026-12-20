import { useLayoutEffect } from "react";

/** Space kept between Undo and the fan's end card or the rail, in screen pixels. */
const GAP_PX = 8;

/**
 * Keeps Undo off the hand's cards. Undo sits beside the bar, and where the fan runs on past the bar's end (a wide
 * screen) the part of Undo above the strip's top edge would cover the cards showing there. Only then it moves, along
 * the row to just past the fan's end, or to just before its start when the action rail leaves no room on that side.
 * It publishes `--undo-clear-shift`, in screen pixels; everywhere else it is 0 and Undo stays where it is.
 */
export function useUndoClearOfFan(active: boolean): void {
  useLayoutEffect(() => {
    if (!active) return;
    const root = document.documentElement;
    let shift = 0;
    let frame = 0;
    function measure() {
      const undo = document.querySelector<HTMLElement>("[data-undo-button]");
      const strip = document.querySelector<HTMLElement>("[data-player-bar-layout]");
      const cards = Array.from(document.querySelectorAll<HTMLElement>("[data-slim-player-hand] [data-hand-card]"), (card) => card.getBoundingClientRect());
      let next = 0;
      if (undo && strip && cards.length > 0) {
        const box = undo.getBoundingClientRect();
        // Undo's own place, before any move already made.
        const left = box.left - shift;
        const right = box.right - shift;
        const fanLeft = Math.min(...cards.map((card) => card.left));
        const fanRight = Math.max(...cards.map((card) => card.right));
        const coversCards = box.top < strip.getBoundingClientRect().top - 0.5 && right > fanLeft && left < fanRight;
        if (coversCards) {
          const rail = document.querySelector<HTMLElement>('[data-flex-zone="actionRail"]')?.getBoundingClientRect().left ?? window.innerWidth;
          const width = right - left;
          if (fanRight + GAP_PX + width <= rail - GAP_PX) next = fanRight + GAP_PX - left;
          else if (fanLeft - GAP_PX - width >= 0) next = fanLeft - GAP_PX - right;
        }
      }
      next = Math.round(next * 2) / 2;
      if (next === shift) return;
      shift = next;
      if (next === 0) root.style.removeProperty("--undo-clear-shift");
      else root.style.setProperty("--undo-clear-shift", `${next}px`);
    }
    const schedule = () => {
      cancelAnimationFrame(frame);
      frame = requestAnimationFrame(measure);
    };
    schedule();
    const mounts = new MutationObserver(schedule);
    mounts.observe(document.body, { childList: true, subtree: true });
    window.addEventListener("resize", schedule);
    return () => {
      mounts.disconnect();
      window.removeEventListener("resize", schedule);
      cancelAnimationFrame(frame);
      root.style.removeProperty("--undo-clear-shift");
    };
  }, [active]);
}
