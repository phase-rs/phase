import { useEffect } from "react";

/** A phone held upright: the layout `index.css` lifts the player's piles into. */
const PHONE_PORTRAIT = "(pointer: coarse) and (max-width: 699px) and (orientation: portrait)";
const RESERVE_VAR = "--phone-piles-reserve";
/** Air between the last pile and the first land. */
const GAP_PX = 6;
/** The most of the screen's width the reserve takes: piles dragged elsewhere in edit mode cannot push the lane off. */
const MAX_SHARE = 0.45;

/**
 * How far the piles reach into the lands lane from its left edge, or `null`
 * where the lane has nothing to keep clear of: the lane is not the first thing
 * in its row (a reordered row, whose lane starts further right than the piles),
 * or the piles are not level with it (dragged elsewhere in edit mode).
 */
function pilesReach(cluster: Element, lands: Element): number | null {
  for (let before = lands.previousElementSibling; before; before = before.previousElementSibling) {
    if (before.firstElementChild) return null;
  }
  const piles = cluster.getBoundingClientRect();
  const lane = lands.getBoundingClientRect();
  if (piles.bottom <= lane.top || piles.top >= lane.bottom) return null;
  const reach = Math.ceil(piles.right - lane.left + GAP_PX);
  return reach > 0 ? Math.min(reach, Math.round(window.innerWidth * MAX_SHARE)) : null;
}

/**
 * On a phone held upright the player's library, graveyard and exile are lifted
 * into the lower left of the board (`--game-mobile-pile-lift`), where the lands
 * lane starts. This publishes how far from the lane's left edge the piles
 * reach, as `--phone-piles-reserve`, so the lane starts to their right and no
 * land is drawn under a pile. The piles come and go with their zones, so the
 * width is read from the piles as they are, not from a fixed three. Anywhere
 * but a phone held upright it watches nothing.
 */
export function usePhonePilesReserve(): void {
  useEffect(() => {
    const phone = window.matchMedia(PHONE_PORTRAIT);
    const root = document.documentElement;
    let stop: (() => void) | null = null;

    const start = () => {
      let watched: Array<Element | null> = [];
      let frame = 0;
      const resizes = new ResizeObserver(() => schedule());
      const measure = () => {
        frame = 0;
        const piles = document.querySelector('[data-flex-zone="playerPiles"]');
        const cluster = piles?.firstElementChild ?? null;
        const lands = document.querySelector('[data-flex-zone="lands-col"]');
        // The board mounts, remounts (flex edit mode) and swaps its piles after
        // this effect: follow the elements, not the first ones found.
        const current = [piles, cluster, lands];
        if (current.some((element, index) => element !== watched[index])) {
          resizes.disconnect();
          for (const element of current) if (element) resizes.observe(element);
          watched = current;
        }
        const reach = cluster && lands ? pilesReach(cluster, lands) : null;
        if (reach === null) root.style.removeProperty(RESERVE_VAR);
        else if (root.style.getPropertyValue(RESERVE_VAR) !== `${reach}px`) root.style.setProperty(RESERVE_VAR, `${reach}px`);
      };
      function schedule() {
        if (frame === 0) frame = requestAnimationFrame(measure);
      }
      const mutations = new MutationObserver(schedule);
      mutations.observe(document.body, { childList: true, subtree: true });
      schedule();
      return () => {
        if (frame !== 0) cancelAnimationFrame(frame);
        resizes.disconnect();
        mutations.disconnect();
        root.style.removeProperty(RESERVE_VAR);
      };
    };
    const sync = () => {
      stop?.();
      stop = phone.matches ? start() : null;
    };

    phone.addEventListener("change", sync);
    sync();
    return () => {
      phone.removeEventListener("change", sync);
      stop?.();
    };
  }, []);
}
