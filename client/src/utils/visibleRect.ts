const ARROW_SCROLLPORTS =
  "[data-stack-pile-scroller], [data-seat-rows-scroller], [data-opponent-rows-scroller], [data-opponent-dock-scroller], [data-card-swing-clip], [data-split-seats], [data-board-scrollport]";

/** Those, and a fitted battlefield row that scrolls. */
export const CARD_SCROLLPORTS = `${ARROW_SCROLLPORTS}, [data-battlefield-row][style*="overflow-y"]`;

/** A viewport-space box the presenting layer is confined to. */
export type PresentingBounds = Pick<DOMRectReadOnly, "left" | "top" | "right" | "bottom">;

/** The painted client box, excluding borders and scrollbar gutters. */
export function scrollportRect(element: Element): DOMRect {
  const frame = element.getBoundingClientRect();
  if (!(element instanceof HTMLElement) || !element.offsetWidth || !element.offsetHeight) return frame;
  const sx = frame.width / element.offsetWidth;
  const sy = frame.height / element.offsetHeight;
  return new DOMRect(frame.left + element.clientLeft * sx, frame.top + element.clientTop * sy,
    element.clientWidth * sx, element.clientHeight * sy);
}

/** The part of the window `element` can be seen in: the client boxes of the
 *  scrollports around it, intersected, on both axes. */
export function scrollportClip(element: Element): PresentingBounds {
  let left = 0;
  let top = 0;
  let right = window.innerWidth;
  let bottom = window.innerHeight;
  // A fitted creature row that has to scroll is marked only by its inline style.
  const scrollports = `${ARROW_SCROLLPORTS}, [data-battlefield-row][style*="overflow-y"]`;
  for (
    let scroller = element.parentElement?.closest(scrollports) ?? null;
    scroller;
    scroller = scroller.parentElement?.closest(scrollports) ?? null
  ) {
    const band = scrollportRect(scroller);
    left = Math.max(left, band.left);
    top = Math.max(top, band.top);
    right = Math.min(right, band.right);
    bottom = Math.min(bottom, band.bottom);
  }
  return { left, top, right: Math.max(left, right), bottom: Math.max(top, bottom) };
}

/** Clip an anchor to its scrollports. Pass a captured box for a card already
 * moving away from its home. A partly hidden card uses
 * its visible band; a wholly hidden card uses the nearest scrollport edge.
 * Anchors with no matching scrollport ancestor keep their original rectangle;
 * the clamp applies at every scroll position, including `scrollTop = 0`.
 * `closest` finds the scrollport around an element that doesn't carry its own marks. */
export function visibleRect(
  element: Element,
  rect = element.getBoundingClientRect(),
  closest = (inside: Element, selector: string) => inside.closest(selector),
  scrollports = ARROW_SCROLLPORTS,
): DOMRect {
  for (
    let scroller = closest(element, scrollports);
    scroller;
    scroller = scroller.parentElement && closest(scroller.parentElement, scrollports)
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

/** The fraction of `rect`'s area that `clip` shows; zero when nothing does. */
export function visibleCardFraction(rect: PresentingBounds, clip: PresentingBounds): number {
  const width = rect.right - rect.left;
  const height = rect.bottom - rect.top;
  if (!(width > 0) || !(height > 0)) return 0;
  const shownWidth = Math.max(0, Math.min(rect.right, clip.right) - Math.max(rect.left, clip.left));
  const shownHeight = Math.max(0, Math.min(rect.bottom, clip.bottom) - Math.max(rect.top, clip.top));
  return (shownWidth * shownHeight) / (width * height);
}

const VISIBLE_CARD_MIN_PX = 40;
const VISIBLE_CARD_MIN_FRACTION = 0.4;

/** A quiet removal from hand may anchor on a card clipped by the viewport:
 *  at least 40px wide and tall of it, and at least 40% of its area, must show. */
export function hasVisibleCardAnchor(rect: PresentingBounds, clip: PresentingBounds): boolean {
  const shownWidth = Math.min(rect.right, clip.right) - Math.max(rect.left, clip.left);
  const shownHeight = Math.min(rect.bottom, clip.bottom) - Math.max(rect.top, clip.top);
  return shownWidth >= VISIBLE_CARD_MIN_PX && shownHeight >= VISIBLE_CARD_MIN_PX
    && visibleCardFraction(rect, clip) >= VISIBLE_CARD_MIN_FRACTION;
}

/** A full-size animated copy cannot use a card clipped by its board or scrollport. */
export function hasUnclippedAnchor(
  element: Element,
  bounds: PresentingBounds,
  rect = element.getBoundingClientRect(),
): boolean {
  const contains = (clip: typeof bounds) =>
    rect.left >= clip.left && rect.top >= clip.top && rect.right <= clip.right && rect.bottom <= clip.bottom;
  if (rect.width <= 0 || rect.height <= 0 || !contains(bounds)) return false;
  for (
    let port = element.parentElement?.closest(CARD_SCROLLPORTS);
    port;
    port = port.parentElement?.closest(CARD_SCROLLPORTS)
  ) {
    if (!contains(port.getBoundingClientRect())) return false;
  }
  return true;
}
