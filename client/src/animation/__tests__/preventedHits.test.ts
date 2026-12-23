import { describe, expect, it } from "vitest";

import type { GameEvent, TargetRef } from "../../adapter/types.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../test/factories/gameStateFactory.ts";
import { COMBAT_STRIKE_BANDS } from "../combatStrike.ts";
import { normalizeEvents } from "../eventNormalizer.ts";

const ME: TargetRef = { Player: 0 };

const prevented = (target: TargetRef, hits: [number, number][], is_combat = true): GameEvent => ({
  type: "DamagePrevented",
  data: {
    source_id: 99,
    target,
    amount: hits.reduce((total, [, amount]) => total + amount, 0),
    hits: hits.map(([source_id, amount]) => ({ source_id, amount })),
    is_combat,
  },
});
const dealt = (source_id: number, target: TargetRef, amount: number, is_combat = true): GameEvent => ({
  type: "DamageDealt",
  data: { source_id, target, amount, is_combat },
});

/** Each step's hits as [source, dealt, prevented]. */
const hitsOf = (events: GameEvent[]) =>
  normalizeEvents(events).map(({ effects }) =>
    effects.flatMap(({ event, prevented: stopped }) =>
      event.type === "DamageDealt" ? [[event.data.source_id, event.data.amount, stopped]] : []));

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

  it("swing once in each damage step of a double striker", () => {
    const pass: GameEvent = { type: "PriorityPassed", data: { player_id: 0 } };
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

  it("stay one shield when the host names no hits", () => {
    const bare: GameEvent = { type: "DamagePrevented", data: { source_id: 1, target: ME, amount: 3 } };
    expect(normalizeEvents([bare])[0].effects[0].event).toBe(bare);
  });
});
