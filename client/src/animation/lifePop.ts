import type { PlayerId, TargetRef } from "../adapter/types.ts";
import { isPlayerDamageAnimationEvent, type StepEffect } from "./types.ts";

// One floating amount per life change. The life readout's pop and the table's
// floating numbers both ask here which of them draws it.

/**
 * Whether the readout's pop can carry this step's amount for the seat: the step
 * changes the seat's life exactly once, by at most one hit. A step with several
 * hits keeps one floating number per hit instead.
 */
export function lifePopOwnsStep(effects: readonly StepEffect[], playerId: PlayerId): boolean {
  let changes = 0;
  let hits = 0;
  for (const { event } of effects) {
    if (event.type === "LifeChanged") {
      if (event.data.player_id === playerId && event.data.amount !== 0) changes += 1;
    } else if (isPlayerDamageAnimationEvent(event, playerId)) {
      hits += 1;
    }
  }
  return changes === 1 && hits <= 1;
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
