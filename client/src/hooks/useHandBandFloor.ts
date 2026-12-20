import { useLayoutEffect } from "react";

/** A little clear space above the resting peek, and the playable outline's width. */
const HAND_CLEAR_PX = 4;

/** No more than this share of the screen's height, however the page is laid out. */
const MAX_FLOOR_SHARE = 0.4;

/**
 * Publishes `--hand-plate-rise` (the plate's docked top above the row's bottom, which the
 * hand band sits on) and `--hand-band-floor`: the height the bottom band needs to hold the
 * resting peeking hand (that rise, the hand's own painted peek and a little clear space).
 * The grid's bottom track never goes below it, so the hand never covers the field. It reads
 * only the hand and the plate's slot, so nothing the stack or the board does changes it, and
 * the player's own drag of the plate (a transform on the plate, not on its slot) changes
 * nothing either. It reserves the peek only while the fan shows a card: the hand marks its
 * probe only then.
 */
export function useHandBandFloor(active: boolean): void {
  useLayoutEffect(() => {
    if (!active) return;
    const root = document.documentElement;
    // The bar's designed rise (the bar plus its gap), the same token the page positions the bar with: unlike the
    // bar's drawn box it does not change when the log narrows the bar. Zero below the width that token applies at.
    const designRise = document.createElement("div");
    designRise.setAttribute("aria-hidden", "true");
    designRise.style.cssText = "position:fixed;visibility:hidden;pointer-events:none;width:0;height:var(--player-bar-clearance, 0px)";
    document.body.appendChild(designRise);
    const watched = new Set<Element>();
    // Writing the floor resizes the row and the slot it watches: looking again on the next frame keeps the write out of
    // the delivery that asked for it (a ResizeObserver loop error otherwise).
    let look = 0;
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => {
      cancelAnimationFrame(look);
      look = requestAnimationFrame(measure);
    });
    function measure() {
      const probe = document.querySelector<HTMLElement>("[data-hand-peek-probe]");
      const row = document.querySelector<HTMLElement>('[data-flex-zone="player-row"]');
      // The slot is where the plate is docked; the plate itself moves with the player's saved offset.
      const slot = document.querySelector<HTMLElement>("[data-player-bar-slot]");
      // The hand and the plate mount after this page does: watch each once it exists.
      // A node the page replaced is gone: stop holding it.
      for (const node of watched) {
        if (!node.isConnected) {
          watched.delete(node);
          observer?.unobserve(node);
        }
      }
      for (const node of [probe, row, slot]) {
        if (node && !watched.has(node)) {
          watched.add(node);
          observer?.observe(node);
        }
      }
      if (!probe || !row || !slot) {
        root.style.removeProperty("--hand-band-floor");
        root.style.removeProperty("--hand-plate-rise");
        return;
      }
      const designed = designRise.getBoundingClientRect().height;
      const rise = designed > 0 ? designed : Math.max(0, row.getBoundingClientRect().bottom - slot.getBoundingClientRect().top);
      const peek = probe.getBoundingClientRect().height;
      const floor = Math.ceil(Math.min(rise + peek + HAND_CLEAR_PX, window.innerHeight * MAX_FLOOR_SHARE));
      root.style.setProperty("--hand-plate-rise", `${Math.ceil(rise)}px`);
      root.style.setProperty("--hand-band-floor", `${floor}px`);
    }
    measure();
    // Mounting or unmounting the hand or the plate changes nothing that resizes by itself.
    const mounts = new MutationObserver(measure);
    mounts.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["data-hand-peek-probe"] });
    window.addEventListener("resize", measure);
    return () => {
      observer?.disconnect();
      cancelAnimationFrame(look);
      designRise.remove();
      mounts.disconnect();
      window.removeEventListener("resize", measure);
      root.style.removeProperty("--hand-band-floor");
      root.style.removeProperty("--hand-plate-rise");
    };
  }, [active]);
}
