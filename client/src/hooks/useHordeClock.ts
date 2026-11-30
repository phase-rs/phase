import type { GameState, PlayerId } from "../adapter/types.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { formatLifeReadout, lifeReadout } from "./useDisplayedLife.ts";

/**
 * Engine-derived: this seat has no life total (the Horde). Never inferred from
 * format/archenemy on the client — the engine publishes the fact.
 */
export function seatHasNoLifeTotal(
  gameState: GameState | null | undefined,
  playerId: PlayerId,
): boolean {
  return (
    gameState?.players.find((player) => player.id === playerId)?.has_no_life_total ?? false
  );
}

/**
 * A Horde seat's library size — its damage clock. Damage and life loss the
 * Horde would suffer are redirected into milling, so this count is what its
 * "health" readout shows instead of the frozen `life` field.
 */
export function hordeLibraryCount(
  gameState: GameState | null | undefined,
  playerId: PlayerId,
): number {
  return gameState?.players.find((player) => player.id === playerId)?.library.length ?? 0;
}

/**
 * Phased-in creatures on the battlefield controlled by `playerId`.
 *
 * Display-side mirror of the creature clause of the engine's
 * `horde_is_defeated` (empty library AND no creatures): the readout shows this
 * alongside an empty library so the player can see WHY the Horde is still
 * alive at zero cards. Like the engine, phased-out permanents don't count
 * (CR 702.26b — treated as though they don't exist).
 */
export function hordeCreatureCount(
  gameState: GameState | null | undefined,
  playerId: PlayerId,
): number {
  if (!gameState) return 0;
  let count = 0;
  for (const id of gameState.battlefield) {
    const obj = gameState.objects[id];
    if (!obj || obj.controller !== playerId) continue;
    if (obj.phase_status?.status === "PhasedOut") continue;
    if (!obj.card_types.core_types.includes("Creature")) continue;
    count++;
  }
  return count;
}

export interface HordeClock {
  hasNoLifeTotal: boolean;
  libraryCount: number;
  creatureCount: number;
}

/**
 * The Horde defeat-clock for a seat: whether it has no life total plus both
 * halves of its clock (library depth + remaining creatures). Every Horde
 * readout goes through here so they all agree.
 */
export function useHordeClock(playerId: PlayerId): HordeClock {
  const gameState = useGameStore((state) => state.gameState);
  return {
    hasNoLifeTotal: seatHasNoLifeTotal(gameState, playerId),
    libraryCount: hordeLibraryCount(gameState, playerId),
    creatureCount: hordeCreatureCount(gameState, playerId),
  };
}

/**
 * Game-over summary value for a seat: normal seats show their life readout;
 * a seat with no life total (the Horde) shows its remaining library through
 * the caller's formatter (usually `zone.libraryCount`) — never the frozen
 * `life` field, which would read as a meaningless starting value.
 */
export function seatClockText(
  gameState: GameState | null | undefined,
  playerId: PlayerId,
  formatLibrary: (count: number) => string,
): string {
  if (seatHasNoLifeTotal(gameState, playerId)) {
    return formatLibrary(hordeLibraryCount(gameState, playerId));
  }
  return formatLifeReadout(lifeReadout(gameState, playerId));
}
