import { type RefObject, useLayoutEffect } from "react";

/** Smallest zoom a seat shrinks to; below it the cards are not worth drawing smaller. */
const MIN_SEAT_ZOOM = 0.35;
/** Rows may not overlap at all; this is only the layout engine's sub-pixel rounding. */
const ROW_OVERLAP_PX = 0.25;

/** Whether every card of the seat is inside its row and the seat, and no card of one row lies over a card of another. A card
 *  inside a scrollport that really overflows is reached by scrolling and does not count. */
function seatFits(content: HTMLElement): boolean {
  const seat = content.parentElement?.getBoundingClientRect();
  if (!seat) return true;
  const placed: { rect: DOMRect; row: Element | null }[] = [];
  for (const card of content.querySelectorAll<HTMLElement>("[data-permanent-card]")) {
    const rect = card.getBoundingClientRect();
    if (rect.width === 0 || card.parentElement?.closest("[data-permanent-card]")) continue;
    let scroller: Element | null = null;
    for (let node = card.parentElement; node && node !== content && !scroller; node = node.parentElement) {
      const css = getComputedStyle(node);
      if ((css.overflowY === "auto" || css.overflowY === "scroll") && node.scrollHeight > node.clientHeight + 1) scroller = node;
    }
    const row = card.closest("[data-battlefield-row]");
    const rowRect = row?.getBoundingClientRect();
    // Sideways overflow is never scrollable here, so a card must be inside its row either way.
    if (rowRect && (rect.left < rowRect.left - 0.5 || rect.right > rowRect.right + 0.5)) return false;
    // Inside an overflowing scrollport the card is reached by scrolling: the scrollport is what has to fit.
    const frame = scroller ? scroller.getBoundingClientRect() : rect;
    if (frame.left < seat.left - 0.5 || frame.right > seat.right + 0.5 || frame.top < seat.top - 0.5 || frame.bottom > seat.bottom + 0.5) return false;
    // Only the visible part of a scrolled card can cover another row's card.
    const visible = scroller
      ? new DOMRect(rect.x, Math.max(rect.top, frame.top), rect.width, Math.max(0, Math.min(rect.bottom, frame.bottom) - Math.max(rect.top, frame.top)))
      : rect;
    placed.push({ rect: visible, row });
  }
  return !placed.some((a, index) => placed.slice(index + 1).some((b) => a.row !== b.row
    && Math.min(a.rect.right, b.rect.right) - Math.max(a.rect.left, b.rect.left) > ROW_OVERLAP_PX
    && Math.min(a.rect.bottom, b.rect.bottom) - Math.max(a.rect.top, b.rect.top) > ROW_OVERLAP_PX));
}

/**
 * Shrink a seat that does not fit its pane (many seats on a small screen), and only then: a seat that fits keeps its size.
 * Takes the largest zoom at which it fits.
 */
export function useFitSeatZoom(contentRef: RefObject<HTMLDivElement | null>, enabled: boolean): void {
  useLayoutEffect(() => {
    const content = contentRef.current;
    if (!content || !enabled) return;
    const fit = () => {
      content.style.zoom = "";
      if (seatFits(content)) return;
      let low = MIN_SEAT_ZOOM;
      let high = 1;
      for (let step = 0; step < 7; step++) {
        const mid = (low + high) / 2;
        content.style.zoom = String(mid);
        if (seatFits(content)) low = mid;
        else high = mid;
      }
      content.style.zoom = String(low);
    };
    fit();
    // Card art loading, the seat resizing and cards tilting change what fits; wait for the tap spring before the last look.
    let frame = 0;
    const schedule = () => {
      if (frame) return;
      frame = requestAnimationFrame(() => {
        frame = 0;
        fit();
      });
    };
    // A zoomed seat gives its rows different room, so their card sizes are only true for the zoom they were solved at, and a seat
    // that would fit at full size can look as if it did not. Try full size for real: drop the zoom, let the rows re-solve, and keep
    // it if the seat fits. A seat that still does not fit goes back to its zoom and is fitted from there as before.
    let relook = 0;
    const afterRowsResolve = (then: () => void) => {
      relook = requestAnimationFrame(() => {
        relook = requestAnimationFrame(then);
      });
    };
    const settle = () => {
      const zoomed = content.style.zoom;
      if (!zoomed) {
        fit();
        return;
      }
      content.style.zoom = "";
      afterRowsResolve(() => {
        if (seatFits(content)) return;
        content.style.zoom = zoomed;
        afterRowsResolve(fit);
      });
    };
    const settled = window.setTimeout(settle, 900);
    const observer = new ResizeObserver(schedule);
    if (content.parentElement) observer.observe(content.parentElement);
    return () => {
      observer.disconnect();
      cancelAnimationFrame(frame);
      cancelAnimationFrame(relook);
      window.clearTimeout(settled);
      content.style.zoom = "";
    };
  });
}
