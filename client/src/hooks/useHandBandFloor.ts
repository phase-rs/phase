import { useLayoutEffect } from "react";

/** A little clear space above the resting peek, and the playable outline's width. */
const HAND_CLEAR_PX = 11;

/**
 * Publishes `--hand-plate-rise` (the plate's top above the row's bottom, which the
 * hand band sits on) and `--hand-band-floor`: the height the bottom band needs to hold the
 * resting peeking hand (the plate's rise above the row's bottom, the hand's own
 * painted peek and a little clear space). The grid's bottom track never goes
 * below it, so the hand never covers the field. It reads only the hand and the
 * plate, so nothing the stack or the board does changes it.
 */
export function useHandBandFloor(active: boolean): void {
  useLayoutEffect(() => {
    if (!active) return;
    const root = document.documentElement;
    const watched = new Set<Element>();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => measure());
    function measure() {
      const probe = document.querySelector<HTMLElement>("[data-hand-peek-probe]");
      const row = document.querySelector<HTMLElement>('[data-flex-zone="player-row"]');
      const plate = document.querySelector<HTMLElement>("[data-player-bar-slot] [data-player-bar-layout]");
      // The hand and the plate mount after this page does: watch each once it exists.
      for (const node of [probe, row, plate?.closest("[data-player-bar-slot]") ?? null]) {
        if (node && !watched.has(node)) {
          watched.add(node);
          observer?.observe(node);
        }
      }
      if (!probe || !row || !plate) {
        root.style.removeProperty("--hand-band-floor");
        root.style.removeProperty("--hand-plate-rise");
        return;
      }
      // Scratch strip mock-ups: the band sits on a fixed clip line, not on the plate.
      const stripBand = root.dataset.strip ? document.querySelector<HTMLElement>("[data-slim-hand-band]") : null;
      const rise = Math.max(0, row.getBoundingClientRect().bottom - (stripBand ? stripBand.getBoundingClientRect().bottom : plate.getBoundingClientRect().top));
      if (root.dataset.strip) {
        const cards = Array.from(document.querySelectorAll<HTMLElement>("[data-hand-card]")).map((c) => c.getBoundingClientRect());
        if (cards.length) root.style.setProperty("--hand-fan-span", `${Math.ceil(Math.max(...cards.map((r) => r.right)) - Math.min(...cards.map((r) => r.left)))}px`);
      }
      const peek = probe.getBoundingClientRect().height;
      root.style.setProperty("--hand-plate-rise", `${Math.ceil(rise)}px`);
      // Scratch strip mock-ups: only the outline's width stays clear above the peek.
      const clear = root.dataset.strip ? 4 : HAND_CLEAR_PX;
      root.style.setProperty("--hand-band-floor", `${Math.ceil(rise + peek + clear)}px`);
    }
    measure();
    // Mounting or unmounting the hand or the plate changes nothing that resizes by itself.
    const mounts = new MutationObserver(measure);
    mounts.observe(document.body, { childList: true, subtree: true });
    window.addEventListener("resize", measure);
    return () => {
      observer?.disconnect();
      mounts.disconnect();
      window.removeEventListener("resize", measure);
      root.style.removeProperty("--hand-band-floor");
      root.style.removeProperty("--hand-plate-rise");
    };
  }, [active]);
}
