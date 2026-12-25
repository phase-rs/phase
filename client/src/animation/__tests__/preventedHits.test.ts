import { describe, expect, it } from "vitest";

import type { AttackTarget, CombatState, GameEvent, GameState } from "../../adapter/types.ts";
import { batch, stateFor, type Response } from "../../test/preventedDamageBatches.ts";
import { COMBAT_STRIKE_BANDS, combatStrikeStepMs } from "../combatStrike.ts";
import { normalizeEvents } from "../eventNormalizer.ts";
import { EVENT_DURATIONS, type StepEffect } from "../types.ts";

const idOf = (cards: Record<string, string>, name: string): number => {
  const id = Object.keys(cards).find((key) => cards[key] === name);
  if (id === undefined) throw new Error(`no ${name} in the batch`);
  return Number(id);
};

const preventedReports = (events: readonly GameEvent[]) =>
  events.filter((event): event is Extract<GameEvent, { type: "DamagePrevented" }> => event.type === "DamagePrevented");

/** The declaration events a batch's combat snapshot came from, for a state with no combat. */
function declarationsFor(combat: CombatState): GameEvent[] {
  const attacks: [number, AttackTarget][] = combat.attackers.map((attacker) => [attacker.object_id, attacker.attack_target]);
  const attackerIds = combat.attackers.map((attacker) => attacker.object_id);
  const declared: GameEvent = {
    type: "AttackersDeclared",
    data: {
      attacker_ids: attackerIds,
      defending_player: combat.attackers[0]!.defending_player,
      attacks,
    },
  };
  const assignments: [number, number][] = Object.entries(combat.blocker_to_attacker)
    .flatMap(([blocker, blocked]) => blocked.map((attacker): [number, number] => [Number(blocker), attacker]));
  return assignments.length > 0 ? [declared, { type: "BlockersDeclared", data: { assignments } }] : [declared];
}

/** Each presented hit as [source, dealt, isCombat, prevented]. */
const presentedHits = (events: GameEvent[], preEventState: GameState) =>
  normalizeEvents(events, { preEventState }).flatMap(({ effects }) => effects.flatMap(({ event, prevented }) =>
    event.type === "DamageDealt"
      ? [[event.data.source_id, event.data.amount, event.data.is_combat, prevented]]
      : []));

describe("prevented hits", () => {
  it("shows one shield when an older host omits the hit list", () => {
    // An older host really sends DamagePrevented with no hits.
    const fixture = batch("lifelink_choice");
    const response = fixture.responses[1]!;
    const event = structuredClone(preventedReports(response.events)[0]!);
    delete event.data.hits;
    delete event.data.is_combat;

    const [step] = normalizeEvents([event], { preEventState: stateFor(fixture.cards, response.combat) });
    expect(step!.effects[0]!.event).toBe(event);
  });

  it.each(["kind", "ended"] as const)("leaves a share without %s exactly as reported", (missing) => {
    // An older host really sends shares without kind or ended.
    const fixture = batch("shock_mending_hands");
    const event = structuredClone(preventedReports(fixture.responses[0]!.events)[0]!);
    const share = event.data.hits![0]!;
    if (missing === "kind") delete share.kind;
    else delete share.ended;

    const [step] = normalizeEvents([event]);
    expect(step!.effects[0]!.event).toBe(event);
  });

  it("reads attack order from AttackersDeclared in the same batch", () => {
    const fixture = batch("fog_two_attackers");
    // A player who passes everything automatically gets the declarations and the damage in one response.
    const response = fixture.responses[0]!;
    const events = [...declarationsFor(response.combat!), ...response.events];

    expect(presentedHits(events, stateFor(fixture.cards, null))).toEqual([
      [idOf(fixture.cards, "Hill Giant"), 0, true, [3]],
      [idOf(fixture.cards, "Grizzly Bears"), 0, true, [2]],
    ]);
  });

  it("uses BlockersDeclared from the batch for the blocker's attack position", () => {
    const fixture = batch("awe_strike_blocker");
    const response = fixture.responses[0]!;
    const events = [...declarationsFor(response.combat!), ...response.events];

    expect(presentedHits(events, stateFor(fixture.cards, null))).toEqual([
      [idOf(fixture.cards, "Hill Giant"), 3, true, undefined],
      [idOf(fixture.cards, "War Mammoth"), 0, true, [3]],
      [idOf(fixture.cards, "Llanowar Elves"), 1, true, undefined],
    ]);
  });

  it("leaves the reported hits unchanged", () => {
    const fixture = batch("rest_then_fog");
    const response = structuredClone(fixture.responses[0]!);
    const before = preventedReports(response.events).map((event) => event.data.hits);
    normalizeEvents(response.events, { preEventState: stateFor(fixture.cards, response.combat) });
    const after = preventedReports(response.events).map((event) => event.data.hits);

    expect(after).toEqual(before);
    expect(after.every((hits, index) => hits === before[index])).toBe(true);
  });

  it("swings with the weight and time of the attacker's power", () => {
    const fixture = batch("rest_then_fog");
    const response = fixture.responses[0]!;
    const [step] = normalizeEvents(response.events, { preEventState: stateFor(fixture.cards, response.combat) });
    const hit = step!.effects.find(({ event }) => event.type === "DamageDealt")!;

    expect(hit.event).toMatchObject({ type: "DamageDealt", data: { amount: 0 } });
    expect(hit.prevented).toEqual([4, 2]);
    expect(hit.strikeBand).toBe(COMBAT_STRIKE_BANDS.heavy);
    expect(step!.duration).toBe(combatStrikeStepMs(COMBAT_STRIKE_BANDS.heavy, EVENT_DURATIONS.DamageDealt!));
  });

  it("swings once in each damage step of a double striker", () => {
    const fixture = batch("crusader_armors");
    const [first, second] = fixture.responses as [Response, Response];
    const boundary: GameEvent = { type: "PriorityPassed", data: { player_id: 0 } };
    const endsDamageStep = (event: GameEvent | undefined) =>
      event?.type === "PriorityPassed" || event?.type === "PhaseChanged";
    const hasBoundary = endsDamageStep(first.events.at(-1)) || endsDamageStep(second.events[0]);
    const events = hasBoundary ? [...first.events, ...second.events] : [...first.events, boundary, ...second.events];
    const crusader = idOf(fixture.cards, "Mirran Crusader");

    expect(presentedHits(events, stateFor(fixture.cards, first.combat))).toEqual([
      [crusader, 0, true, [1, 1]],
      [crusader, 0, true, [1, 1]],
    ]);
  });
});

describe("the time a hit's shields share", () => {
  it("leaves shieldMs out when no later shield lands on the target", () => {
    const fixture = batch("rest_then_fog");
    const response = fixture.responses[0]!;
    const [step] = normalizeEvents(response.events, { preEventState: stateFor(fixture.cards, response.combat) });
    const hit = step!.effects.find(({ event }) => event.type === "DamageDealt")!;

    expect(hit).not.toHaveProperty("shieldMs");
  });

  it("leaves shieldMs out when later shields are on other targets", () => {
    const fixture = batch("fog_swarm");
    const response = fixture.responses[0]!;
    const steps = normalizeEvents(response.events, { preEventState: stateFor(fixture.cards, response.combat) });
    const effects = steps.flatMap(({ effects: stepEffects }) => stepEffects).filter(({ prevented }) => prevented?.length);

    expect(effects).toHaveLength(3);
    for (const effect of effects) expect(effect).not.toHaveProperty("shieldMs");
  });

  it("divides the time to the next hit between a hit's shields", () => {
    const fixture = batch("bears_armors");
    const response = fixture.responses[0]!;
    const steps = normalizeEvents(response.events, { preEventState: stateFor(fixture.cards, response.combat) });
    const hits = steps.map((step) => step.effects.find(({ event }) => event.type === "DamageDealt")!);

    expect(hits).toHaveLength(3);
    for (const hit of hits) expect(hit.prevented).toEqual([1, 1]);
    expect(hits[0]!.shieldMs).toBe(steps[0]!.duration / 2);
    expect(hits[1]!.shieldMs).toBe(steps[1]!.duration / 2);
    expect(hits[2]).not.toHaveProperty("shieldMs");
  });

  it("counts a flurry's shields for its player", () => {
    const fixture = batch("crusader_swarm");
    const [first, second] = fixture.responses as [Response, Response];
    // A player who passes everything automatically gets both damage steps in one response, a priority pass between them.
    const events: GameEvent[] = [...first.events, { type: "PriorityPassed", data: { player_id: 0 } }, ...second.events];
    const steps = normalizeEvents(events, { preEventState: stateFor(fixture.cards, first.combat) });
    const flurries = steps.flatMap(({ effects }) => effects).filter(({ event }) => event.type === "GroupedDamageFlurry");

    expect(flurries.map(({ prevented }) => prevented)).toEqual([[12, 12], [12, 12]]);
    const start = (flurry: StepEffect) => steps.slice(0, steps.findIndex(({ effects }) => effects.includes(flurry)))
      .reduce((sum, { duration }) => sum + duration, 0);
    expect(flurries[0]!.shieldMs).toBe((start(flurries[1]!) - start(flurries[0]!)) / 2);
    expect(flurries[1]).not.toHaveProperty("shieldMs");
  });
});
