import type { CombatState, GameEvent, TargetRef } from "../adapter/types.ts";
import { damageLandingMs, type AnimationStep, type StepEffect } from "./types.ts";

type DamageDealt = Extract<GameEvent, { type: "DamageDealt" }>;
type DamagePrevented = Extract<GameEvent, { type: "DamagePrevented" }>;
type Share = Required<NonNullable<DamagePrevented["data"]["hits"]>[number]>;

/** What one shield prevented of a hit, and the report that says so. */
export interface PreventedShare {
  amount: number;
  report: DamagePrevented;
}

export interface PlayedHits {
  events: GameEvent[];
  /** What was prevented of each hit, in report order, by the event that presents the hit. */
  prevented: ReadonlyMap<GameEvent, readonly PreventedShare[]>;
}

export const sameTarget = (a: TargetRef, b: TargetRef): boolean =>
  "Player" in a ? "Player" in b && a.Player === b.Player : "Object" in b && a.Object === b.Object;

/** The order combat hits play in: the attackers as declared, and each blocker's attackers. */
interface CombatFacts {
  attackerPositions: ReadonlyMap<number, number>;
  blockerToAttacker: ReadonlyMap<number, readonly number[]>;
}

/** The state's combat facts, plus what the batch's own declarations add. */
function combatFacts(combat: CombatState | null | undefined, events: readonly GameEvent[]): CombatFacts | undefined {
  const attackerPositions = new Map<number, number>();
  const blockerToAttacker = new Map<number, number[]>();
  const addAttacker = (id: number) => {
    if (!attackerPositions.has(id)) attackerPositions.set(id, attackerPositions.size);
  };
  const addBlock = (blocker: number, attacker: number) => {
    const blocked = blockerToAttacker.get(blocker);
    if (!blocked) blockerToAttacker.set(blocker, [attacker]);
    else if (!blocked.includes(attacker)) blocked.push(attacker);
  };

  if (combat) {
    for (const attacker of combat.attackers) addAttacker(attacker.object_id);
    for (const [id, blocked] of Object.entries(combat.blocker_to_attacker)) {
      for (const attacker of blocked) addBlock(Number(id), attacker);
    }
  }
  for (const event of events) {
    if (event.type === "AttackersDeclared") {
      for (const id of event.data.attacker_ids) addAttacker(id);
    } else if (event.type === "BlockersDeclared") {
      for (const [blocker, attacker] of event.data.assignments) addBlock(blocker, attacker);
    }
  }
  return attackerPositions.size > 0 ? { attackerPositions, blockerToAttacker } : undefined;
}

/** An attacker plays in its declared place, a blocker right after the attacker it blocks, anything else last. */
function attackPosition(facts: CombatFacts, sourceId: number): number {
  const own = facts.attackerPositions.get(sourceId);
  if (own !== undefined) return own * 2;
  const blocked = facts.blockerToAttacker.get(sourceId)?.[0];
  const position = blocked === undefined ? undefined : facts.attackerPositions.get(blocked);
  return position === undefined ? facts.attackerPositions.size * 2 : position * 2 + 1;
}

/** Whether `event` lies between two damage steps, or between two effects. CR 510.3: players get priority after each combat damage step. */
export const endsDamage = (event: GameEvent, inCombat: boolean): boolean =>
  event.type === "PriorityPassed" || event.type === "PhaseChanged" || (!inCombat && event.type === "EffectResolved");

/**
 * The hit `share` was prevented of: what is left of it, or a swing already made.
 * Prefer the engine's batch identity. Consider later hits first, then earlier
 * hits for reports published after delivery.
 */
function hitOf(events: readonly GameEvent[], reportIndex: number, share: Share, report: DamagePrevented): DamageDealt | undefined {
  const { damage_batch_id, target } = report.data;
  const isCombat = share.kind === "Combat";
  for (const step of [1, -1]) {
    for (let index = reportIndex + step; index >= 0 && index < events.length; index += step) {
      const event = events[index];
      if (damage_batch_id === undefined && endsDamage(event, isCombat)) break;
      if (event.type === "DamageDealt" && event.data.damage_batch_id === damage_batch_id
        && event.data.source_id === share.source_id && event.data.is_combat === isCombat
        && sameTarget(event.data.target, target)) return event;
    }
  }
  return undefined;
}

/** Whether `event`, reported right before `hit`, is what that hit did to its target. */
function isResultOf(event: GameEvent | undefined, { data: { target } }: DamageDealt): boolean {
  if ("Object" in target) return event?.type === "CounterRemoved" && event.data.object_id === target.Object;
  return (event?.type === "LifeChanged" && event.data.player_id === target.Player && event.data.amount < 0)
    || (event?.type === "PlayerCounterChanged" && event.data.player === target.Player);
}

/** What a shield dealt back, and the reports around it. */
const isDealtBack = (event: GameEvent | undefined): boolean =>
  (event?.type === "DamageDealt" && !event.data.is_combat)
  || event?.type === "EffectResolved" || event?.type === "ReplacementApplied" || event?.type === "DamagePrevented";

/**
 * Where the swing of a fully prevented hit joins `events`: a combat swing goes ahead
 * of the first hit of its damage step that attacks later, with what that hit did;
 * else, at a player, ahead of the step's totals, up to which a flurry counts its
 * hits. What a shield dealt back is reported first but plays after the swing, also
 * when that puts the swing ahead of an earlier attacker.
 */
function swingIndex(
  events: readonly GameEvent[],
  reportIndex: number,
  share: Share,
  target: TargetRef,
  facts: CombatFacts | undefined,
): number {
  if (share.kind !== "Combat") return reportIndex;
  let later: number | undefined;
  let totals: number | undefined;
  let answer: number | undefined;
  for (let index = reportIndex - 1; index >= 0 && !endsDamage(events[index], true); index--) {
    const event = events[index];
    if (event.type === "CombatDamageDealtToPlayer") {
      if (totals === index + 1 || (totals === undefined && "Player" in target && event.data.player_id === target.Player)) totals = index;
    } else if (event.type === "DamageDealt" && !event.data.is_combat && sameTarget(event.data.target, { Object: share.source_id })) {
      answer = index;
    } else if (facts && event.type === "DamageDealt" && event.data.is_combat
      && attackPosition(facts, event.data.source_id) > attackPosition(facts, share.source_id)) {
      later = index;
      while (isResultOf(events[later - 1], event)) later--;
    }
  }
  let place = later ?? totals ?? reportIndex;
  for (let index = place - 1; isDealtBack(events[index]); index--) {
    if (events[index].type === "DamageDealt") place = index;
  }
  return Math.min(place, answer ?? place);
}

/** The report's shares, or none when an older host left out what kind they are or whether they ended their hit. */
function sharesOf(event: GameEvent): readonly Share[] {
  const hits = event.type === "DamagePrevented" ? event.data.hits ?? [] : [];
  return hits.every((hit): hit is Share => hit.kind !== undefined && hit.ended !== undefined) ? hits : [];
}

/**
 * CR 615.6: prevented damage never happens, but the attack or spell that would have
 * dealt it still plays. A share that `ended` its hit makes a hit of 0 when none is
 * there to join, which swings and is timed like any other (the engine reports no real
 * hit of 0, CR 120.8). Any other share's hit is reported by itself, maybe in an earlier
 * batch: without it here, the share stays a report of its own.
 */
export function withPreventedHits(reported: GameEvent[], combat?: CombatState | null): PlayedHits {
  const prevented = new Map<GameEvent, PreventedShare[]>();
  const reports = reported.filter((event): event is DamagePrevented => sharesOf(event).length > 0);
  if (reports.length === 0) return { events: reported, prevented };

  const facts = combatFacts(combat, reported);
  const events = [...reported];
  for (const report of reports) {
    const { target } = report.data;
    for (const share of sharesOf(report)) {
      const reportIndex = events.indexOf(report);
      if (share.ended === 0 || hitOf(events, reportIndex, share, report)) continue;
      events.splice(swingIndex(events, reportIndex, share, target, facts), 0, {
        type: "DamageDealt",
        data: {
          source_id: share.source_id, target, amount: 0, is_combat: share.kind === "Combat",
          ...(report.data.damage_batch_id === undefined ? {} : { damage_batch_id: report.data.damage_batch_id }),
        },
      });
    }
  }
  // Only now: a shield may be reported before the one whose share made their swing.
  for (const report of reports) {
    const { target } = report.data;
    const reportIndex = events.indexOf(report);
    const alone: GameEvent[] = [];
    for (const share of sharesOf(report)) {
      const { source_id, amount } = share;
      const hit = hitOf(events, reportIndex, share, report);
      if (hit) prevented.set(hit, [...(prevented.get(hit) ?? []), { amount, report }]);
      else alone.push({ type: "DamagePrevented", data: { source_id, target, amount } });
    }
    events.splice(reportIndex, 1, ...alone);
  }
  return { events, prevented };
}

/** Who the shields of `effect` stand on, or null when it shows none. */
export function shieldTarget({ event, prevented }: StepEffect): TargetRef | null {
  if (event.type === "DamagePrevented") return event.data.target;
  if (!prevented?.length) return null;
  if (event.type === "GroupedDamageFlurry") return { Player: event.data.player_id };
  return event.type === "DamageDealt" ? event.data.target : null;
}

let lastShieldHit = 0;

/** The shields that land together on a target are one hit's, and share the time until the next one lands there. */
export function shareShieldTime(steps: readonly AnimationStep[]): void {
  let start = 0;
  const shields = steps.flatMap(({ effects, duration }) => {
    const from = start;
    start += duration;
    return effects.flatMap((effect) => {
      const target = shieldTarget(effect);
      return target ? [{ effect, target, landsAt: from + damageLandingMs(effect, null), count: effect.prevented?.length ?? 1 }] : [];
    });
  });
  for (const { effect, target, landsAt } of shields) {
    const here = shields.filter((other) => sameTarget(other.target, target));
    const next = Math.min(...here.filter((other) => other.landsAt > landsAt).map((other) => other.landsAt));
    const together = here.filter((other) => other.landsAt === landsAt);
    effect.shieldHit = together[0]!.effect.shieldHit ?? (lastShieldHit += 1);
    if (next < Infinity) effect.shieldMs = (next - landsAt) / together.reduce((sum, other) => sum + other.count, 0);
  }
}
