/** How a board tile stands on screen, for an effect that starts or ends on it. */
import { picturedData } from "../components/board/seatActivation.ts";

/** A board tile on screen: its centre, its own size (not its bounding box) and its angle. */
export interface TileBox {
  x: number;
  y: number;
  w: number;
  h: number;
  angleDeg: number;
}

/** The tile an attachment hangs on in the end, or the tile itself. */
export function outermostTile(tile: HTMLElement): HTMLElement {
  let outer = tile;
  for (let host = tile.parentElement; host; host = host.parentElement) {
    if (isPermanentTile(host)) outer = host;
  }
  return outer;
}

/** The board's scale around a tile, read off a box that never turns: the one the
 *  outermost tile sits in. */
export function tileZoom(tile: HTMLElement): number {
  const box = outermostTile(tile).parentElement;
  return (box && box.getBoundingClientRect().width / box.offsetWidth) || 1;
}

/**
 * The angle a tile stands at, in degrees; an attachment also leans with its host.
 * Read from what `PermanentCard` turns the tile by, not from its `transform`:
 * framer-motion's layout measurement takes the rotation off every card until it
 * next renders, and an update can be presented before that.
 */
export function tileAngle(tile: HTMLElement): number {
  let angle = 0;
  for (let element: HTMLElement | null = tile; element; element = element.parentElement) {
    if (isPermanentTile(element)) angle += Number(element.dataset.tapAngle ?? 0);
  }
  return angle;
}

export function isPermanentTile(element: Element): boolean {
  return element.hasAttribute("data-permanent-card") || picturedData(element)?.has("data-permanent-card") === true;
}

export function tileBox(tile: HTMLElement): TileBox {
  const rect = tile.getBoundingClientRect();
  const zoom = tileZoom(tile);
  return {
    x: rect.left + rect.width / 2,
    y: rect.top + rect.height / 2,
    w: tile.offsetWidth * zoom,
    h: tile.offsetHeight * zoom,
    angleDeg: tileAngle(tile),
  };
}
