const ARROW_SCROLLPORTS = "[data-stack-pile-scroller], [data-opponent-rows-scroller], [data-opponent-dock-scroller], [data-card-swing-clip]";

/** Clip an arrow anchor to its vertical scrollports. A partly hidden card uses
 * its visible band; a wholly hidden card uses the nearest scrollport edge.
 * Anchors with no matching scrollport ancestor keep their original rectangle;
 * the clamp applies at every scroll position, including `scrollTop = 0`. */
export function visibleRect(element: Element): DOMRect {
  let rect = element.getBoundingClientRect();
  for (
    let scroller = element.closest(ARROW_SCROLLPORTS);
    scroller;
    scroller = scroller.parentElement?.closest(ARROW_SCROLLPORTS) ?? null
  ) {
    const band = scroller.getBoundingClientRect();
    const top = Math.min(Math.max(rect.top, band.top), band.bottom);
    const bottom = Math.max(Math.min(rect.bottom, band.bottom), band.top);
    rect = new DOMRect(rect.left, top, rect.width, bottom - top);
  }
  return rect;
}
