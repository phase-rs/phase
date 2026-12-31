import type { GameEvent } from "../adapter/types";
import type { AnimationEvent } from "../animation/types";

/** Where an effect plays: a card, a player, or the whole board. */
export type FxAnchor = { object: number } | { player: number } | null;

export interface PlannedFx {
  kind: "cast" | "attack" | "hit" | "strike" | "combo" | "hurt" | "ko" | "heal";
  anchor: FxAnchor;
  /** The spell's object, the number of hits, or the size of one hit. */
  value: number;
  /** The object a blow on a player came from, when it came from just one. */
  from?: number;
}

export const wholeBoard = (kind: PlannedFx["kind"], value: number): PlannedFx => ({ kind, anchor: null, value });

/**
 * What a style draws for one event of a presentation step, if anything. Reads the
 * engine's events as they are being shown and adds nothing to them: it decides
 * what to decorate, not what happened. When it is drawn is up to the step's
 * landings.
 */
export function planFx(event: AnimationEvent): PlannedFx | null {
  switch (event.type) {
    case "SpellCast":
      return wholeBoard("cast", event.data.object_id);
    case "DamageDealt": {
      const { source_id, target, amount } = event.data;
      if (amount <= 0) return null;
      return "Player" in target
        ? { kind: "strike", anchor: { player: target.Player }, value: amount, from: source_id }
        : { kind: "hit", anchor: { object: target.Object }, value: amount };
    }
    case "GroupedDamageFlurry":
      return event.data.total_damage > 0
        ? { kind: "strike", anchor: { player: event.data.player_id }, value: event.data.total_damage }
        : null;
    case "CreatureDestroyed":
      return { kind: "ko", anchor: { object: event.data.object_id }, value: 0 };
    case "LifeChanged":
      return event.data.amount > 0
        ? { kind: "heal", anchor: { player: event.data.player_id }, value: event.data.amount }
        : null;
    default:
      return null;
  }
}

/**
 * The charge for an attack declared in a committed update. Attacks are never a
 * presentation step of their own, so they are read from the update instead.
 */
export function planAttackFx(events: readonly GameEvent[]): PlannedFx | null {
  const attackers = events.reduce(
    (total, event) => total + (event.type === "AttackersDeclared" ? event.data.attacker_ids.length : 0), 0);
  return attackers > 0 ? wholeBoard("attack", attackers) : null;
}

/** How many hits that hurt an event shows. A hit prevented in full is none. */
export function hitsLanded(event: AnimationEvent): number {
  if (event.type === "GroupedDamageFlurry") return event.data.damaging_hit_count;
  return event.type === "DamageDealt" && event.data.amount > 0 ? 1 : 0;
}
