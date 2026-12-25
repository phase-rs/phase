import type { ObjectId, TargetRef } from "../../adapter/types.ts";
import type { ChoreographyContext, Point } from "../presenters/types.ts";
import { shieldTarget } from "../preventedHits.ts";
import { PREVENTION_SHIELD_FADE, PREVENTION_SHIELD_MS, usePreventionCues } from "../preventionCues.ts";
import { damageLandingMs, type StepEffect } from "../types.ts";

const MIN_SIZE = 40;
const MAX_SIZE = 92;
/** A player's shield hangs under the plate, so it can be large without covering life or name. */
const PLAYER_SIZE = 76;
/** How far below a card's centre its shield sits, by the card's height: two cards meet with their centres close. */
const CARD_DROP = 0.18;
/** The lowest a shield reaches below a card's centre, by the card's height: just above the power and toughness. */
const CARD_FLOOR = 0.38;

type ShieldContext = Pick<ChoreographyContext, "classic" | "pace" | "reduceMotion">;

/** `effect` starts: if it will show a shield, earlier hits' still waiting on its target get their turn before it lands. */
export function makeWayForShield(effect: StepEffect, pace: number): void {
  const target = shieldTarget(effect);
  if (target) usePreventionCues.getState().hurry(target, damageLandingMs(effect, null) * pace, effect.shieldHit);
}

/**
 * CR 615: the shields over a creature or player whose damage was prevented, one
 * after another, each with its reported amount struck through. Those of one hit take
 * turns: each waits until the one before fades, or sooner when another hit follows
 * (`shieldMs`). A later hit's shield never waits.
 * `streaksFrom` names sources nothing else showed on their way: each sends a
 * streak with the first shield.
 */
export function showPreventionShield(
  { classic, pace, reduceMotion }: ShieldContext,
  target: TargetRef,
  { prevented = [], shieldMs = Infinity, shieldHit }: Pick<StepEffect, "prevented" | "shieldMs" | "shieldHit">,
  streaksFrom: readonly ObjectId[] = [],
): void {
  if (!(pace > 0)) return;
  const at = classic.damageTargetPosition(target, true);
  if (!at) return;
  const froms = reduceMotion ? [] : streaksFrom.flatMap((source): Point[] => {
    // A spell that dealt the damage has left the stack by now: where it was is in the snapshot.
    const was = classic.snapshotRect(source);
    const from = classic.objectPosition(source) ?? (was ? classic.center(was) : null);
    return from ? [from] : [];
  });
  const card = "Object" in target ? classic.objectRect(target.Object) : null;
  const size = card ? Math.max(MIN_SIZE, Math.min(MAX_SIZE, Math.min(card.width, card.height * 1.6) / 2)) : PLAYER_SIZE;
  const holdMs = Math.min(PREVENTION_SHIELD_MS * PREVENTION_SHIELD_FADE, shieldMs) * pace;
  prevented.filter((amount) => amount > 0).forEach((amount, index) => {
    usePreventionCues.getState().show({ target, hit: shieldHit, holdMs, at, ...("Object" in target && { on: target.Object }), drop: card ? Math.min(card.height * CARD_DROP, card.height * CARD_FLOOR - size * 0.54) : 0, underBar: "Player" in target, amount, froms: index === 0 ? froms : [], size, sideBySide: !card || card.width >= size * 2, speed: pace });
  });
}
