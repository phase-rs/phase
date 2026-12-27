/**
 * Who owns each board tile: an effect that lays a copy of the old face over a
 * tile, or moves its card, holds it until it ends, and no other effect covers
 * it meanwhile.
 */
export interface TileOwner {
  /** The tile held, once the update has repainted. */
  tile: HTMLElement | null;
  /** Ends the effect, leaving the real tile. */
  end: () => void;
}

const holders = new Map<HTMLElement, TileOwner>();
let coveredAt: { update: object; tiles: ReadonlySet<HTMLElement> } | undefined;

export function holdsTile(holder: TileOwner): boolean {
  return holder.tile !== null && holders.get(holder.tile) === holder;
}

/** Holds a tile nothing else holds, without covering it. */
export function ownTile(owner: TileOwner, tile: HTMLElement): boolean {
  if (holders.has(tile) && holders.get(tile) !== owner) return false;
  holders.set(tile, owner);
  owner.tile = tile;
  return true;
}

export function releaseTile(owner: TileOwner): void {
  if (holdsTile(owner)) holders.delete(owner.tile!);
  owner.tile = null;
}

export function endTileHolder(tile: HTMLElement): void {
  holders.get(tile)?.end();
}

/**
 * The tiles held when a store update arrived. Every subscriber to one update
 * gets the same answer, whichever of them has already ended its effect.
 */
export function tilesCoveredBefore(update: object): ReadonlySet<HTMLElement> {
  if (coveredAt?.update !== update) coveredAt = { update, tiles: new Set(holders.keys()) };
  return coveredAt.tiles;
}
