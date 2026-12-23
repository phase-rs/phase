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

/** The hit whose other part was dealt, if only a part was prevented. */
function dealtPart(
  before: readonly GameEvent[],
  after: readonly GameEvent[],
  hit: PreventedHit,
  prevention: DamagePrevented,
): GameEvent | undefined {
  if (!prevention.data.is_combat) {
    // One effect's damage is prevented just before the rest of it is dealt.
    for (const event of after) {
      if (event.type === "EffectResolved") break;
      if (isHit(event, hit, prevention)) return event;
    }
  }
  // Damage dealt at once (all combat damage) is reported before what was prevented of it.
  for (let index = before.length - 1; index >= 0; index--) {
    const event = before[index];
    if (event.type === "PhaseChanged" || (!prevention.data.is_combat && event.type === "EffectResolved")) return undefined;
    // An amount of 0 is an earlier prevented hit: what lies before it belongs to an earlier damage step.
    if (isHit(event, hit, prevention)) return event.data.amount > 0 ? event : undefined;
  }
  return undefined;
}

/**
 * CR 615.1: prevented damage never happens, but the attack or spell that would
 * have dealt it still plays. Each hit the engine names becomes a hit of 0, so it
 * swings, pairs and is timed like any other; a partly prevented hit keeps its
 * own event. CR 120.8 means the engine never reports a real hit of 0. A
 * prevention that names no hits (an older host) stays as it was reported.
 */
export function withPreventedHits(reported: GameEvent[]): PlayedHits {
  const prevented = new Map<GameEvent, number>();
  if (!reported.some((event) => event.type === "DamagePrevented" && event.data.hits?.length)) {
    return { events: reported, prevented };
  }
  const events: GameEvent[] = [];
  // Several shields can share one hit; they report one after another.
  let run: DamageDealt[] = [];
  reported.forEach((event, index) => {
    if (event.type !== "DamagePrevented") {
      run = [];
      events.push(event);
      return;
    }
    const { hits, is_combat, target } = event.data;
    if (!hits?.length || is_combat === undefined) {
      events.push(event);
      return;
    }
    for (const hit of hits) {
      let played: GameEvent | undefined = run.find((other) => isHit(other, hit, event))
        ?? dealtPart(events, reported.slice(index + 1), hit, event);
      if (!played) {
        const swing: DamageDealt = {
          type: "DamageDealt",
          data: { source_id: hit.source_id, target, amount: 0, is_combat },
        };
        run.push(swing);
        events.push(swing);
        played = swing;
      }
      prevented.set(played, (prevented.get(played) ?? 0) + hit.amount);
    }
  });
  return { events, prevented };
}
