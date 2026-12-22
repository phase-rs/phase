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

/** The angle a tile is painted at, in degrees; an attachment also leans with its host. */
export function tileAngle(tile: HTMLElement): number {
  let angle = 0;
  for (let element: HTMLElement | null = tile; element; element = element.parentElement) {
    if (!element.hasAttribute("data-permanent-card")) continue;
    const matrix = /^matrix(?:3d)?\(([^,]+),([^,]+)/.exec(window.getComputedStyle(element).transform);
    if (matrix) angle += (Math.atan2(Number(matrix[2]), Number(matrix[1])) * 180) / Math.PI;
  }
  return angle;
}
