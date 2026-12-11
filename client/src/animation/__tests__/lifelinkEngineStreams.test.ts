/**
 * The animation normalizer against the event sequences the engine reports for a lifelink gain
 * (CR 120.3f + CR 702.15b), now that the gain's `LifeChanged` names the source that dealt the
 * damage (`damage_source`, set only on a change with `amount > 0` for a gain).
 *
 * Every fixture here is hand-written from the order the engine tests assert in
 * `crates/engine/tests/integration/life_loss_precedes_combat_damage_event.rs` and
 * `combat_lifelink_replacement_ordering.rs`: the lifelink gain is reported after every hit of
 * its source (combat: before the player's `CombatDamageDealtToPlayer` aggregate). When an order
 * asserted there changes, the matching fixture here must change with it.
 */
import { describe, expect, it, vi } from "vitest";

import type { GameEvent, GameState } from "../../adapter/types";
import { gameStateFactory } from "../../test/factories/gameStateFactory";
import { normalizeEvents } from "../eventNormalizer";
import { StepLandings } from "../stepLandings";
import type { AnimationStep, StepEffect } from "../types";

/** Seat 0's lifelinkers and the creatures they hit; the ids only need to differ. */
const CHILD_OF_NIGHT = 11;
const DAYBREAK_CHAPLAIN = 12;
const ARCHANGEL_OF_WRATH = 13;
const VAMPIRE_NIGHTHAWK = 14;
const GRIZZLY_BEARS = 30;

function hit(sourceId: number, target: { Player: number } | { Object: number }, amount: number, isCombat: boolean): GameEvent {
  return { type: "DamageDealt", data: { source_id: sourceId, target, amount, is_combat: isCombat } };
}

/** The life loss a hit's damage causes (CR 120.3a), reported before the hit. */
function loss(sourceId: number, playerId: number, amount: number, total: number): GameEvent {
  return { type: "LifeChanged", data: { player_id: playerId, amount, new_total: { total }, damage_source: sourceId } };
}

/** The lifelink gain a source's damage causes (CR 120.3f), naming that source. */
function gain(sourceId: number, playerId: number, amount: number, total: number): GameEvent {
  return { type: "LifeChanged", data: { player_id: playerId, amount, new_total: { total }, damage_source: sourceId } };
}

function aggregate(playerId: number, sources: [number, number][]): GameEvent {
  return {
    type: "CombatDamageDealtToPlayer",
    data: {
      player_id: playerId,
      source_amounts: sources,
      total_damage: sources.reduce((sum, [, amount]) => sum + amount, 0),
    },
  };
}

function gainsIn(steps: AnimationStep[]) {
  return steps.flatMap((step, stepIndex) =>
    step.effects.flatMap(({ event }) =>
      event.type === "LifeChanged" && event.data.amount > 0
        ? [{ stepIndex, amount: event.data.amount, source: event.data.damage_source, player: event.data.player_id }]
        : [],
    ),
  );
}

function hitSourcesIn(step: AnimationStep): number[] {
  return step.effects.flatMap(({ event }) => (event.type === "DamageDealt" ? [event.data.source_id] : []));
}

/** A step's gain of `gainSource`, presented through the step's landings; `land(source)` reports
 *  the paint of that source's hit. */
function presentGain(step: AnimationStep, gainSource: number) {
  const registry = new StepLandings(step.effects);
  const gainEffect = step.effects.find(({ event }) =>
    event.type === "LifeChanged" && event.data.amount > 0 && event.data.damage_source === gainSource)!;
  const paint = vi.fn();
  const reports = new Map<number, () => void>();
  for (const effect of step.effects) {
    if (effect.event.type === "DamageDealt") reports.set(effect.event.data.source_id, registry.registerHit(effect, () => {}));
  }
  registry.presentLife(gainEffect, paint);
  return { paint, land: (source: number) => reports.get(source)!() };
}

/** Every life reading in presentation order, with the engine report position it came from. */
function readingsInOrder(steps: AnimationStep[]): { seat: number; order: number; total: number | undefined }[] {
  return steps.flatMap((step) => step.effects.flatMap((effect: StepEffect) =>
    effect.event.type === "LifeChanged"
      ? [{ seat: effect.event.data.player_id, order: effect.sourceEventOrder ?? -1, total: effect.event.data.new_total?.total }]
      : []));
}

describe("lifelink gains as the engine reports them", () => {
  it("B1: a self-aimed Archangel of Wrath shows its loss, hit and gain as one step", () => {
    // Archangel of Wrath, kicked once, aimed at its own controller: loss, damage, then gain.
    const steps = normalizeEvents([
      loss(ARCHANGEL_OF_WRATH, 0, -2, 18),
      hit(ARCHANGEL_OF_WRATH, { Player: 0 }, 2, false),
      gain(ARCHANGEL_OF_WRATH, 0, 2, 20),
    ]);

    expect(steps).toHaveLength(1);
    expect(gainsIn(steps)).toEqual([{ stepIndex: 0, amount: 2, source: ARCHANGEL_OF_WRATH, player: 0 }]);
    expect(steps[0].effects.filter(({ event }) => event.type === "LifeChanged")).toHaveLength(2);
  });

  it("B3: two lifelink attackers' gains each land with their own source's hit", () => {
    // Child of Night (2) and Daybreak Chaplain (1), both seat 0's, attack seat 1: each hit is
    // preceded by its loss, both gains follow both hits, and the aggregate comes last.
    const steps = normalizeEvents([
      loss(CHILD_OF_NIGHT, 1, -2, 18),
      hit(CHILD_OF_NIGHT, { Player: 1 }, 2, true),
      loss(DAYBREAK_CHAPLAIN, 1, -1, 17),
      hit(DAYBREAK_CHAPLAIN, { Player: 1 }, 1, true),
      gain(CHILD_OF_NIGHT, 0, 2, 22),
      gain(DAYBREAK_CHAPLAIN, 0, 1, 23),
      aggregate(1, [[CHILD_OF_NIGHT, 2], [DAYBREAK_CHAPLAIN, 1]]),
    ]);

    // Reach-guard: the two hits are separate steps, so the step each gain joins is real.
    expect(steps).toHaveLength(2);
    expect(hitSourcesIn(steps[0])).toEqual([CHILD_OF_NIGHT]);
    expect(hitSourcesIn(steps[1])).toEqual([DAYBREAK_CHAPLAIN]);
    expect(gainsIn(steps).map(({ stepIndex, amount, source }) => [stepIndex, amount, source])).toEqual([
      [0, 2, CHILD_OF_NIGHT],
      [1, 1, DAYBREAK_CHAPLAIN],
    ]);
  });

  it("B7: a noncombat lifelink hit at a creature shows the gain with the hit", () => {
    // Archangel of Wrath, kicked once, aimed at a Grizzly Bears: the damage, then the gain.
    const steps = normalizeEvents([
      hit(ARCHANGEL_OF_WRATH, { Object: GRIZZLY_BEARS }, 2, false),
      gain(ARCHANGEL_OF_WRATH, 0, 2, 22),
    ]);

    expect(steps).toHaveLength(1);
    expect(hitSourcesIn(steps[0])).toEqual([ARCHANGEL_OF_WRATH]);
    expect(gainsIn(steps)).toEqual([{ stepIndex: 0, amount: 2, source: ARCHANGEL_OF_WRATH, player: 0 }]);
  });

  it("B8: a fighting lifelinker's gain follows its own hit, and names the creature, not the spell", () => {
    // Prey Upon: "Target creature you control fights target creature you don't control."
    // Vampire Nighthawk (2/3 flying, deathtouch, lifelink) fights Grizzly Bears (2/2). Both have
    // power 2, so `effects/fight.rs` submits both portions in one batch, the source's first
    // (`portions`: source -> target, then target -> source). The gain names the Nighthawk, whose
    // damage caused it, and follows the Nighthawk's hit; the Bears' return hit has no gain.
    const steps = normalizeEvents([
      hit(VAMPIRE_NIGHTHAWK, { Object: GRIZZLY_BEARS }, 2, false),
      hit(GRIZZLY_BEARS, { Object: VAMPIRE_NIGHTHAWK }, 2, false),
      gain(VAMPIRE_NIGHTHAWK, 0, 2, 22),
    ]);

    // The two halves of the exchange are one step, with the gain; split halves would be two.
    expect(steps).toHaveLength(1);
    expect(hitSourcesIn(steps[0])).toEqual([VAMPIRE_NIGHTHAWK, GRIZZLY_BEARS]);
    expect(gainsIn(steps)).toEqual([{ stepIndex: 0, amount: 2, source: VAMPIRE_NIGHTHAWK, player: 0 }]);

    // The gain lands with the Nighthawk's hit, not with the Bears' return hit.
    const landing = presentGain(steps[0], VAMPIRE_NIGHTHAWK);
    landing.land(GRIZZLY_BEARS);
    expect(landing.paint).not.toHaveBeenCalled();
    landing.land(VAMPIRE_NIGHTHAWK);
    expect(landing.paint).toHaveBeenCalledTimes(1);
  });

  it("B10: a gain resumed after a replacement choice, without its hit, is shown once", () => {
    // Boon Reflection and Heron of Hope do not commute, so Child of Night's gain parked on a
    // choice; the action that answers it reports the gain and the aggregate, not the hit.
    const steps = normalizeEvents([
      gain(CHILD_OF_NIGHT, 0, 5, 25),
      aggregate(1, [[CHILD_OF_NIGHT, 2]]),
    ]);

    expect(gainsIn(steps)).toEqual([{ stepIndex: 0, amount: 5, source: CHILD_OF_NIGHT, player: 0 }]);
  });

  it("B11: a noncombat gain resumed after a replacement choice, without its hit, is shown once", () => {
    const steps = normalizeEvents([gain(ARCHANGEL_OF_WRATH, 0, 5, 23)]);

    expect(gainsIn(steps)).toEqual([{ stepIndex: 0, amount: 5, source: ARCHANGEL_OF_WRATH, player: 0 }]);
  });
});

describe("two lifelinkers on different seats, blocked in separate exchanges (CR 120.3f)", () => {
  // Seat 0 attacks seat 1 with Child of Night (2/1 lifelink) and Grizzly Bears (2/2). Seat 1
  // blocks Child with an earlier-created Grizzly Bears (id 29) and the attacking Bears (id 30)
  // with Daybreak Chaplain (1/3 lifelink). Combat damage is applied in batch order: attackers'
  // assignments first, then blockers' (`collect_damage_assignments`), then the batch is sorted
  // by the APNAP rank of each hit's affected seat (`order_batch_by_affected_seat`), so the hits
  // on seat 0's creatures (the blockers' hits) come first. Gains are staged in the order the
  // legs fold (`fold_combat_leg_amount` pushes `lifelink_by_source`; `planned_gain_queue` keeps
  // that order for gains with no replacement prompt) and applied together by
  // `drain_combat_lifelink` after every hit: the Chaplain's leg folds before Child's, so the
  // Chaplain's gain (seat 1, 20 -> 21) is reported before Child's gain (seat 0, 20 -> 22).
  const BEARS_BLOCKING_CHILD = 29;
  const events = (): GameEvent[] => [
    hit(BEARS_BLOCKING_CHILD, { Object: CHILD_OF_NIGHT }, 2, true),
    hit(DAYBREAK_CHAPLAIN, { Object: GRIZZLY_BEARS }, 1, true),
    hit(CHILD_OF_NIGHT, { Object: BEARS_BLOCKING_CHILD }, 2, true),
    hit(GRIZZLY_BEARS, { Object: DAYBREAK_CHAPLAIN }, 2, true),
    gain(DAYBREAK_CHAPLAIN, 1, 1, 21),
    gain(CHILD_OF_NIGHT, 0, 2, 22),
  ];
  const withSides = (seats: number[], sides: number[][]): GameState =>
    gameStateFactory.withPlayers(...seats).build({
      derived: { shared_life: sides.map((members) => ({ members, current: 20, starting: 20 })) },
    });

  it.each([
    ["two seats, no shared pool", [0, 1], []],
    ["four seats, Two-Headed Giant sides that do not join seats 0 and 1", [0, 1, 2, 3], [[0, 2], [1, 3]]],
    ["four seats, free-for-all", [0, 1, 2, 3], []],
  ])("%s: each gain lands with its own source's hit, in its own step", (_name, seats, sides) => {
    const steps = normalizeEvents(events(), { preEventState: withSides(seats, sides) });

    // Reach-guard: the two reciprocal exchanges are two steps, each holding both halves.
    expect(steps).toHaveLength(2);
    expect(hitSourcesIn(steps[0])).toEqual([BEARS_BLOCKING_CHILD, CHILD_OF_NIGHT]);
    expect(hitSourcesIn(steps[1])).toEqual([DAYBREAK_CHAPLAIN, GRIZZLY_BEARS]);
    expect(gainsIn(steps).map(({ stepIndex, amount, source, player }) => [stepIndex, amount, source, player])).toEqual([
      [0, 2, CHILD_OF_NIGHT, 0],
      [1, 1, DAYBREAK_CHAPLAIN, 1],
    ]);

    // Landing: each gain waits for its own source's hit, not for the other half of the exchange.
    const child = presentGain(steps[0], CHILD_OF_NIGHT);
    child.land(BEARS_BLOCKING_CHILD);
    expect(child.paint).not.toHaveBeenCalled();
    child.land(CHILD_OF_NIGHT);
    expect(child.paint).toHaveBeenCalledTimes(1);
    const chaplain = presentGain(steps[1], DAYBREAK_CHAPLAIN);
    chaplain.land(GRIZZLY_BEARS);
    expect(chaplain.paint).not.toHaveBeenCalled();
    chaplain.land(DAYBREAK_CHAPLAIN);
    expect(chaplain.paint).toHaveBeenCalledTimes(1);

    // Each seat's readings are presented in the order the engine reported them.
    for (const seat of [0, 1]) {
      const orders = readingsInOrder(steps).filter((reading) => reading.seat === seat).map(({ order }) => order);
      expect(orders).toEqual([...orders].sort((a, b) => a - b));
    }
  });

  it.each([
    ["two seats sharing one pool", [0, 1], [[0, 1]]],
    ["four seats, Two-Headed Giant with seats 0 and 1 on one side", [0, 1, 2, 3], [[0, 1], [2, 3]]],
  ])("%s: the shared total is still shown in report order", (_name, seats, sides) => {
    const steps = normalizeEvents(events(), { preEventState: withSides(seats, sides) });

    // The Chaplain's gain (reported first) and Child's gain (20 -> 22 on the same total) are
    // both shown with the later exchange, Chaplain's reading first.
    expect(steps).toHaveLength(2);
    expect(gainsIn(steps).map(({ stepIndex, source }) => [stepIndex, source])).toEqual([
      [1, DAYBREAK_CHAPLAIN],
      [1, CHILD_OF_NIGHT],
    ]);
    const orders = readingsInOrder(steps).map(({ order }) => order);
    expect(orders).toEqual([...orders].sort((a, b) => a - b));
    expect(readingsInOrder(steps).map(({ total }) => total)).toEqual([21, 22]);
  });

  it.each([
    ["two seats sharing one pool", [0, 1], [[0, 1]]],
    ["four seats, Two-Headed Giant with seats 0 and 1 on one side", [0, 1, 2, 3], [[0, 1], [2, 3]]],
  ])("%s: a held gain goes ahead of a later-reported change in the step it moves to", (_name, seats, sides) => {
    // Seat 1 then pays 1 life (an unnamed `LifeChanged`, reported after both gains, 22 -> 21 on
    // the shared total). It merges into the open later exchange, so that step already holds a
    // reading reported after Child's gain when the gain is moved there.
    const later: GameEvent = { type: "LifeChanged", data: { player_id: 1, amount: -1, new_total: { total: 21 } } };
    const steps = normalizeEvents([...events(), later], { preEventState: withSides(seats, sides) });

    // Reach-guard: the later change is in the step the gain moves to, after the Chaplain's gain.
    expect(steps).toHaveLength(2);
    expect(steps[1].effects.map(({ sourceEventOrder }) => sourceEventOrder).filter((order) => order !== undefined)).toContain(6);
    // Report order 4 (Chaplain's gain), 5 (Child's gain), 6 (the later change). Appending the
    // gain instead of placing it ahead of the later change would show 4, 6, 5.
    expect(readingsInOrder(steps)).toEqual([
      { seat: 1, order: 4, total: 21 },
      { seat: 0, order: 5, total: 22 },
      { seat: 1, order: 6, total: 21 },
    ]);
  });

  it("with no snapshot the pools are unknown, so another seat's gain is still held in report order", () => {
    const steps = normalizeEvents(events());

    expect(gainsIn(steps).map(({ stepIndex, source }) => [stepIndex, source])).toEqual([
      [1, DAYBREAK_CHAPLAIN],
      [1, CHILD_OF_NIGHT],
    ]);
  });
});
