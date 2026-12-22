/** How a board tile stands on screen, for an effect that starts or ends on it. */

/** The board's scale around a tile, read off a box that never turns: the one the
 *  outermost tile sits in. */
export function tileZoom(tile: HTMLElement): number {
  let outer = tile;
  for (let host = tile.parentElement; host; host = host.parentElement) {
    if (host.hasAttribute("data-permanent-card")) outer = host;
  }
  const box = outer.parentElement;
  return (box && box.getBoundingClientRect().width / box.offsetWidth) || 1;
}

/**
 * The angle a tile stands at, in degrees; an attachment also leans with its host.
 * Read from what `PermanentCard` turns the tile by, not from its `transform`:
 * framer-motion's layout measurement takes the rotation off every card until the
 * next frame, and an update is presented before that frame.
 */
export function tileAngle(tile: HTMLElement): number {
  let angle = 0;
  for (let element: HTMLElement | null = tile; element; element = element.parentElement) {
    if (element.hasAttribute("data-permanent-card")) angle += Number(element.dataset.tapAngle ?? 0);
  }
  return angle;
}
