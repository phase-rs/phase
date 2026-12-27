import type { PlayerId, TargetRef } from "../adapter/types.ts";
import {
  type AnimationEvent,
  isLossOfHit,
  isPlayerDamageAnimationEvent,
  type StepEffect,
} from "./types.ts";

// One floating amount per life change. The life readout's pop and the table's
// floating numbers both ask here which of them draws it.

/**
 * Whether the readout's pop can carry this step's amount for the seat: the step
 * changes the seat's life exactly once, and either no hit on the seat is in the
 * step or the change is its one hit's own loss (`isLossOfHit`) of exactly the
 * damage dealt. Otherwise the hit's own floating number draws its damage:
 * several hits, a grouped flurry, a change that is not the hit's, and damage that
 * differs from the loss (a replaced loss).
 */
export function lifePopOwnsStep(effects: readonly StepEffect[], playerId: PlayerId): boolean {
  const changes: Extract<AnimationEvent, { type: "LifeChanged" }>[] = [];
  const hits: AnimationEvent[] = [];
  for (const { event } of effects) {
    if (event.type === "LifeChanged") {
      if (event.data.player_id === playerId && event.data.amount !== 0) changes.push(event);
    } else if (isPlayerDamageAnimationEvent(event, playerId) && !(event.type === "DamageDealt" && event.data.amount === 0)) {
      // A hit of 0 was prevented: it draws a shield, no number.
      hits.push(event);
    }
  }
  if (changes.length !== 1) return false;
  if (hits.length === 0) return true;
  const [change] = changes;
  const [hit] = hits;
  return hits.length === 1 && hit.type === "DamageDealt" && isLossOfHit(change, hit)
    && hit.data.amount === -change.data.amount;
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
