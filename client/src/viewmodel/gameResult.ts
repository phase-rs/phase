import type { DerivedViews, GameState, PlayerId } from "../adapter/types";
import { getAllOpponentIds } from "./gameStateView";

export function isOnSameSide(a: PlayerId, b: PlayerId, derived: DerivedViews | undefined): boolean {
  return a === b || derived?.teammates?.[a]?.includes(b) === true;
}

/** Whether `player`'s life is a pool shared with their team. The engine publishes a starting total
 * for every seat that has its own; a pooled side that is out has no `shared_life` entry left. */
function sharesLife(state: GameState, player: PlayerId): boolean {
  const { shared_life: shared, starting_life: starting } = state.derived ?? {};
  if (shared?.some(({ members }) => members.includes(player))) return true;
  return starting !== undefined && starting[String(player)] === undefined
    && state.players.find(({ id }) => id === player)?.has_no_life_total !== true;
}

/** Every seat against `seat` in turn order from it, with one seat for a team that shares its life
 * total. For someone without a seat of their own, that is every side in the game. */
export function opposingLifeSeats(state: GameState, seat: PlayerId): PlayerId[] {
  const seats: PlayerId[] = [];
  for (const id of getAllOpponentIds(state, seat)) {
    if (isOnSameSide(seat, id, state.derived)) continue;
    if (sharesLife(state, id) && seats.some((other) => isOnSameSide(other, id, state.derived))) continue;
    seats.push(id);
  }
  return seats;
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
