import type { DerivedViews, GameState, PlayerId } from "../adapter/types";
import { getAllOpponentIds } from "./gameStateView";

export function isOnSameSide(a: PlayerId, b: PlayerId, derived: DerivedViews | undefined): boolean {
  return a === b || derived?.teammates?.[a]?.includes(b) === true;
}

/** Whether `player`'s life is a pool shared with their team: the engine then publishes a life projection
 * but no starting total of their own. `shared_life` alone would miss a side that is out. */
function sharesLife(state: GameState, player: PlayerId): boolean {
  const { life_projections: projections, starting_life: starting } = state.derived ?? {};
  return projections?.[String(player)] !== undefined && starting?.[String(player)] === undefined;
}

/** The life totals other than `seat`'s own, each with the players it belongs to, in seat order clockwise from
 * it: a team that shares its life has one, a teammate with a life total of their own has theirs. Someone who
 * holds no seat gets every total in the game. */
export function otherLifeTotals(state: GameState, seat: PlayerId): PlayerId[][] {
  const totals: PlayerId[][] = [];
  for (const id of getAllOpponentIds(state, seat)) {
    if (isOnSameSide(seat, id, state.derived) && sharesLife(state, seat) && sharesLife(state, id)) continue;
    const pool = sharesLife(state, id)
      ? totals.find(([other]) => sharesLife(state, other) && isOnSameSide(other, id, state.derived))
      : undefined;
    if (pool) pool.push(id);
    else totals.push([id]);
  }
  return totals;
}

/** Whether the engine publishes no total for `player`'s side: a team that shares its life and is out. Each
 * seat's stored life is then only that seat's share of it, so there is no figure to show. */
export function hasNoPublishedTotal(state: GameState, player: PlayerId): boolean {
  return sharesLife(state, player)
    && !state.derived?.shared_life?.some((side) => side.members.includes(player));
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
