/** Which game the player names now in the store were delivered for. A recovered result brings no names of its
 * own, so only names delivered for that same game may label it. */
let delivered: { gameId: string; names: Map<number, string> } | null = null;

export function rememberTableNames(gameId: string, names: Map<number, string>): void {
  delivered = { gameId, names };
}

export function areTableNamesOf(gameId: string, names: Map<number, string>): boolean {
  return delivered?.gameId === gameId && delivered.names === names;
}
