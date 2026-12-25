import type { AttackTarget, CombatState, GameEvent, TargetRef } from "../adapter/types.ts";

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

/** What the prevention rules read from combat: attack order, each attacker's player and target, and each blocker's attackers. */
interface CombatFacts {
  attackers: readonly number[];
  defendingPlayers: ReadonlyMap<number, number>;
  attackedObjects: ReadonlyMap<number, number>;
  blockerToAttacker: ReadonlyMap<number, readonly number[]>;
}

/** The state's combat facts, plus what the batch's own declarations add. */
function combatFacts(combat: CombatState | null | undefined, events: readonly GameEvent[]): CombatFacts | undefined {
  const attackers: number[] = [];
  const defendingPlayers = new Map<number, number>();
  const attackedObjects = new Map<number, number>();
  const blockerToAttacker = new Map<number, number[]>();

  const addAttacker = (id: number, defendingPlayer: number, target?: AttackTarget) => {
    if (defendingPlayers.has(id)) return;
    attackers.push(id);
    defendingPlayers.set(id, target?.type === "Player" ? target.data : defendingPlayer);
    if (target && target.type !== "Player") attackedObjects.set(id, target.data);
  };
  const addBlock = (blocker: number, attacker: number) => {
    const blocked = blockerToAttacker.get(blocker);
    if (!blocked) blockerToAttacker.set(blocker, [attacker]);
    else if (!blocked.includes(attacker)) blocked.push(attacker);
  };

  if (combat) {
    for (const attacker of combat.attackers) {
      addAttacker(attacker.object_id, attacker.defending_player, attacker.attack_target);
    }
    for (const [id, blocked] of Object.entries(combat.blocker_to_attacker)) {
      for (const attacker of blocked) addBlock(Number(id), attacker);
    }
  }
  for (const event of events) {
    if (event.type === "AttackersDeclared") {
      const { attacker_ids, defending_player, attacks } = event.data;
      const targets = new Map<number, AttackTarget>(attacks ?? []);
      for (const id of attacker_ids) addAttacker(id, defending_player, targets.get(id));
    } else if (event.type === "BlockersDeclared") {
      for (const [blocker, attacker] of event.data.assignments) addBlock(blocker, attacker);
    }
  }
  return attackers.length > 0 ? { attackers, defendingPlayers, attackedObjects, blockerToAttacker } : undefined;
}

/** Whether `sourceId` dealing damage to `target` is combat damage. */
function isCombatHit(facts: CombatFacts, sourceId: number, target: TargetRef): boolean {
  if ("Player" in target) return facts.defendingPlayers.get(sourceId) === target.Player;
  if (facts.attackers.includes(sourceId)) {
    return facts.attackedObjects.get(sourceId) === target.Object
      || (facts.blockerToAttacker.get(target.Object)?.includes(sourceId) ?? false);
  }
  return facts.blockerToAttacker.get(sourceId)?.includes(target.Object) ?? false;
}

interface HitPlay {
  hit: PreventedHit;
  isCombat: boolean;
}

/** Each hit of one prevention with its own kind, or null when the event stays as reported. */
function hitPlays(
  hits: readonly PreventedHit[],
  isCombat: boolean | undefined,
  facts: CombatFacts | undefined,
  target: TargetRef,
): HitPlay[] | null {
  if (isCombat != null) return hits.map((hit) => ({ hit, isCombat }));
  if (!facts) return null;
  const plays = hits.map((hit) => ({ hit, isCombat: isCombatHit(facts, hit.source_id, target) }));
  return plays.some((play) => play.isCombat) ? plays : null;
}

function attackPosition(facts: CombatFacts, sourceId: number): number {
  const own = facts.attackers.indexOf(sourceId);
  if (own >= 0) return own;
  const attacker = facts.blockerToAttacker.get(sourceId)?.[0];
  const blocked = attacker === undefined ? -1 : facts.attackers.indexOf(attacker);
  return blocked >= 0 ? blocked : facts.attackers.length;
}

function inAttackOrder(facts: CombatFacts, hits: readonly HitPlay[]): HitPlay[] {
  return hits
    .map((play, index) => ({ play, index, position: attackPosition(facts, play.hit.source_id) }))
    .sort((a, b) => a.position - b.position || a.index - b.index)
    .map(({ play }) => play);
}

function isHit(event: GameEvent, hit: PreventedHit, target: TargetRef, isCombat: boolean): event is DamageDealt {
  return event.type === "DamageDealt" && event.data.source_id === hit.source_id
    && event.data.is_combat === isCombat && sameTarget(event.data.target, target);
}

/** Whether `event` lies between two damage steps, or between two effects. CR 510.3: players get priority after each combat damage step. */
export const endsDamage = (event: GameEvent, inCombat: boolean): boolean =>
  event.type === "PriorityPassed" || event.type === "PhaseChanged" || (!inCombat && event.type === "EffectResolved");

/** The hit that already plays `hit`: its dealt part, or a swing another shield's share made. */
function playedHit(
  before: readonly GameEvent[],
  after: readonly GameEvent[],
  hit: PreventedHit,
  target: TargetRef,
  isCombat: boolean,
): GameEvent | undefined {
  if (!isCombat) {
    // One effect's damage is prevented just before the rest of it is dealt.
    for (const event of after) {
      if (endsDamage(event, false)) break;
      if (isHit(event, hit, target, false)) return event;
    }
  }
  // Damage dealt at once (all combat damage) is reported before what was prevented of it.
  for (let index = before.length - 1; index >= 0; index--) {
    const event = before[index];
    if (endsDamage(event, isCombat)) return undefined;
    if (isHit(event, hit, target, isCombat)) return event;
  }
  return undefined;
}

/**
 * Where a prevented hit joins `events`. A combat hit on a player goes ahead of
 * the totals of its damage step, which follow the hits that were dealt: a swarm's
 * flurry counts the hits up to its total. Any combat hit goes ahead of what a
 * shield dealt back: shields are reported in the order they were set up, so one
 * may name the damage another dealt back before the hit that caused it.
 */
function swingIndex(events: readonly GameEvent[], target: TargetRef, isCombat: boolean): number {
  if (isCombat && "Player" in target) {
    for (let index = events.length - 1; index >= 0 && !endsDamage(events[index], true); index--) {
      const total = events[index];
      if (total.type !== "CombatDamageDealtToPlayer" || total.data.player_id !== target.Player) continue;
      while (events[index - 1]?.type === "CombatDamageDealtToPlayer") index--;
      return index;
    }
  }
  let end = events.length;
  if (isCombat) {
    for (let last = events[end - 1]; last?.type === "DamageDealt" && !last.data.is_combat; last = events[end - 1]) end--;
  }
  return end;
}

/**
 * CR 615.6: prevented damage never happens, but the attack or spell that would
 * have dealt it still plays. Each hit the engine names becomes a hit of 0, so it
 * swings, pairs and is timed like any other; a partly prevented hit keeps its
 * own event, and shields that share a hit share its swing. CR 120.8 means the engine never reports a real hit of 0.
 * Hits of one event play in attack order when `combat` knows it; an event with
 * no `is_combat` is split by hit when `combat` shows a combat hit in it.
 * A prevention that names no hits (an older host) stays as it was reported.
 */
export function withPreventedHits(reported: GameEvent[], combat?: CombatState | null): PlayedHits {
  const prevented = new Map<GameEvent, number>();
  if (!reported.some((event) => event.type === "DamagePrevented" && event.data.hits?.length)) {
    return { events: reported, prevented };
  }
  const facts = combatFacts(combat, reported);
  const events: GameEvent[] = [];
  reported.forEach((event, index) => {
    if (event.type !== "DamagePrevented") {
      events.push(event);
      return;
    }
    const { hits, is_combat, target } = event.data;
    if (!hits?.length) {
      events.push(event);
      return;
    }
    const plays = hitPlays(hits, is_combat, facts, target);
    if (!plays) {
      events.push(event);
      return;
    }
    const ordered = facts && plays.some(({ isCombat }) => isCombat) ? inAttackOrder(facts, plays) : plays;
    for (const { hit, isCombat } of ordered) {
      let played = playedHit(events, reported.slice(index + 1), hit, target, isCombat);
      if (!played) {
        const swing: DamageDealt = {
          type: "DamageDealt",
          data: { source_id: hit.source_id, target, amount: 0, is_combat: isCombat },
        };
        events.splice(swingIndex(events, target, isCombat), 0, swing);
        played = swing;
      }
      prevented.set(played, (prevented.get(played) ?? 0) + hit.amount);
    }
  });
  return { events, prevented };
}
