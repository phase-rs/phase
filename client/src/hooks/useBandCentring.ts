import { useLayoutEffect } from "react";

import { screenScale } from "../utils/screenScale.ts";
import { translateX } from "./boardColumnInsets.ts";

/** Clear space kept between the band and the piles widget or the action rail. */
const MIN_GAP_PX = 12;

/** Where a card stands in its slot. A held card, or one on its way home, is painted elsewhere, and one
 *  that just got a new slot still has the shift from its old one: neither makes the hand wider. */
function slotBox(card: HTMLElement): { left: number; right: number } {
  const { left, right } = card.getBoundingClientRect();
  const shift = translateX(card);
  return { left: left - shift, right: right - shift };
}

let recentre: (() => void) | null = null;

/** Let `button` travel from where it was painted to where it now is, as the row's own transition would.
 *  Added to any glide still running, so that a second card does not restart it. */
function glide(button: HTMLElement, from: DOMRect): void {
  const to = button.getBoundingClientRect();
  // Painted pixels for each CSS pixel: the screen may be scaled.
  const step = (from.left - to.left) / (to.width / button.offsetWidth || 1);
  if (!step || window.matchMedia?.("(prefers-reduced-motion: reduce)").matches) return;
  button.animate?.([{ translate: `${step}px 0` }, { translate: "0px 0" }], { duration: 220, easing: "cubic-bezier(0.2, 0, 0, 1)", composite: "add" });
}

/**
 * Centre the band for a hand that just got wider or narrower, from the layout effect of that render. When the
 * band's centre moves, the hand's row takes its new place at once: the cards then make room and follow the row
 * in one movement, where a row gliding on its own would carry them back and forth. The bar keeps its glide.
 */
export function centreBandWithHand(): void {
  recentre?.();
}

/**
 * Centres the hand's fan and the bar's strip together with equal gaps in the free room. Piles on the left
 * always bound that room. Piles on the right and the action rail only bound it when they overlap the band's
 * height. Use the widest pocket beside the rail, choosing the left one on a tie. If the free room is too
 * narrow for the band, use the slot's padded centre. `--band-centre-shift` moves the band from that centre and is clamped
 * to keep it inside the board column. If the column is too narrow for the band, the band centres on the column.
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
        if (rail) widgetMoves.observe(rail, { attributes: true, attributeFilter: ["style", "data-widget-dragging"] });
        if (piles) widgetMoves.observe(piles, { attributes: true, attributeFilter: ["style", "data-widget-dragging"] });
      }
      if (rail?.hasAttribute("data-widget-dragging") || piles?.hasAttribute("data-widget-dragging")) return;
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
      const barBox = slot.getBoundingClientRect();
      const handBox = hand?.getBoundingClientRect();
      const bandTop = Math.min(barBox.top, handBox?.top ?? barBox.top);
      const bandBottom = Math.max(barBox.bottom, handBox?.bottom ?? barBox.bottom);
      // The hand's box is its fan plus 1rem each side, but the fan's end cards turn outward and their painted corners
      // reach past that box: the reach is the cards' own span, without one that is leaving. The strip is the row plus its even padding (14 per 30px of height).
      const cards = hand ? Array.from(hand.querySelectorAll<HTMLElement>("[data-hand-card]")).filter((card) => !card.closest("[inert]")).map(slotBox) : [];
      const reach = cards.length > 0 ? Math.max(...cards.map((box) => box.right)) - Math.min(...cards.map((box) => box.left)) : 0;
      const fan = Math.max(handBox?.width ?? 0, reach);
      const row = frame?.getBoundingClientRect();
      const strip = row ? row.width + 28 * (row.height / 30) : 0;
      const half = Math.max(fan, strip) / 2;
      const pilesBox = piles?.getBoundingClientRect();
      const railBox = rail?.getBoundingClientRect();
      const hasPiles = pilesBox && pilesBox.width > 0 && pilesBox.height > 0;
      const hasRail = railBox && railBox.width > 0 && railBox.height > 0;
      const boardLeft = boardBox && boardBox.width > 0 ? boardBox.left : roomLeft;
      const boardRight = boardBox && boardBox.width > 0 ? boardBox.right : roomLeft + roomWidth;
      // Reserve the docked space for widgets that have yet to mount.
      let freeLeft = hasPiles ? boardLeft : roomLeft + padLeft;
      let freeRight = hasRail ? boardRight : roomLeft + roomWidth - padRight;
      if (hasPiles) {
        if (pilesBox.left + pilesBox.width / 2 < boardCentre) {
          freeLeft = Math.max(freeLeft, pilesBox.right);
        } else if (pilesBox.top < bandBottom && pilesBox.bottom > bandTop) {
          freeRight = Math.min(freeRight, pilesBox.left);
        }
      }
      if (hasRail && railBox.top < bandBottom && railBox.bottom > bandTop) {
        const leftPocketEnd = Math.min(freeRight, railBox.left);
        const rightPocketStart = Math.max(freeLeft, railBox.right);
        const leftPocketWidth = leftPocketEnd - freeLeft;
        const rightPocketWidth = freeRight - rightPocketStart;
        if (leftPocketWidth >= rightPocketWidth) {
          freeRight = leftPocketEnd;
        } else {
          freeLeft = rightPocketStart;
        }
      }
      const minGap = MIN_GAP_PX * screenScale();
      const leftGap = boardCentre - half - freeLeft;
      const rightGap = freeRight - boardCentre - half;
      const fitsBoardColumn = leftGap >= minGap && rightGap >= minGap && Math.abs(leftGap - rightGap) <= 0.5;
      let centre = fitsBoardColumn ? boardCentre : (freeLeft + freeRight) / 2;
      // Keep the minimum clear gap where the room allows it, and equal gaps when only the band fits.
      const minCentre = freeLeft + half + minGap;
      const maxCentre = freeRight - half - minGap;
      if (minCentre <= maxCentre) {
        centre = Math.max(minCentre, Math.min(maxCentre, centre));
      } else if (freeRight - freeLeft < 2 * half) {
        centre = baseCentre;
      }
      // Clamp after rounding so a fractional column edge cannot let the rounded shift clip the band.
      const roundedShift = Math.round((centre - baseCentre) * 2) / 2;
      const shift = boardRight - boardLeft > 2 * half
        ? Math.max(boardLeft + half - baseCentre, Math.min(boardRight - half - baseCentre, roundedShift))
        : boardCentre - baseCentre;
      root.style.setProperty("--band-centre-shift", `${shift}px`);
    }
    recentre = () => {
      const row = document.querySelector<HTMLElement>('[data-slim-hand-band] [data-flex-zone="playerHandRow"]');
      // The organizer button rides in the row and no card carries it along: it takes the row's glide itself.
      const button = row?.querySelector<HTMLElement>("[data-hand-organizer]");
      const from = button?.getBoundingClientRect();
      const before = root.style.getPropertyValue("--band-centre-shift");
      measureAndSettle();
      // A target that stayed put needs no jump: a glide already running is left to finish.
      if (row && root.style.getPropertyValue("--band-centre-shift") !== before) {
        row.style.transition = "none";
        // Read the new place while no transition applies, so that none starts.
        void row.offsetLeft;
        row.style.transition = "";
      }
      if (button && from) glide(button, from);
    };
    measureAndSettle();
    const mounts = new MutationObserver(measureAndSettle);
    mounts.observe(document.body, { childList: true, subtree: true });
    window.addEventListener("resize", measureAndSettle);
    return () => {
      recentre = null;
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
