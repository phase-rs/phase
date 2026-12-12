/**
 * The automatic pass waits while a press that decides the same window is still
 * on its way to the engine: sent first, the pass would take that decision away.
 *
 * A module of its own so the game loop can ask without reaching into dispatch.
 */
const holds = new Set<symbol>();

/** Hold the automatic pass until the returned release is called. */
export function holdAutomaticPass(): () => void {
  const hold = Symbol();
  holds.add(hold);
  return () => {
    holds.delete(hold);
  };
}

export function isAutomaticPassHeld(): boolean {
  return holds.size > 0;
}

/** For abandonment: a press that will never settle must not hold the next game. */
export function clearAutomaticPassHolds(): void {
  holds.clear();
}
