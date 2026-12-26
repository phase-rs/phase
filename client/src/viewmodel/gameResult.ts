import type { DerivedViews, PlayerId } from "../adapter/types";

export function isOnSameSide(a: PlayerId, b: PlayerId, derived: DerivedViews | undefined): boolean {
  return a === b || derived?.teammates?.[a]?.includes(b) === true;
}

/** Winner-only deliveries can leave the last in-play snapshot installed. Its
 * teammate projection includes eliminated seats, just like the final winners. */
export function isGameVictory(
  winner: PlayerId | null,
  seat: PlayerId | null,
  derived: DerivedViews | undefined,
): boolean {
  if (winner === null || seat === null) return false;
  return derived?.game_winners?.includes(seat) ?? isOnSameSide(seat, winner, derived);
}
