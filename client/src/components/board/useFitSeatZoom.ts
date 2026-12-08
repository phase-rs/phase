import { type RefObject, useLayoutEffect } from "react";

/** A control that undoes the seat's zoom: a seat zoomed to fit its cards must not shrink what a player taps. */
export const KEEP_TAP_SIZE = { zoom: "calc(1 / var(--seat-zoom, 1))" } as const;

/** Smallest zoom a seat shrinks to; below it the cards are not worth drawing smaller. */
const MIN_SEAT_ZOOM = 0.35;
/** Rows may not overlap, nor cards leave the seat; this is only the layout engine's sub-pixel rounding. */
const ROW_OVERLAP_PX = 0.25;
/** The most a seat gives up to keep a tilted card's corner off another row's card. */
const TILT_SHRINK_FLOOR = 0.85;

/** Whether every card's place in the layout is inside its row and the seat, and no place in one row lies over one of another. A
 *  tilt, an attacker's slide and a card still travelling are left out (index.css, data-seat-fit-probe): they move or grow with
 *  the zoom, so counting them would drive the seat to the smallest zoom without ever fitting. */
function seatFits(content: HTMLElement, countTiltedCorners = false): boolean {
  content.setAttribute("data-seat-fit-probe", "");
  try {
    return placesFit(content, countTiltedCorners);
  } finally {
    content.removeAttribute("data-seat-fit-probe");
  }
}

/** A card inside a scrollport that really overflows is reached by scrolling and does not count. */
function placesFit(content: HTMLElement, countTiltedCorners: boolean): boolean {
  const zoom = Number(content.style.zoom || 1);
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
    // Sideways overflow is never scrollable here, so a card must be inside its row either way, with the room beside it that its
    // tilt paints into (its margins).
    const margins = getComputedStyle(card);
    const left = rect.left - (parseFloat(margins.marginLeft) || 0) * zoom;
    const right = rect.right + (parseFloat(margins.marginRight) || 0) * zoom;
    if (rowRect && (left < rowRect.left - 0.5 || right > rowRect.right + 0.5)) return false;
    // Inside an overflowing scrollport the card is reached by scrolling: the scrollport is what has to fit.
    const frame = scroller ? scroller.getBoundingClientRect() : rect;
    if (frame.left < seat.left - ROW_OVERLAP_PX || frame.right > seat.right + ROW_OVERLAP_PX || frame.top < seat.top - ROW_OVERLAP_PX || frame.bottom > seat.bottom + ROW_OVERLAP_PX) return false;
    // Only the visible part of a scrolled card can cover another row's card.
    const visible = scroller
      ? new DOMRect(rect.x, Math.max(rect.top, frame.top), rect.width, Math.max(0, Math.min(rect.bottom, frame.bottom) - Math.max(rect.top, frame.top)))
      : rect;
    // How far the tilted corners reach above and below the card's place.
    const angle = countTiltedCorners ? (Number(card.dataset.tapAngle || 0) * Math.PI) / 180 : 0;
    const reach = Math.max(0, (card.offsetWidth * Math.sin(angle) + card.offsetHeight * (Math.cos(angle) - 1)) / 2) * zoom;
    placed.push({ rect: reach > 0 ? new DOMRect(visible.x, visible.y - reach, visible.width, visible.height + 2 * reach) : visible, row });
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
    // The zoom is also published as --seat-zoom, so a control that must keep its size (the compact command launcher) can undo it.
    const setZoom = (zoom: string) => {
      content.style.zoom = zoom;
      if (zoom) content.style.setProperty("--seat-zoom", zoom);
      else content.style.removeProperty("--seat-zoom");
    };
    const fit = () => {
      setZoom("");
      if (seatFits(content, true)) return;
      // A tilted corner on another row's card is worth a little size, never much: beyond the floor, fit the places alone.
      setZoom(String(TILT_SHRINK_FLOOR));
      const corners = seatFits(content, true);
      setZoom("");
      if (!corners && seatFits(content)) return;
      let low = corners ? TILT_SHRINK_FLOOR : MIN_SEAT_ZOOM;
      let high = 1;
      for (let step = 0; step < 7; step++) {
        const mid = (low + high) / 2;
        setZoom(String(mid));
        if (seatFits(content, corners)) low = mid;
        else high = mid;
      }
      setZoom(String(low));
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
    // The rows re-solve over several renders: wait until no card has moved for three frames (a second at most).
    const afterRowsResolve = (then: () => void) => {
      let last = "";
      let still = 0;
      let frames = 60;
      const look = () => {
        const now = Array.from(content.querySelectorAll("[data-permanent-card]"), (card) => {
          const { x, y, width } = card.getBoundingClientRect();
          return `${x},${y},${width}`;
        }).join();
        still = now === last ? still + 1 : 0;
        last = now;
        if (still >= 3 || --frames === 0) then();
        else relook = requestAnimationFrame(look);
      };
      relook = requestAnimationFrame(look);
    };
    // Rows can still be re-solving or cards still sliding when a size is chosen, and nothing renders here when they stop: look again
    // after the spring. A seat that no longer fits steps down from where it is, a few times at most, so it cannot swing back.
    let settled = 0;
    const confirm = (looks = 3) => {
      window.clearTimeout(settled);
      settled = window.setTimeout(() => {
        if (looks === 0 || seatFits(content)) return;
        let zoom = Number(content.style.zoom || 1);
        while (zoom > MIN_SEAT_ZOOM && !seatFits(content)) {
          zoom = Math.max(MIN_SEAT_ZOOM, zoom - 0.01);
          setZoom(String(zoom));
        }
        confirm(looks - 1);
      }, 900);
    };
    const settle = () => {
      const zoomed = content.style.zoom;
      if (!zoomed) {
        fit();
        confirm();
        return;
      }
      setZoom("");
      afterRowsResolve(() => {
        if (seatFits(content, true)) {
          confirm();
          return;
        }
        setZoom(zoomed);
        afterRowsResolve(() => {
          fit();
          confirm();
        });
      });
    };
    settled = window.setTimeout(settle, 900);
    const observer = new ResizeObserver(schedule);
    if (content.parentElement) observer.observe(content.parentElement);
    // Expanding or regrouping a pile changes the footprint inside a pane that does not resize and renders nothing here. Only cards
    // mounting or unmounting count: this hook's own zoom writes and hover decorations do not. The cards are fitted once they stop:
    // a look taken mid-slide would zoom the seat to a size no resting layout needs.
    const holdsCard = (node: Node) => node instanceof Element && (node.matches("[data-permanent-card]") || node.querySelector("[data-permanent-card]") !== null);
    const mounted = new MutationObserver((records) => {
      // A fan opened by selection widens its host without mounting anything: its reserve attribute says so.
      if (!records.some((record) => record.type === "attributes" || [...record.addedNodes, ...record.removedNodes].some(holdsCard))) return;
      window.clearTimeout(settled);
      settled = window.setTimeout(settle, 900);
    });
    mounted.observe(content, { childList: true, subtree: true, attributes: true, attributeFilter: ["data-fan-reserve"] });
    return () => {
      observer.disconnect();
      mounted.disconnect();
      cancelAnimationFrame(frame);
      cancelAnimationFrame(relook);
      window.clearTimeout(settled);
      setZoom("");
    };
  });
}
