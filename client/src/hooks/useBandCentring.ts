import { useLayoutEffect } from "react";

import { screenScale } from "../utils/screenScale.ts";

/** Clear space kept between the band and the piles widget or the action rail. */
const MIN_GAP_PX = 12;

/**
 * Centres the hand's fan and the bar's strip together on the free room between the piles widget's right edge
 * and the action rail's left edge (equal clear gaps on both sides), or on the board column's centre when that
 * leaves both gaps equal and at least the minimum clearance. It publishes `--band-centre-shift`, the sideways
 * move from the padded room's centre (where the slot and the hand row lay their content out) to that target,
 * clamped so neither the fan nor the strip touches or tucks under the rail: where the room cannot hold the
 * minimum gaps the pair stays centred in the room, and where it cannot hold the band at all the rail wins.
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
    // A widget's saved offset and box scale are inline style writes, which resize nothing.
    const widgetMoves = new MutationObserver(measureAndSettle);
    let watchedRail: Element | null = null;
    let watchedPiles: Element | null = null;
    function measure() {
      const slot = document.querySelector<HTMLElement>("[data-player-bar-slot]");
      const hand = document.querySelector<HTMLElement>("[data-slim-player-hand]");
      const frame = document.querySelector<HTMLElement>("[data-two-mains]");
      const piles = document.querySelector<HTMLElement>('[data-flex-zone="playerPiles"]');
      const rail = document.querySelector<HTMLElement>('[data-flex-zone="actionRail"]');
      const board = document.querySelector<HTMLElement>("[data-game-board-column]");
      for (const node of watched) {
        if (!node.isConnected) {
          watched.delete(node);
          observer?.unobserve(node);
        }
      }
      for (const node of [slot, hand, frame, piles, rail]) {
        if (node && !watched.has(node)) {
          watched.add(node);
          observer?.observe(node);
        }
      }
      if (rail !== watchedRail || piles !== watchedPiles) {
        widgetMoves.disconnect();
        watchedRail = rail;
        watchedPiles = piles;
        if (rail) widgetMoves.observe(rail, { attributes: true, attributeFilter: ["style"] });
        if (piles) widgetMoves.observe(piles, { attributes: true, attributeFilter: ["style"] });
      }
      if (!slot) {
        root.style.removeProperty("--band-centre-shift");
        return;
      }
      const style = getComputedStyle(slot);
      const padLeft = Number.parseFloat(style.paddingLeft) || 0;
      const padRight = Number.parseFloat(style.paddingRight) || 0;
      // The slot and the hand row span the board column and pad by the same reserves, so their content lays out
      // centred in the same padded room, and the one shift keeps the two centres together.
      const layoutHost = slot.offsetParent instanceof HTMLElement ? slot.offsetParent : board;
      const layoutBox = layoutHost?.getBoundingClientRect();
      const roomLeft = layoutBox && layoutBox.width > 0 ? layoutBox.left : 0;
      const roomWidth = layoutBox && layoutBox.width > 0 ? layoutBox.width : slot.clientWidth;
      const roomCentre = roomLeft + roomWidth / 2;
      const baseCentre = roomCentre + (padLeft - padRight) / 2;
      const boardBox = board?.getBoundingClientRect();
      const boardCentre = boardBox && boardBox.width > 0 ? boardBox.left + boardBox.width / 2 : roomCentre;
      // The hand's box is its fan plus 1rem each side, but the fan's end cards turn outward and their painted corners
      // reach past that box: the reach is the cards' own span. The strip is the row plus its even padding (14 per 30px of height).
      const cards = hand ? Array.from(hand.querySelectorAll<HTMLElement>("[data-hand-card]"), (card) => card.getBoundingClientRect()) : [];
      const reach = cards.length > 0 ? Math.max(...cards.map((box) => box.right)) - Math.min(...cards.map((box) => box.left)) : 0;
      const fan = Math.max(hand?.getBoundingClientRect().width ?? 0, reach);
      const row = frame?.getBoundingClientRect();
      const strip = row ? row.width + 28 * (row.height / 30) : 0;
      const half = Math.max(fan, strip) / 2;
      // The free room is between the piles widget's right edge and the action rail's left edge; until either has
      // mounted, the padded room the slot and the hand row lay out in stands in for it.
      const pilesBox = piles?.getBoundingClientRect();
      const railBox = rail?.getBoundingClientRect();
      const freeLeft = pilesBox && pilesBox.width > 0 && pilesBox.height > 0 ? pilesBox.right : roomLeft + padLeft;
      const freeRight = railBox && railBox.width > 0 && railBox.height > 0 ? railBox.left : roomLeft + roomWidth - padRight;
      const minGap = MIN_GAP_PX * screenScale();
      const leftGap = boardCentre - half - freeLeft;
      const rightGap = freeRight - boardCentre - half;
      const fitsBoardColumn = leftGap >= minGap && rightGap >= minGap && Math.abs(leftGap - rightGap) <= 0.5;
      let centre = fitsBoardColumn ? boardCentre : (freeLeft + freeRight) / 2;
      // Keep the minimum clear gap where the room allows it, equal gaps otherwise (which is the room's centre),
      // and never let the band run under the rail.
      const minCentre = freeLeft + half + minGap;
      const maxCentre = freeRight - half - minGap;
      if (minCentre <= maxCentre) {
        centre = Math.max(minCentre, Math.min(maxCentre, centre));
      } else {
        const roomMin = freeLeft + half;
        const roomMax = freeRight - half;
        centre = roomMin <= roomMax
          ? Math.max(roomMin, Math.min(roomMax, centre))
          : freeRight - half - minGap;
      }
      const shift = Math.round((centre - baseCentre) * 2) / 2;
      root.style.setProperty("--band-centre-shift", `${shift}px`);
    }
    measureAndSettle();
    const mounts = new MutationObserver(measureAndSettle);
    mounts.observe(document.body, { childList: true, subtree: true });
    window.addEventListener("resize", measureAndSettle);
    return () => {
      observer?.disconnect();
      widgetMoves.disconnect();
      mounts.disconnect();
      window.removeEventListener("resize", measureAndSettle);
      window.clearTimeout(settle);
      cancelAnimationFrame(look);
      root.style.removeProperty("--band-centre-shift");
    };
  }, [active]);
}
