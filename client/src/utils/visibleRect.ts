const ARROW_SCROLLPORTS =
  "[data-stack-pile-scroller], [data-seat-rows-scroller], [data-opponent-rows-scroller], [data-card-swing-clip], [data-split-seats], [data-board-scrollport]";

/** The stack retains its expanded wrapper while the contents slide off
 * screen. Only the tab still occupies the board after collapse. */
export function stackFootprint(widget: Element) {
  return (widget.querySelector("[data-collapsed-peek]") ?? widget).getBoundingClientRect();
}

/** The painted client box, excluding borders and scrollbar gutters. */
export function scrollportRect(element: Element): DOMRect {
  const frame = element.getBoundingClientRect();
  if (!(element instanceof HTMLElement) || !element.offsetWidth || !element.offsetHeight) return frame;
  const sx = frame.width / element.offsetWidth;
  const sy = frame.height / element.offsetHeight;
  return new DOMRect(frame.left + element.clientLeft * sx, frame.top + element.clientTop * sy,
    element.clientWidth * sx, element.clientHeight * sy);
}

/** Clip an arrow anchor to its scrollports. A partly hidden card uses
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
    const band = scrollportRect(scroller);
    const top = Math.min(Math.max(rect.top, band.top), band.bottom);
    const bottom = Math.max(Math.min(rect.bottom, band.bottom), band.top);
    // Split seats can also scroll sideways, including behind a docked log.
    // The other row scrollers only constrain the vertical axis.
    const horizontal = scroller.hasAttribute("data-split-seats") || scroller.hasAttribute("data-board-scrollport");
    const left = horizontal ? Math.min(Math.max(rect.left, band.left), band.right) : rect.left;
    const right = horizontal ? Math.max(Math.min(rect.right, band.right), band.left) : rect.right;
    rect = new DOMRect(left, top, right - left, bottom - top);
  }
  return rect;
}
