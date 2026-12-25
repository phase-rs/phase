import { describe, expect, it } from "vitest";

import type { AttackTarget, CombatState, GameEvent, GameState, TargetRef } from "../../adapter/types.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState, buildPlayers } from "../../test/factories/gameStateFactory.ts";
import { COMBAT_STRIKE_BANDS } from "../combatStrike.ts";
import { normalizeEvents } from "../eventNormalizer.ts";
import { shareShieldTime, withPreventedHits } from "../preventedHits.ts";
import { CARD_SLAM_FLIGHT_MS, GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS, type AnimationStep, type StepEffect } from "../types.ts";

const ME: TargetRef = { Player: 0 };
const OTHER: TargetRef = { Player: 1 };

type PreventedEvent = Extract<GameEvent, { type: "DamagePrevented" }>;
type Kind = "Combat" | "Noncombat";
interface ShareSpec { source: number; amount: number; kind?: Kind; ended?: number }

const prevented = (
  target: TargetRef,
  shares: ShareSpec[],
  { source = 99, is_combat }: { source?: number; is_combat?: boolean } = {},
): PreventedEvent => ({
  type: "DamagePrevented",
  data: {
    source_id: source,
    target,
    amount: shares.reduce((total, { amount }) => total + amount, 0),
    hits: shares.map(({ source: shareSource, amount, kind, ended }) => ({
      source_id: shareSource,
      amount,
      ...(kind === undefined ? {} : { kind }),
      ...(ended === undefined ? {} : { ended }),
    })),
    ...(is_combat === undefined ? {} : { is_combat }),
  },
});
const combatHit = (source: number, amount: number, ended: number): ShareSpec => ({ source, amount, kind: "Combat", ended });
const noncombatHit = (source: number, amount: number, ended: number): ShareSpec => ({ source, amount, kind: "Noncombat", ended });

const dealt = (source_id: number, target: TargetRef, amount: number, is_combat = true): GameEvent => ({
  type: "DamageDealt",
  data: { source_id, target, amount, is_combat },
});
const totalTo = (player_id: number, source_amounts: [number, number][]): GameEvent => ({
  type: "CombatDamageDealtToPlayer",
  data: { player_id, source_amounts, total_damage: source_amounts.reduce((total, [, amount]) => total + amount, 0) },
});
const life = (player_id: number, amount: number, damage_source?: number): GameEvent => ({
  type: "LifeChanged",
  data: { player_id, amount, ...(damage_source === undefined ? {} : { damage_source }) },
});

/** Each step's hits as [source, dealt, prevented]. */
const hitsOf = (events: GameEvent[], preEventState?: GameState | null) =>
  normalizeEvents(events, preEventState ? { preEventState } : undefined).map(({ effects }) =>
    effects.flatMap(({ event, prevented: stopped }) =>
      event.type === "DamageDealt" ? [[event.data.source_id, event.data.amount, stopped]] : []));

/** Each presented hit as [source, dealt, isCombat, prevented]. */
const presentedHits = (events: GameEvent[], preEventState?: GameState | null) =>
  normalizeEvents(events, preEventState ? { preEventState } : undefined)
    .flatMap(({ effects }) => effects.flatMap(({ event, prevented: stopped }) =>
      event.type === "DamageDealt"
        ? [[event.data.source_id, event.data.amount, event.data.is_combat, stopped]]
        : []));

const eventKey = (event: GameEvent): string => {
  switch (event.type) {
    case "DamageDealt": return `hit:${event.data.source_id}:${event.data.amount}`;
    case "LifeChanged": return `life:${event.data.player_id}:${event.data.amount}`;
    case "CombatDamageDealtToPlayer": return `total:${event.data.player_id}:${event.data.total_damage}`;
    case "CounterRemoved": return `counters:${event.data.object_id}:${event.data.count}`;
    default: return event.type;
  }
};

const cards = buildObjectMap(
  buildGameObject({ id: 1, name: "Garruk's Companion", power: 3, toughness: 2, controller: 1 }),
  buildGameObject({ id: 2, name: "Grizzly Bears", power: 2, toughness: 2, controller: 0 }),
  buildGameObject({ id: 3, name: "Grizzly Bears", power: 2, toughness: 2, controller: 0 }),
  buildGameObject({ id: 4, name: "War Mammoth", power: 3, toughness: 3, controller: 0 }),
  buildGameObject({ id: 8, name: "Hill Giant", power: 3, toughness: 3, controller: 1 }),
  buildGameObject({ id: 9, name: "Comeuppance" }),
  buildGameObject({ id: 10, name: "Refraction Trap" }),
  buildGameObject({ id: 11, name: "Baneslayer Angel", power: 5, toughness: 5, controller: 1 }),
  buildGameObject({ id: 12, name: "Mending Hands" }),
  buildGameObject({ id: 13, name: "Fog" }),
  buildGameObject({ id: 14, name: "Colossal Dreadmaw", power: 6, toughness: 6, controller: 1 }),
  buildGameObject({ id: 15, name: "Palisade Giant", power: 2, toughness: 7, controller: 0 }),
  buildGameObject({ id: 20, name: "Jace Beleren", controller: 0 }),
  buildGameObject({ id: 21, name: "Grizzly Bears", power: 2, toughness: 2, controller: 1 }),
  buildGameObject({ id: 22, name: "Gladecover Scout", power: 1, toughness: 1, controller: 1 }),
  buildGameObject({ id: 99, name: "Safe Passage" }),
);

const combatState = (attackers: number[], blockerToAttacker: Record<string, number[]> = {}): CombatState => ({
  attackers: attackers.map((object_id) => ({
    object_id,
    defending_player: 0,
    attack_target: { type: "Player" as const, data: 0 },
  })),
  blocker_assignments: {},
  blocker_to_attacker: blockerToAttacker,
  blockers_declared_by: [],
  pending_blocker_declaration_events: [],
  damage_assignments: {},
  first_strike_done: false,
  damage_step_index: null,
  pending_damage: [],
  regular_damage_done: false,
});

const combatTargeting = (attackers: { source: number; target: AttackTarget }[], blockerToAttacker: Record<string, number[]> = {}): CombatState => ({
  ...combatState(attackers.map(({ source }) => source), blockerToAttacker),
  attackers: attackers.map(({ source, target }) => ({
    object_id: source,
    defending_player: target.type === "Player" ? target.data : 0,
    attack_target: target,
  })),
});

describe("prevented hits", () => {
  it("play as the attacks they would have been, one after another", () => {
    expect(hitsOf([prevented(ME, [combatHit(21, 2, 1), combatHit(8, 3, 1)])]))
      .toEqual([[[21, 0, [2]]], [[8, 0, [3]]]]);
  });

  it("keep attacker and blocker one exchange", () => {
    expect(hitsOf([prevented({ Object: 1 }, [combatHit(2, 2, 1)]), prevented({ Object: 2 }, [combatHit(1, 3, 1)])]))
      .toEqual([[[2, 0, [2]], [1, 0, [3]]]]);
  });

  it("swing with the weight and time of the attacker's power", () => {
    const preEventState = buildGameState({ objects: buildObjectMap(buildGameObject({ id: 1, power: 5, controller: 1 })) });
    const [step] = normalizeEvents([prevented(ME, [combatHit(1, 5, 1)])], { preEventState });
    const [real] = normalizeEvents([dealt(1, ME, 5)], { preEventState });

    expect(step.effects[0].strikeBand).toBe(COMBAT_STRIKE_BANDS.heavy);
    expect(step.duration).toBe(real.duration);
  });

  it("join the part that was dealt, in combat and from a spell", () => {
    expect(hitsOf([dealt(14, ME, 2), prevented(ME, [combatHit(14, 4, 0)])])).toEqual([[[14, 2, [4]]]]);
    expect(hitsOf([prevented(ME, [noncombatHit(7, 1, 0)]), dealt(7, ME, 2, false)])).toEqual([[[7, 2, [1]]]]);
  });

  it("are one swing when two shields stopped it together, each showing its own amount", () => {
    expect(hitsOf([prevented(ME, [combatHit(14, 4, 1)]), prevented(ME, [combatHit(14, 2, 0)])]))
      .toEqual([[[14, 0, [4, 2]]]]);
  });

  it("are one swing when the first shield also did something before the second reported", () => {
    expect(hitsOf([prevented(ME, [combatHit(11, 4, 1)]), life(0, 4), prevented(ME, [combatHit(11, 1, 0)])]).flat())
      .toEqual([[11, 0, [4, 1]]]);
  });

  it("swing once in each damage step of a double striker", () => {
    const pass: GameEvent = { type: "PriorityPassed", data: { player_id: 0 } };
    expect(hitsOf([dealt(1, ME, 1), pass, prevented(ME, [combatHit(1, 1, 1)])]))
      .toEqual([[[1, 1, undefined]], [[1, 0, [1]]]]);
    expect(hitsOf([prevented(ME, [combatHit(1, 1, 1)]), pass, prevented(ME, [combatHit(1, 1, 1)])]))
      .toEqual([[[1, 0, [1]]], [[1, 0, [1]]]]);
    // The shield ran out: the second hit is dealt in full.
    expect(hitsOf([prevented(ME, [combatHit(1, 1, 1)]), pass, dealt(1, ME, 1)]))
      .toEqual([[[1, 0, [1]]], [[1, 1, undefined]]]);
  });

  it("become one flurry from the number of attackers at which real hits do", () => {
    const hits = Array.from({ length: 12 }, (_, id): ShareSpec => combatHit(id + 1, 2, 1));
    const steps = normalizeEvents([prevented(ME, hits)]);

    expect(steps).toHaveLength(1);
    expect(steps[0].effects[0]).toMatchObject({
      event: { type: "GroupedDamageFlurry", data: { total_damage: 0, hit_count: 12 } },
      prevented: [24],
    });
  });

  it.each([13, 16])("stay one flurry when the third of %i attackers is blocked, under Fog", (count) => {
    const ids = Array.from({ length: count }, (_, id) => id + 101);
    const blocked = ids[2];
    const blocker = 2;
    const free = ids.filter((id) => id !== blocked);
    const attackers = ids.map((id) => buildGameObject({
      id, name: "Gladecover Scout", power: 1, toughness: 1, controller: 1,
      card_types: { supertypes: [], core_types: ["Creature"], subtypes: [] },
    }));
    const preEventState = buildGameState({
      objects: { ...cards, ...buildObjectMap(...attackers) },
      combat: combatState(ids, { [blocker]: [blocked] }),
    });
    const effects = normalizeEvents([
      prevented(ME, free.map((id) => combatHit(id, 1, 1)), { source: 13 }),
      prevented({ Object: blocked }, [combatHit(blocker, 2, 1)], { source: 13 }),
      prevented({ Object: blocker }, [combatHit(blocked, 1, 1)], { source: 13 }),
    ], { preEventState }).flatMap((step) => step.effects);

    const flurries = effects.filter(({ event }) => event.type === "GroupedDamageFlurry");
    expect(flurries).toHaveLength(1);
    expect(flurries[0]).toMatchObject({
      event: { data: { source_ids: free, total_damage: 0, hit_count: count - 1 } },
      prevented: [count - 1],
    });
    expect(effects.flatMap(({ event, prevented: stopped }) =>
      event.type === "DamageDealt" ? [[event.data.source_id, stopped]] : []))
      .toEqual([[blocked, [1]], [blocker, [2]]]);
  });

  it("join the flurry of the attackers that got through, counted together", () => {
    // Ten 1/1s were dealt and one 3-point hit partly; the engine reports the total before what was prevented.
    const through = Array.from({ length: 10 }, (_, id) => id + 1);
    const total = totalTo(0, [...through.map((id): [number, number] => [id, 1]), [11, 2]]);
    const steps = normalizeEvents([
      ...through.map((id) => dealt(id, ME, 1)), dealt(11, ME, 2), total,
      prevented(ME, [combatHit(11, 1, 0), combatHit(12, 1, 1), combatHit(13, 1, 1)]),
    ]);

    expect(steps).toHaveLength(1);
    expect(steps[0].effects[0]).toMatchObject({
      event: { type: "GroupedDamageFlurry", data: { source_ids: [...through, 11, 12, 13], total_damage: 12, hit_count: 13 } },
      prevented: [3],
    });
  });

  it("never join the flurry of the next damage step", () => {
    // Twelve double strikers: the first hits are prevented in full, the second hits dealt.
    const ids = Array.from({ length: 12 }, (_, id) => id + 1);
    const total = totalTo(0, ids.map((id): [number, number] => [id, 1]));
    const flurries = normalizeEvents([
      prevented(ME, ids.map((id) => combatHit(id, 1, 1))),
      { type: "PriorityPassed", data: { player_id: 0 } },
      ...ids.map((id) => dealt(id, ME, 1)), total,
    ]).map(({ effects: [{ event, prevented: stopped }] }) =>
      event.type === "GroupedDamageFlurry" ? [event.data.total_damage, event.data.hit_count, stopped] : event.type);

    expect(flurries).toEqual([[0, 12, [12]], [12, 12, undefined]]);
  });

  it("stay one shield when the host names no hits", () => {
    const bare: GameEvent = { type: "DamagePrevented", data: { source_id: 1, target: ME, amount: 3 } };
    expect(normalizeEvents([bare])[0].effects[0].event).toBe(bare);
  });

  it("swing attackers in attack order, not source id order", () => {
    const preEventState = buildGameState({ objects: cards, combat: combatState([8, 1]) });

    expect(hitsOf([prevented(ME, [combatHit(1, 2, 1), combatHit(8, 3, 1)])], preEventState))
      .toEqual([[[8, 0, [3]]], [[1, 0, [2]]]]);
  });

  it("play a mixed event by each share's own kind without combat data", () => {
    expect(presentedHits([prevented({ Object: 1 }, [combatHit(2, 2, 1), noncombatHit(9, 1, 1)])]))
      .toEqual([[2, 0, true, [2]], [9, 0, false, [1]]]);
  });

  it("play a mixed event on a player by each share's own kind", () => {
    const preEventState = buildGameState({ objects: cards, combat: combatState([1]) });

    expect(presentedHits([prevented(ME, [combatHit(1, 1, 1), noncombatHit(10, 2, 1)])], preEventState))
      .toEqual([[1, 0, true, [1]], [10, 0, false, [2]]]);
  });

  it("play a mixed event on a blocking creature by each share's own kind", () => {
    const preEventState = buildGameState({ objects: cards, combat: combatState([1], { "2": [1] }) });

    expect(presentedHits([prevented({ Object: 2 }, [combatHit(1, 2, 1), noncombatHit(10, 2, 1)])], preEventState))
      .toEqual([[1, 0, true, [2]], [10, 0, false, [2]]]);
  });

  it("read attack order from AttackersDeclared in the same batch", () => {
    const preEventState = buildGameState({ objects: cards });
    const declared: Extract<GameEvent, { type: "AttackersDeclared" }> = {
      type: "AttackersDeclared",
      data: {
        attacker_ids: [8, 1],
        defending_player: 0,
        attacks: [[8, { type: "Player", data: 0 }], [1, { type: "Player", data: 0 }]],
      },
    };

    expect(hitsOf([declared, prevented(ME, [combatHit(1, 2, 1), combatHit(8, 3, 1)])], preEventState))
      .toEqual([[[8, 0, [3]]], [[1, 0, [2]]]]);
  });

  it("leave the reported hits unchanged", () => {
    const event = prevented(ME, [combatHit(1, 2, 1), combatHit(8, 3, 1)]);
    const hits = event.data.hits;
    hitsOf([event], buildGameState({ objects: cards, combat: combatState([8, 1]) }));

    expect(event.data.hits).toBe(hits);
    expect(hits).toEqual([
      { source_id: 1, amount: 2, kind: "Combat", ended: 1 },
      { source_id: 8, amount: 3, kind: "Combat", ended: 1 },
    ]);
  });

  it("use BlockersDeclared from the batch for the blocker's attack position", () => {
    const preEventState = buildGameState({ objects: cards, combat: combatState([1, 8]) });
    const blocked: Extract<GameEvent, { type: "BlockersDeclared" }> = {
      type: "BlockersDeclared",
      data: { assignments: [[2, 1]] },
    };

    expect(presentedHits([blocked, dealt(8, ME, 1), prevented({ Object: 1 }, [combatHit(2, 2, 1)])], preEventState))
      .toEqual([[2, 0, true, [2]], [8, 1, true, undefined]]);
  });

  it("play the blocker's blow before what Comeuppance deals back, whichever was reported first", () => {
    const objects = { ...cards, ...buildObjectMap(buildGameObject({ id: 2, name: "Comeuppance" })) };
    const preEventState = buildGameState({ objects, combat: combatState([1], { "3": [1] }) });

    expect(presentedHits([prevented({ Object: 1 }, [noncombatHit(2, 1, 1), combatHit(3, 2, 1)])], preEventState))
      .toEqual([[3, 0, true, [2]], [2, 0, false, [1]]]);
    expect(presentedHits([prevented({ Object: 1 }, [combatHit(3, 2, 1), noncombatHit(2, 1, 1)])], preEventState))
      .toEqual([[3, 0, true, [2]], [2, 0, false, [1]]]);
  });

  it.each([
    { first: "Safe Passage", order: [1, 0] },
    { first: "Comeuppance", order: [0, 1] },
  ])("play a blocked trampler's blows before what Comeuppance deals back, $first cast first", ({ order }) => {
    const preEventState = buildGameState({ objects: cards, combat: combatState([1], { "2": [1] }) });
    // The engine reports the shields in the order they were set up.
    const shields = [
      prevented(ME, [combatHit(1, 1, 1)], { source: 9 }),
      prevented({ Object: 1 }, [combatHit(2, 2, 1), noncombatHit(9, 1, 1)], { source: 99 }),
    ];
    const events = [dealt(1, { Object: 2 }, 2), ...order.map((index) => shields[index])];

    expect(hitsOf(events, preEventState)).toEqual([
      [[1, 2, undefined], [2, 0, [2]]],
      [[1, 0, [1]]],
      [[9, 0, [1]]],
    ]);
    expect(presentedHits(events, preEventState)).toEqual([
      [1, 2, true, undefined],
      [2, 0, true, [2]],
      [1, 0, true, [1]],
      [9, 0, false, [1]],
    ]);
  });

  it("swing before what Comeuppance deals back when nothing else was dealt", () => {
    const preEventState = buildGameState({ objects: cards, combat: combatState([8]) });
    const resolved: GameEvent = { type: "EffectResolved", data: { kind: "DealDamage", source_id: 9 } };

    expect(presentedHits([dealt(9, { Object: 8 }, 3, false), resolved, prevented(ME, [combatHit(8, 3, 1)], { source: 9 })], preEventState))
      .toEqual([[8, 0, true, [3]], [9, 3, false, undefined]]);
  });

  it("swing before what Comeuppance deals back, even ahead of an earlier attacker's hits", () => {
    // Hill Giant is declared first and blocked by Grizzly Bears; Garruk's Companion is unblocked.
    const preEventState = buildGameState({ objects: cards, combat: combatState([8, 1], { "2": [8] }) });
    const resolved: GameEvent = { type: "EffectResolved", data: { kind: "DealDamage", source_id: 9 } };

    expect(presentedHits([
      dealt(9, { Object: 1 }, 3, false), resolved,
      dealt(8, { Object: 2 }, 3), dealt(2, { Object: 8 }, 2),
      prevented(ME, [combatHit(1, 3, 1)], { source: 9 }),
    ], preEventState)).toEqual([
      [1, 0, true, [3]], [9, 3, false, undefined], [8, 3, true, undefined], [2, 2, true, undefined],
    ]);
  });

  it("leaves an event whose shares lack kind or ended exactly as reported", () => {
    const preEventState = buildGameState({ objects: cards, combat: combatState([1], { "2": [1] }) });
    for (const share of [
      { source: 2, amount: 2, ended: 1 },
      { source: 2, amount: 2, kind: "Combat" as const },
    ]) {
      const event = prevented({ Object: 1 }, [share]);
      expect(normalizeEvents([event], { preEventState })[0].effects[0].event).toBe(event);
    }
  });

  it("shows only a shield when the hit was dealt in an earlier batch: Baneslayer Angel", () => {
    const baneslayer = 11;
    const batchA = [dealt(baneslayer, ME, 1), totalTo(0, [[baneslayer, 1]])];
    const batchB = [life(0, 1, baneslayer), prevented(ME, [combatHit(baneslayer, 4, 0)], { source: 12 })];
    const a = normalizeEvents(batchA).flatMap(({ effects }) => effects.map(({ event }) => event));
    const b = normalizeEvents(batchB).flatMap(({ effects }) => effects.map(({ event }) => event));

    expect(a.some((event) => event.type === "DamageDealt")).toBe(true);
    expect(b.some((event) => event.type === "DamageDealt")).toBe(false);
    const shields = b.filter((event): event is PreventedEvent => event.type === "DamagePrevented");
    expect(shields).toHaveLength(1);
    expect(shields[0].data).toEqual({ source_id: baneslayer, target: ME, amount: 4 });
  });

  it("puts Hill Giant's swing ahead of the later attacker's unit and keeps Grizzly Bears's life loss with its hit", () => {
    const giant = 8;
    const bears = 21;
    const preEventState = buildGameState({ objects: cards, combat: combatState([giant, bears]) });
    const reported = [
      life(0, -1, bears),
      dealt(bears, ME, 1),
      totalTo(0, [[bears, 1]]),
      prevented(ME, [combatHit(giant, 3, 1), combatHit(bears, 1, 0)]),
    ];
    const played = withPreventedHits(reported, preEventState.combat);
    const steps = normalizeEvents(reported, { preEventState });

    expect(played.events.map(eventKey)).toEqual(["hit:8:0", "life:0:-1", "hit:21:1", "total:0:1"]);
    expect(hitsOf(reported, preEventState)).toEqual([[[giant, 0, [3]]], [[bears, 1, [1]]]]);
    const bearsStep = steps.find((step) => step.effects.some(({ event }) => event.type === "DamageDealt" && event.data.source_id === bears));
    expect(bearsStep?.effects.map(({ event }) => event.type)).toEqual(["DamageDealt", "LifeChanged"]);
    const giantStep = steps.find((step) => step.effects.some(({ event }) => event.type === "DamageDealt" && event.data.source_id === giant));
    expect(giantStep?.effects.some(({ event }) => event.type === "LifeChanged")).toBe(false);
  });

  it("places a blocker's swing ahead of the later attacker's unit: War Mammoth blocks Hill Giant", () => {
    const giant = 8;
    const mammoth = 4;
    const bears = 22;
    const preEventState = buildGameState({ objects: cards, combat: combatState([giant, bears], { "4": [giant] }) });
    const reported = [
      life(0, -1, bears),
      dealt(bears, ME, 1),
      totalTo(0, [[bears, 1]]),
      prevented({ Object: giant }, [combatHit(mammoth, 3, 1)]),
    ];
    const played = withPreventedHits(reported, preEventState.combat);

    expect(played.events.map(eventKey)).toEqual(["hit:4:0", "life:0:-1", "hit:22:1", "total:0:1"]);
    expect(hitsOf(reported, preEventState)).toEqual([[[mammoth, 0, [3]]], [[bears, 1, undefined]]]);
  });

  it("keeps Jace Beleren's counter removal with the hit behind a prevented attacker's swing", () => {
    const jace = 20;
    const giant = 8;
    const bears = 21;
    const attack: AttackTarget = { type: "Planeswalker", data: jace };
    const preEventState = buildGameState({
      objects: cards,
      combat: combatTargeting([{ source: giant, target: attack }, { source: bears, target: attack }]),
    });
    const reported: GameEvent[] = [
      { type: "CounterRemoved", data: { object_id: jace, counter_type: "loyalty", count: 1 } },
      dealt(bears, { Object: jace }, 1),
      prevented({ Object: jace }, [combatHit(giant, 3, 1), combatHit(bears, 1, 0)]),
    ];
    const played = withPreventedHits(reported, preEventState.combat);

    expect(played.events.map(eventKey)).toEqual(["hit:8:0", "counters:20:1", "hit:21:1"]);
    expect(presentedHits(reported, preEventState)).toEqual([
      [giant, 0, true, [3]],
      [bears, 1, true, [1]],
    ]);
  });

  it("places a swing across two defending players by the later hit's own target's life loss", () => {
    const giant = 8;
    const scout = 22;
    const secondDefender: TargetRef = { Player: 2 };
    const preEventState = buildGameState({
      objects: cards,
      players: buildPlayers([0, 1, 2]),
      combat: combatTargeting([
        { source: giant, target: { type: "Player", data: 0 } },
        { source: scout, target: { type: "Player", data: 2 } },
      ]),
    });
    const reported = [
      life(2, -1, scout),
      dealt(scout, secondDefender, 1),
      totalTo(2, [[scout, 1]]),
      prevented(ME, [combatHit(giant, 3, 1)]),
    ];
    const played = withPreventedHits(reported, preEventState.combat);

    expect(played.events.map(eventKey)).toEqual(["hit:8:0", "life:2:-1", "hit:22:1", "total:2:1"]);
    expect(hitsOf(reported, preEventState)).toEqual([[[giant, 0, [3]]], [[scout, 1, undefined]]]);
  });

  it("joins Colossal Dreadmaw's hit on Palisade Giant when one hit already exists, and swings only with none", () => {
    const dreadmaw = 14;
    const giant = 15;

    expect(hitsOf([dealt(dreadmaw, { Object: giant }, 2), prevented({ Object: giant }, [combatHit(dreadmaw, 4, 1)])]))
      .toEqual([[[dreadmaw, 2, [4]]]]);
    expect(hitsOf([prevented({ Object: giant }, [combatHit(dreadmaw, 6, 1)])]))
      .toEqual([[[dreadmaw, 0, [6]]]]);
  });

  it("gives a flurry one share's amount when only one of its report's shares is inside it", () => {
    const through = Array.from({ length: 12 }, (_, id) => id + 1);
    const events = [
      dealt(7, ME, 1, false),
      ...through.map((id) => dealt(id, ME, 1)),
      totalTo(0, through.map((id): [number, number] => [id, 1])),
      prevented(ME, [noncombatHit(7, 3, 0), combatHit(1, 2, 0)]),
    ];
    const steps = normalizeEvents(events);
    const flurryStep = steps.find((step) => step.effects.some(({ event }) => event.type === "GroupedDamageFlurry"));
    const flurry = flurryStep?.effects.find(({ event }) => event.type === "GroupedDamageFlurry");
    const spell = steps.flatMap(({ effects }) => effects).find(({ event }) => event.type === "DamageDealt" && !event.data.is_combat);

    expect(flurry).toMatchObject({
      event: { type: "GroupedDamageFlurry", data: { total_damage: 12, hit_count: 12 } },
      prevented: [2],
    });
    expect(spell).toMatchObject({ event: { data: { source_id: 7, amount: 1 } }, prevented: [3] });
  });
});

describe("shareShieldTime", () => {
  const damageEffect = (target: TargetRef, prevented: readonly number[]): StepEffect => ({
    event: { type: "DamageDealt", data: { source_id: 5, target, amount: 0, is_combat: false } },
    duration: 500,
    prevented,
  });
  const stepOf = (duration: number, ...effects: StepEffect[]): AnimationStep => ({ duration, effects });

  it("leaves shieldMs out when no later shield lands on the target", () => {
    const only = damageEffect(ME, [3]);

    shareShieldTime([stepOf(500, only)]);

    expect(only).not.toHaveProperty("shieldMs");
  });

  it("leaves shieldMs out when the later shield is on another target", () => {
    const here = damageEffect(ME, [3]);
    const there = damageEffect(OTHER, [4]);

    shareShieldTime([stepOf(500, here), stepOf(500, there)]);

    expect(here).not.toHaveProperty("shieldMs");
    expect(there).not.toHaveProperty("shieldMs");
  });

  it("makes shields that land together one hit's, and any other landing a hit of its own", () => {
    const [first, together, elsewhere, later] = [ME, ME, OTHER, ME].map((target) => damageEffect(target, [1]));

    shareShieldTime([stepOf(500, first!, together!, elsewhere!), stepOf(500, later!)]);

    expect(together!.shieldHit).toBe(first!.shieldHit);
    expect(new Set([first, elsewhere, later].map((effect) => effect!.shieldHit)).size).toBe(3);
  });

  it("counts a flurry's shields for its player", () => {
    const flurry: StepEffect = {
      event: { type: "GroupedDamageFlurry", data: { player_id: 1, source_ids: [3], total_damage: 0, hit_count: 3 } },
      duration: 500,
      prevented: [1, 2],
    };
    const later = damageEffect(OTHER, [4]);

    shareShieldTime([stepOf(500, flurry), stepOf(500, later)]);

    expect(flurry.shieldMs).toBe((500 + CARD_SLAM_FLIGHT_MS - GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS) / 2);
    expect(later).not.toHaveProperty("shieldMs");
  });
});
