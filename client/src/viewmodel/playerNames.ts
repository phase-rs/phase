// The board uses a relative label for the viewer in some locally named games.
// Record its source on the name table it belongs to, not on the seat or text:
// an online player can use the same name, including on the very same seat.
const syntheticViewerSeats = new WeakMap<ReadonlyMap<number, string>, number>();

export function setSyntheticViewerName(names: Map<number, string>, seat: number): void {
  names.set(seat, "You");
  syntheticViewerSeats.set(names, seat);
}

/** Player name for a third-person log sentence. */
export function shownPlayerName(
  names: ReadonlyMap<number, string>,
  player: { player_id: number; name: string },
): string {
  if (syntheticViewerSeats.get(names) === player.player_id) return player.name;
  return names.get(player.player_id) || player.name;
}
