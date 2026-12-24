import { useLayoutEffect } from "react";

import { usePreferencesStore } from "../stores/preferencesStore.ts";
import { boardGridHeightPx } from "../utils/gridHeight.ts";
import { screenScale } from "../utils/screenScale.ts";

/** A little clear space above the resting peek, and the playable outline's width. */
const HAND_CLEAR_PX = 4;

/** How much of the floor's growth over the saved band the focused opponent is given back, out of the viewer's share. */
export const OPPONENT_SHARE_OF_EXCESS = 0.7;

/** Below this window height the viewer's rows are already tight: nothing moves to the opponent. */
const TRANSFER_MIN_WINDOW_PX = 700;

/** The most the opponent takes from the viewer, as a share of the battlefield's height. */
const TRANSFER_MAX_BATTLEFIELD_SHARE = 0.08;

/** No more than this share of the screen's height, however the page is laid out. */
const MAX_FLOOR_SHARE = 0.4;

/**
 * Publishes `--hand-plate-rise` (the plate's docked top above the row's bottom, which the
 * hand band sits on), `--hand-band-floor` (the height the bottom band needs to hold the
 * resting peeking hand: that rise, the hand's own painted peek and a little clear space) and
 * `--hand-band-excess` (the share of that floor's growth over the saved band handed back to
 * the focused opponent through GameBoard's flex-basis).
 * The grid's bottom track never goes below it, so the hand never covers the field. It reads
 * only the hand and the plate's slot, so nothing the stack or the board does changes it, and
 * the player's own drag of the plate (a transform on the plate, not on its slot) changes
 * nothing either. An empty hand reserves the same peek as one card, so playing the last card
 * or drawing the next one leaves every permanent where it is. Only a player who is out of the
 * game and watches on has no hand to keep room for: the hand does not mark its probe then,
 * unless it still shows an unused companion. A spectator, who never held the seat they watch,
 * keeps the room after its player leaves.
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
      const battlefield = document.querySelector<HTMLElement>('[data-flex-zone="battlefield"]');
      // The hand and the plate mount after this page does: watch each once it exists.
      // A node the page replaced is gone: stop holding it.
      for (const node of watched) {
        if (!node.isConnected) {
          watched.delete(node);
          observer?.unobserve(node);
        }
      }
      for (const node of [probe, row, slot, battlefield]) {
        if (node && !watched.has(node)) {
          watched.add(node);
          observer?.observe(node);
        }
      }
      if (!probe || !row || !slot) {
        root.style.removeProperty("--hand-band-floor");
        root.style.removeProperty("--hand-plate-rise");
        root.style.removeProperty("--hand-band-excess");
        return;
      }
      const designed = designRise.getBoundingClientRect().height;
      const rise = designed > 0 ? designed : Math.max(0, row.getBoundingClientRect().bottom - slot.getBoundingClientRect().top);
      const peek = probe.getBoundingClientRect().height;
      const floor = Math.ceil(Math.min(rise + peek + HAND_CLEAR_PX, window.innerHeight * MAX_FLOOR_SHARE));
      // What the floor adds to the saved band: the viewer's own area, which has room to give, takes most of it so the
      // focused opponent's rows keep their size (GameBoard reads this).
      const saved = usePreferencesStore.getState().flexLayout.gridBands.bottom;
      const savedPx = Math.min((saved.pct / 100) * boardGridHeightPx(), saved.pxCap * screenScale());
      const battlefieldHeight = battlefield?.getBoundingClientRect().height ?? 0;
      // The viewer's area gives it only while its rows stay usable: never on a short window, and never more than a
      // fixed share of the battlefield (the battlefield does not change with what moves between the two seats).
      const transfer = window.innerHeight < TRANSFER_MIN_WINDOW_PX
        ? 0
        : Math.min(OPPONENT_SHARE_OF_EXCESS * Math.max(0, floor - savedPx), TRANSFER_MAX_BATTLEFIELD_SHARE * battlefieldHeight);
      root.style.setProperty("--hand-band-excess", `${Math.round(transfer)}px`);
      root.style.setProperty("--hand-plate-rise", `${Math.ceil(rise)}px`);
      root.style.setProperty("--hand-band-floor", `${floor}px`);
    }
    measure();
    // Mounting or unmounting the hand or the plate changes nothing that resizes by itself.
    const mounts = new MutationObserver(measure);
    mounts.observe(document.body, { childList: true, subtree: true, attributes: true, attributeFilter: ["data-hand-peek-probe"] });
    window.addEventListener("resize", measure);
    // A drag of the bottom splitter changes the saved band, and with it what the floor adds.
    const unsubscribe = usePreferencesStore.subscribe((state, previous) => {
      if (state.flexLayout.gridBands.bottom !== previous.flexLayout.gridBands.bottom) measure();
    });
    return () => {
      observer?.disconnect();
      cancelAnimationFrame(look);
      designRise.remove();
      mounts.disconnect();
      window.removeEventListener("resize", measure);
      root.style.removeProperty("--hand-band-floor");
      root.style.removeProperty("--hand-plate-rise");
      root.style.removeProperty("--hand-band-excess");
      unsubscribe();
    };
  }, [active]);
}
