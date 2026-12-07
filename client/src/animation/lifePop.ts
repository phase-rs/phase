import type { PlayerId, TargetRef } from "../adapter/types.ts";
import { isPlayerDamageAnimationEvent, type StepEffect } from "./types.ts";

// One floating amount per life change. The life readout's pop and the table's
// floating numbers both ask here which of them draws it.

/**
 * Whether the readout's pop can carry this step's amount for the seat: the step
 * changes the seat's life exactly once, and either no hit on the seat is in the
 * step or its one hit dealt exactly the life lost. Otherwise the hit's own
 * floating number draws its damage: several hits, a grouped flurry, and damage
 * that differs from the loss (infect among the sources, a replaced loss).
 */
export function lifePopOwnsStep(effects: readonly StepEffect[], playerId: PlayerId): boolean {
  const changes: number[] = [];
  const hits: (number | null)[] = [];
  for (const { event } of effects) {
    if (event.type === "LifeChanged") {
      if (event.data.player_id === playerId && event.data.amount !== 0) changes.push(event.data.amount);
    } else if (isPlayerDamageAnimationEvent(event, playerId)) {
      hits.push(event.type === "DamageDealt" ? event.data.amount : null);
    }
  }
  if (changes.length !== 1) return false;
  return hits.length === 0 || (hits.length === 1 && hits[0] === -changes[0]);
}

/**
 * Whether the pop draws this seat's amount, so no floating number should. False
 * where no readout that pops is on the seat's HUD (opponent tabs, compact
 * strips, reduced motion).
 */
export function lifePopShows(effects: readonly StepEffect[], playerId: PlayerId): boolean {
  return lifePopOwnsStep(effects, playerId)
    && document.querySelector(`[data-player-hud="${playerId}"] [data-life-pop-host]`) !== null;
}

/** Whether a hit on `target` draws its floating number: always on a permanent,
 *  and on a player only where no readout pops the amount. */
export function showsDamageNumber(effects: readonly StepEffect[], target: TargetRef): boolean {
  return !("Player" in target && lifePopShows(effects, target.Player));
}
