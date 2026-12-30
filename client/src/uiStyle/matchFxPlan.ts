import type { GameEvent } from "../adapter/types";
import type { AnimationEvent, AnimationStep } from "../animation/types";
import { impactDelayMsForAnimationEvent } from "../animation/types";

/** Where an effect plays: a card, a player, or the whole board. */
export type FxAnchor = { object: number } | { player: number } | null;

export interface PlannedFx {
  kind: "cast" | "attack" | "hit" | "strike" | "combo" | "hurt" | "ko" | "heal";
  anchor: FxAnchor;
  delayMs: number;
  /** The spell's object, the number of hits, or the size of one hit. */
  value: number;
  /** The object a blow on a player came from, when it came from just one. */
  from?: number;
}

const wholeBoard = (kind: PlannedFx["kind"], value: number, delayMs = 0): PlannedFx =>
  ({ kind, anchor: null, delayMs, value });

function planEvent(event: AnimationEvent, delayMs: number): PlannedFx[] {
  switch (event.type) {
    case "SpellCast":
      return [wholeBoard("cast", event.data.object_id)];
    case "DamageDealt": {
      const { source_id, target, amount } = event.data;
      if (amount <= 0) return [];
      return "Player" in target
        ? [{ kind: "strike", anchor: { player: target.Player }, delayMs, value: amount, from: source_id }]
        : [{ kind: "hit", anchor: { object: target.Object }, delayMs, value: amount }];
    }
    case "GroupedDamageFlurry":
      return event.data.total_damage > 0
        ? [{ kind: "strike", anchor: { player: event.data.player_id }, delayMs, value: event.data.total_damage }]
        : [];
    case "CreatureDestroyed":
      return [{ kind: "ko", anchor: { object: event.data.object_id }, delayMs: 0, value: 0 }];
    case "LifeChanged":
      return event.data.amount > 0
        ? [{ kind: "heal", anchor: { player: event.data.player_id }, delayMs: 0, value: event.data.amount }]
        : [];
    default:
      return [];
  }
}

/**
 * The charge for an attack declared in a committed update. Attacks are never a
 * presentation step of their own, so they are read from the update instead.
 */
export function planAttackFx(events: readonly GameEvent[]): PlannedFx[] {
  const attackers = events.reduce(
    (total, event) => total + (event.type === "AttackersDeclared" ? event.data.attacker_ids.length : 0), 0);
  return attackers > 0 ? [wholeBoard("attack", attackers)] : [];
}

/** How many damaging hits a step shows. */
export function hitsShown(step: AnimationStep): number {
  return step.effects.reduce((total, { event }) => {
    if (event.type === "GroupedDamageFlurry") return total + event.data.hit_count;
    return event.type === "DamageDealt" && event.data.amount > 0 ? total + 1 : total;
  }, 0);
}

/**
 * The style effects for one presentation step. Reads the engine's events as they
 * are being shown and adds nothing to them: it decides what to decorate, not
 * what happened. `chained` is how many hits the steps just before this one
 * showed: attackers usually strike in a step each, and count as one combo.
 */
export function planMatchFx(step: AnimationStep, localPlayer: number, chained = 0): PlannedFx[] {
  const planned = step.effects.flatMap((effect) =>
    planEvent(effect.event, impactDelayMsForAnimationEvent(effect.event, null, effect.strikeBand)));

  const hits = planned.filter((fx) => fx.kind === "hit" || fx.kind === "strike");
  const lastHitMs = Math.max(0, ...hits.map((fx) => fx.delayMs));
  const combo = chained + hitsShown(step);
  if (hits.length > 0 && combo > 1) planned.push(wholeBoard("combo", combo, lastHitMs));

  const hurt = hits.filter((fx) => fx.anchor && "player" in fx.anchor && fx.anchor.player === localPlayer);
  if (hurt.length > 0) {
    // One flash for the screen, as strong as the heaviest blow the engine reported.
    planned.push(wholeBoard("hurt", Math.max(...hurt.map((fx) => fx.value)), Math.min(...hurt.map((fx) => fx.delayMs))));
  }
  return planned;
}
