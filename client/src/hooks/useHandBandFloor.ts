import { useLayoutEffect } from "react";

/** A little clear space above the resting peek, and the playable outline's width. */
const HAND_CLEAR_PX = 11;

/**
 * Publishes `--hand-band-floor`: the height the bottom band needs to hold the
 * resting peeking hand (the plate's rise above the row's bottom, the hand's own
 * painted peek and a little clear space). The grid's bottom track never goes
 * below it, so the hand never covers the field. It reads only the hand and the
 * plate, so nothing the stack or the board does changes it.
 */
export function useHandBandFloor(active: boolean): void {
  useLayoutEffect(() => {
    if (!active) return;
    const root = document.documentElement;
    const measure = () => {
      const probe = document.querySelector<HTMLElement>("[data-hand-peek-probe]");
      const row = document.querySelector<HTMLElement>('[data-flex-zone="player-row"]');
      const plate = document.querySelector<HTMLElement>("[data-player-bar-slot] [data-player-bar-layout]");
      if (!probe || !row || !plate) {
        root.style.removeProperty("--hand-band-floor");
        return;
      }
      const rise = Math.max(0, row.getBoundingClientRect().bottom - plate.getBoundingClientRect().top);
      const peek = probe.getBoundingClientRect().height;
      root.style.setProperty("--hand-band-floor", `${Math.ceil(rise + peek + HAND_CLEAR_PX)}px`);
    };
    measure();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(measure);
    for (const selector of ["[data-hand-peek-probe]", '[data-flex-zone="player-row"]', "[data-player-bar-slot]"]) {
      const node = document.querySelector(selector);
      if (node) observer?.observe(node);
    }
    window.addEventListener("resize", measure);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", measure);
      root.style.removeProperty("--hand-band-floor");
    };
  }, [active]);
}
