import type { GameEvent, TargetRef } from "../adapter/types.ts";

type DamageDealt = Extract<GameEvent, { type: "DamageDealt" }>;
type DamagePrevented = Extract<GameEvent, { type: "DamagePrevented" }>;
type PreventedHit = NonNullable<DamagePrevented["data"]["hits"]>[number];

export interface PlayedHits {
  events: GameEvent[];
  /** How much of each hit was prevented, by the event that presents the hit. */
  prevented: ReadonlyMap<GameEvent, number>;
}

export const sameTarget = (a: TargetRef, b: TargetRef): boolean =>
  "Player" in a ? "Player" in b && a.Player === b.Player : "Object" in b && a.Object === b.Object;

function isHit(event: GameEvent, hit: PreventedHit, prevention: DamagePrevented): event is DamageDealt {
  return event.type === "DamageDealt" && event.data.source_id === hit.source_id
    && event.data.is_combat === prevention.data.is_combat && sameTarget(event.data.target, prevention.data.target);
}

/** Whether `event` lies between two damage steps, or between two effects. CR 510.3: players get priority after each combat damage step. */
export const endsDamage = (event: GameEvent, inCombat: boolean): boolean =>
  event.type === "PriorityPassed" || event.type === "PhaseChanged" || (!inCombat && event.type === "EffectResolved");

/** The hit that already plays `hit`: its dealt part, or a swing another shield's share made. */
function playedHit(
  before: readonly GameEvent[],
  after: readonly GameEvent[],
  hit: PreventedHit,
  prevention: DamagePrevented,
): GameEvent | undefined {
  const inCombat = prevention.data.is_combat === true;
  if (!inCombat) {
    // One effect's damage is prevented just before the rest of it is dealt.
    for (const event of after) {
      if (endsDamage(event, inCombat)) break;
      if (isHit(event, hit, prevention)) return event;
    }
  }
  // Damage dealt at once (all combat damage) is reported before what was prevented of it.
  for (let index = before.length - 1; index >= 0; index--) {
    const event = before[index];
    if (endsDamage(event, inCombat)) return undefined;
    if (isHit(event, hit, prevention)) return event;
  }
  return undefined;
}

/**
 * Where a prevented hit joins `events`. A combat hit on a player goes ahead of
 * the totals of its damage step, which follow the hits that were dealt: a swarm's
 * flurry counts the hits up to its total.
 */
function swingIndex(events: readonly GameEvent[], { target, is_combat }: DamagePrevented["data"]): number {
  if (is_combat && "Player" in target) {
    for (let index = events.length - 1; index >= 0 && !endsDamage(events[index], true); index--) {
      const total = events[index];
      if (total.type !== "CombatDamageDealtToPlayer" || total.data.player_id !== target.Player) continue;
      while (events[index - 1]?.type === "CombatDamageDealtToPlayer") index--;
      return index;
    }
  }
  return events.length;
}

/**
 * CR 615.1: prevented damage never happens, but the attack or spell that would
 * have dealt it still plays. Each hit the engine names becomes a hit of 0, so it
 * swings, pairs and is timed like any other; a partly prevented hit keeps its
 * own event, and shields that share a hit share its swing. CR 120.8 means the engine never reports a real hit of 0. A
 * prevention that names no hits (an older host) stays as it was reported.
 */
export function withPreventedHits(reported: GameEvent[]): PlayedHits {
  const prevented = new Map<GameEvent, number>();
  if (!reported.some((event) => event.type === "DamagePrevented" && event.data.hits?.length)) {
    return { events: reported, prevented };
  }
  const events: GameEvent[] = [];
  reported.forEach((event, index) => {
    if (event.type !== "DamagePrevented") {
      events.push(event);
      return;
    }
    const { hits, is_combat, target } = event.data;
    if (!hits?.length || is_combat == null) {
      events.push(event);
      return;
    }
    for (const hit of hits) {
      let played = playedHit(events, reported.slice(index + 1), hit, event);
      if (!played) {
        const swing: DamageDealt = {
          type: "DamageDealt",
          data: { source_id: hit.source_id, target, amount: 0, is_combat },
        };
        events.splice(swingIndex(events, event.data), 0, swing);
        played = swing;
      }
      prevented.set(played, (prevented.get(played) ?? 0) + hit.amount);
    }
  });
  return { events, prevented };
}
