import { useLayoutEffect } from "react";

/**
 * Centres the hand's fan and the bar's strip together on the page, not on the room between the left piles and the
 * right corner panel (which sit unevenly, so that room's centre is off the page's by half their difference).
 * It publishes `--band-centre-shift`, the sideways move from the padded room's centre to the page's centre,
 * limited so neither the fan nor the strip reaches into the piles' or the panel's reserve: where centring would
 * touch them the pair moves only as far as there is room, and no further.
 */
export function useBandCentring(active: boolean): void {
  useLayoutEffect(() => {
    if (!active) return;
    const root = document.documentElement;
    const watched = new Set<Element>();
    const observer = typeof ResizeObserver === "undefined" ? null : new ResizeObserver(() => {
      // The shift moves the bar and the hand that are watched: look again on the next frame, not in this delivery.
      cancelAnimationFrame(look);
      look = requestAnimationFrame(measureAndSettle);
    });
    let settle = 0;
    let look = 0;
    // The fan's cards turn and slide into place after the hand changes, so the span is read again once they rest.
    const measureAndSettle = () => {
      measure();
      window.clearTimeout(settle);
      settle = window.setTimeout(measure, 600);
    };
    function measure() {
      const slot = document.querySelector<HTMLElement>("[data-player-bar-slot]");
      const hand = document.querySelector<HTMLElement>("[data-slim-player-hand]");
      const frame = document.querySelector<HTMLElement>("[data-two-mains]");
      for (const node of watched) {
        if (!node.isConnected) {
          watched.delete(node);
          observer?.unobserve(node);
        }
      }
      for (const node of [slot, hand, frame]) {
        if (node && !watched.has(node)) {
          watched.add(node);
          observer?.observe(node);
        }
      }
      if (!slot) {
        root.style.removeProperty("--band-centre-shift");
        return;
      }
      const style = getComputedStyle(slot);
      const left = Number.parseFloat(style.paddingLeft) || 0;
      const right = Number.parseFloat(style.paddingRight) || 0;
      const room = slot.clientWidth - left - right;
      // The hand's box is its fan plus 1rem each side, but the fan's end cards turn outward and their painted corners
      // reach past that box: the reach is the cards' own span. The strip is the row plus its even padding (14 per 30px of height).
      const cards = hand ? Array.from(hand.querySelectorAll<HTMLElement>("[data-hand-card]"), (card) => card.getBoundingClientRect()) : [];
      const reach = cards.length > 0 ? Math.max(...cards.map((box) => box.right)) - Math.min(...cards.map((box) => box.left)) : 0;
      const fan = Math.max(hand?.getBoundingClientRect().width ?? 0, reach);
      const row = frame?.getBoundingClientRect();
      const strip = row ? row.width + 28 * (row.height / 30) : 0;
      const slack = Math.max(0, room - Math.max(fan, strip));
      const wanted = (right - left) / 2;
      const shift = Math.max(-slack / 2, Math.min(slack / 2, wanted));
      root.style.setProperty("--band-centre-shift", `${Math.round(shift * 2) / 2}px`);
    }
    measureAndSettle();
    const mounts = new MutationObserver(measureAndSettle);
    mounts.observe(document.body, { childList: true, subtree: true });
    window.addEventListener("resize", measureAndSettle);
    return () => {
      observer?.disconnect();
      mounts.disconnect();
      window.removeEventListener("resize", measureAndSettle);
      window.clearTimeout(settle);
      cancelAnimationFrame(look);
      root.style.removeProperty("--band-centre-shift");
    };
  }, [active]);
}
