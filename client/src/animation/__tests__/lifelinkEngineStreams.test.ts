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
import { describe, expect, it } from "vitest";

import type { GameEvent } from "../../adapter/types";
import { normalizeEvents } from "../eventNormalizer";
import type { AnimationStep } from "../types";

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
    // Prey Upon: Vampire Nighthawk fights Grizzly Bears. The gain names the Nighthawk, whose
    // damage caused it, and follows the Nighthawk's hit.
    const steps = normalizeEvents([
      hit(VAMPIRE_NIGHTHAWK, { Object: GRIZZLY_BEARS }, 2, false),
      gain(VAMPIRE_NIGHTHAWK, 0, 2, 22),
    ]);

    expect(steps).toHaveLength(1);
    expect(hitSourcesIn(steps[0])).toEqual([VAMPIRE_NIGHTHAWK]);
    expect(gainsIn(steps)).toEqual([{ stepIndex: 0, amount: 2, source: VAMPIRE_NIGHTHAWK, player: 0 }]);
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
