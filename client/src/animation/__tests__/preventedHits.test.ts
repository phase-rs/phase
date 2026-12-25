import { describe, expect, it } from "vitest";

import type { CombatState, GameEvent, GameState, TargetRef } from "../../adapter/types.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../test/factories/gameStateFactory.ts";
import { COMBAT_STRIKE_BANDS } from "../combatStrike.ts";
import { normalizeEvents } from "../eventNormalizer.ts";

const ME: TargetRef = { Player: 0 };

type PreventedEvent = Extract<GameEvent, { type: "DamagePrevented" }>;

const prevented = (target: TargetRef, hits: [number, number][], is_combat: boolean | null = true): PreventedEvent => ({
  type: "DamagePrevented",
  data: {
    source_id: 99,
    target,
    amount: hits.reduce((total, [, amount]) => total + amount, 0),
    hits: hits.map(([source_id, amount]) => ({ source_id, amount })),
    ...(is_combat === null ? {} : { is_combat }),
  },
});
const dealt = (source_id: number, target: TargetRef, amount: number, is_combat = true): GameEvent => ({
  type: "DamageDealt",
  data: { source_id, target, amount, is_combat },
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

const cards = buildObjectMap(
  buildGameObject({ id: 1, name: "Garruk's Companion", power: 3, toughness: 2, controller: 1 }),
  buildGameObject({ id: 2, name: "Grizzly Bears", power: 2, toughness: 2, controller: 0 }),
  buildGameObject({ id: 3, name: "Grizzly Bears", power: 2, toughness: 2, controller: 0 }),
  buildGameObject({ id: 8, name: "Hill Giant", power: 3, toughness: 3, controller: 1 }),
  buildGameObject({ id: 9, name: "Comeuppance" }),
  buildGameObject({ id: 10, name: "Refraction Trap" }),
  buildGameObject({ id: 20, name: "Jace Beleren" }),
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

describe("prevented hits", () => {
  it("play as the attacks they would have been, one after another", () => {
    expect(hitsOf([prevented(ME, [[1, 2], [2, 3]])])).toEqual([[[1, 0, 2]], [[2, 0, 3]]]);
  });

  it("keep attacker and blocker one exchange", () => {
    expect(hitsOf([prevented({ Object: 1 }, [[2, 1]]), prevented({ Object: 2 }, [[1, 4]])]))
      .toEqual([[[2, 0, 1], [1, 0, 4]]]);
  });

  it("swing with the weight and time of the attacker's power", () => {
    const preEventState = buildGameState({ objects: buildObjectMap(buildGameObject({ id: 1, power: 5 })) });
    const [step] = normalizeEvents([prevented(ME, [[1, 5]])], { preEventState });
    const [real] = normalizeEvents([dealt(1, ME, 5)], { preEventState });

    expect(step.effects[0].strikeBand).toBe(COMBAT_STRIKE_BANDS.heavy);
    expect(step.duration).toBe(real.duration);
  });

  it("join the part that was dealt, in combat and from a spell", () => {
    expect(hitsOf([dealt(1, ME, 2), prevented(ME, [[1, 4]])])).toEqual([[[1, 2, 4]]]);
    expect(hitsOf([prevented(ME, [[7, 1]], false), dealt(7, ME, 2, false)])).toEqual([[[7, 2, 1]]]);
  });

  it("are one swing when two shields stopped it together", () => {
    expect(hitsOf([prevented(ME, [[1, 4]]), prevented(ME, [[1, 2]])])).toEqual([[[1, 0, 6]]]);
  });

  it("are one swing when the first shield also did something before the second reported", () => {
    const gained: GameEvent = { type: "LifeChanged", data: { player_id: 0, amount: 4 } };
    expect(hitsOf([prevented(ME, [[1, 4]]), gained, prevented(ME, [[1, 1]])]).flat()).toEqual([[1, 0, 5]]);
  });

  it("swing once in each damage step of a double striker", () => {
    const pass: GameEvent = { type: "PriorityPassed", data: { player_id: 0 } };
    expect(hitsOf([dealt(1, ME, 1), pass, prevented(ME, [[1, 1]])])).toEqual([[[1, 1, undefined]], [[1, 0, 1]]]);
    expect(hitsOf([prevented(ME, [[1, 1]]), pass, prevented(ME, [[1, 1]])])).toEqual([[[1, 0, 1]], [[1, 0, 1]]]);
    // The shield ran out: the second hit is dealt in full.
    expect(hitsOf([prevented(ME, [[1, 1]]), pass, dealt(1, ME, 1)])).toEqual([[[1, 0, 1]], [[1, 1, undefined]]]);
  });

  it("become one flurry from the number of attackers at which real hits do", () => {
    const hits = Array.from({ length: 12 }, (_, id): [number, number] => [id + 1, 2]);
    const steps = normalizeEvents([prevented(ME, hits)]);

    expect(steps).toHaveLength(1);
    expect(steps[0].effects[0]).toMatchObject({
      event: { type: "GroupedDamageFlurry", data: { total_damage: 0, hit_count: 12 } },
      prevented: 24,
    });
  });

  it("join the flurry of the attackers that got through, counted together", () => {
    // Ten 1/1s were dealt and one 3-point hit partly; the engine reports the total before what was prevented.
    const through = Array.from({ length: 10 }, (_, id) => id + 1);
    const total: GameEvent = {
      type: "CombatDamageDealtToPlayer",
      data: { player_id: 0, source_amounts: [...through.map((id): [number, number] => [id, 1]), [11, 2]], total_damage: 12 },
    };
    const steps = normalizeEvents([
      ...through.map((id) => dealt(id, ME, 1)), dealt(11, ME, 2), total, prevented(ME, [[11, 1], [12, 1], [13, 1]]),
    ]);

    expect(steps).toHaveLength(1);
    expect(steps[0].effects[0]).toMatchObject({
      event: { type: "GroupedDamageFlurry", data: { source_ids: [...through, 11, 12, 13], total_damage: 12, hit_count: 13 } },
      prevented: 3,
    });
  });

  it("never join the flurry of the next damage step", () => {
    // Twelve double strikers: the first hits are prevented in full, the second hits dealt.
    const ids = Array.from({ length: 12 }, (_, id) => id + 1);
    const total: GameEvent = {
      type: "CombatDamageDealtToPlayer",
      data: { player_id: 0, source_amounts: ids.map((id): [number, number] => [id, 1]), total_damage: 12 },
    };
    const flurries = normalizeEvents([
      prevented(ME, ids.map((id): [number, number] => [id, 1])),
      { type: "PriorityPassed", data: { player_id: 0 } },
      ...ids.map((id) => dealt(id, ME, 1)), total,
    ]).map(({ effects: [{ event, prevented: stopped }] }) =>
      event.type === "GroupedDamageFlurry" ? [event.data.total_damage, event.data.hit_count, stopped] : event.type);

    expect(flurries).toEqual([[0, 12, 12], [12, 12, undefined]]);
  });

  it("stay one shield when the host names no hits", () => {
    const bare: GameEvent = { type: "DamagePrevented", data: { source_id: 1, target: ME, amount: 3 } };
    expect(normalizeEvents([bare])[0].effects[0].event).toBe(bare);
  });

  it("swing attackers in attack order, not source id order", () => {
    const preEventState = buildGameState({ objects: cards, combat: combatState([8, 1]) });

    expect(hitsOf([prevented(ME, [[1, 2], [8, 3]])], preEventState))
      .toEqual([[[8, 0, 3]], [[1, 0, 2]]]);
  });

  it("split a mixed event by each hit's kind", () => {
    const preEventState = buildGameState({ objects: cards, combat: combatState([1], { "2": [1] }) });
    const presented = normalizeEvents([prevented({ Object: 1 }, [[2, 2], [9, 1]], null)], { preEventState })
      .flatMap(({ effects }) => effects.flatMap(({ event, prevented: stopped }) =>
        event.type === "DamageDealt"
          ? [[event.data.source_id, event.data.amount, event.data.is_combat, stopped]]
          : []));

    expect(presented).toEqual([[2, 0, true, 2], [9, 0, false, 1]]);
  });

  it("leave a mixed event as it was without combat data", () => {
    const event = prevented({ Object: 1 }, [[2, 2], [9, 1]], null);
    const preEventState = buildGameState({ objects: cards });

    expect(normalizeEvents([event], { preEventState })[0].effects[0].event).toBe(event);
  });

  it("split a mixed event on the attacked player", () => {
    const preEventState = buildGameState({ objects: cards, combat: combatState([1], { "2": [1] }) });

    expect(presentedHits([prevented(ME, [[1, 1], [10, 2]], null)], preEventState))
      .toEqual([[1, 0, true, 1], [10, 0, false, 2]]);
  });

  it("split a mixed event on a blocking creature hit by the attacker", () => {
    const preEventState = buildGameState({ objects: cards, combat: combatState([1], { "2": [1] }) });

    expect(presentedHits([prevented({ Object: 2 }, [[1, 2], [10, 2]], null)], preEventState))
      .toEqual([[1, 0, true, 2], [10, 0, false, 2]]);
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

    expect(hitsOf([declared, prevented(ME, [[1, 2], [8, 3]])], preEventState))
      .toEqual([[[8, 0, 3]], [[1, 0, 2]]]);
  });

  it("leave the reported hits unchanged", () => {
    const event = prevented(ME, [[1, 2], [8, 3]]);
    const hits = event.data.hits;
    hitsOf([event], buildGameState({ objects: cards, combat: combatState([8, 1]) }));

    expect(event.data.hits).toBe(hits);
    expect(hits).toEqual([{ source_id: 1, amount: 2 }, { source_id: 8, amount: 3 }]);
  });

  it("use BlockersDeclared from the batch when the state's combat has no blocks", () => {
    const preEventState = buildGameState({ objects: cards, combat: combatState([1]) });
    const blocked: Extract<GameEvent, { type: "BlockersDeclared" }> = {
      type: "BlockersDeclared",
      data: { assignments: [[2, 1]] },
    };

    expect(presentedHits([blocked, prevented({ Object: 1 }, [[2, 2], [9, 1]], null)], preEventState))
      .toEqual([[2, 0, true, 2], [9, 0, false, 1]]);
  });

  it("play the blocker's blow before what Comeuppance deals back, whichever has the lower id", () => {
    const objects = { ...cards, ...buildObjectMap(buildGameObject({ id: 2, name: "Comeuppance" })) };
    const preEventState = buildGameState({ objects, combat: combatState([1], { "3": [1] }) });

    expect(presentedHits([prevented({ Object: 1 }, [[2, 1], [3, 2]], null)], preEventState))
      .toEqual([[3, 0, true, 2], [2, 0, false, 1]]);
  });

  it("recognise a hit on the planeswalker an attacker attacks", () => {
    const preEventState = buildGameState({
      objects: cards,
      combat: {
        ...combatState([1], { "2": [1] }),
        attackers: [{ object_id: 1, defending_player: 0, attack_target: { type: "Planeswalker" as const, data: 20 } }],
      },
    });

    expect(presentedHits([prevented({ Object: 20 }, [[1, 1], [10, 2]], null)], preEventState))
      .toEqual([[1, 0, true, 1], [10, 0, false, 2]]);
  });

  it.each([
    { first: "Safe Passage", order: [1, 0] },
    { first: "Comeuppance", order: [0, 1] },
  ])("play a blocked trampler's blows before what Comeuppance deals back, $first cast first", ({ order }) => {
    const preEventState = buildGameState({ objects: cards, combat: combatState([1], { "2": [1] }) });
    // The engine reports the shields in the order they were set up.
    const shields = [prevented(ME, [[1, 1]]), prevented({ Object: 1 }, [[2, 2], [9, 1]], null)];
    const events = [dealt(1, { Object: 2 }, 2), ...order.map((index) => shields[index])];

    expect(hitsOf(events, preEventState)).toEqual([
      [[1, 2, undefined], [2, 0, 2]],
      [[1, 0, 1]],
      [[9, 0, 1]],
    ]);
    expect(presentedHits(events, preEventState)).toEqual([
      [1, 2, true, undefined],
      [2, 0, true, 2],
      [1, 0, true, 1],
      [9, 0, false, 1],
    ]);
  });

  it("leave a mixed event as reported when the facts recognise no combat hit", () => {
    const event = prevented({ Object: 1 }, [[2, 2], [9, 1]], null);
    const preEventState = buildGameState({ objects: cards, combat: combatState([1]) });

    expect(normalizeEvents([event], { preEventState })[0].effects[0].event).toBe(event);
  });
});
