import { describe, expect, it } from "vitest";

import type { GameEvent, GameObject, GameState, TargetRef } from "../../adapter/types";
import {
  gameObjectFactory,
  buildObjectMap,
} from "../../test/factories/gameObjectFactory";
import { buildGameState } from "../../test/factories/gameStateFactory";
import {
  COMBAT_STRIKE_BANDS,
  FIXED_SLAM,
  combatStrikeDurationBonusMs,
  combatStrikeBandForEvent,
  combatStrikeBandForPower,
  type CombatStrikeBand,
} from "../combatStrike";
import { compileStepsToBeats } from "../compileStepsToBeats";
import { normalizeEvents } from "../eventNormalizer";
import {
  CARD_SLAM_FLIGHT_MS,
  CARD_SLAM_TOTAL_MS,
  EVENT_DURATIONS,
  impactDelayMsForAnimationEvent,
  lifeChangeImpactDelayMs,
} from "../types";

const ATTACKER = 1;
const DEFENDER = 2;
const PLAYER = 1;

function creature(id: number, power: number | null): GameObject {
  return gameObjectFactory
    .withId(id)
    .named(`Imaginary Strike Body ${id}`)
    .creature(2, 2)
    .onBattlefield()
    .withPower(power)
    .build();
}

function preState(attackerPower: number | null, defenderPower = 1): GameState {
  return buildGameState({
    objects: buildObjectMap(creature(ATTACKER, attackerPower), creature(DEFENDER, defenderPower)),
  });
}

function combatHit(sourceId: number, target: TargetRef, isCombat = true): GameEvent {
  return { type: "DamageDealt", data: { source_id: sourceId, target, amount: 2, is_combat: isCombat } };
}

/** The life loss that `sourceId`'s damage causes (CR 120.3a), reported before it. */
function lifeLoss(sourceId: number, amount = -2, newTotal = 18): GameEvent {
  return {
    type: "LifeChanged",
    data: { player_id: PLAYER, amount, new_total: { total: newTotal }, damage_source: sourceId },
  };
}

/** The gain seat 0 gets from `sourceId`'s lifelink damage (CR 120.3f), named for that source. */
function namedGain(sourceId: number, amount = 2, newTotal = 22): GameEvent {
  return { type: "LifeChanged", data: { player_id: 0, amount, new_total: { total: newTotal }, damage_source: sourceId } };
}

function durationFor(band: CombatStrikeBand): number {
  return EVENT_DURATIONS.DamageDealt + band.flightMs + band.returnMs - CARD_SLAM_TOTAL_MS;
}

describe("combat strike bands", () => {
  it.each<[number | null, CombatStrikeBand]>([
    [null, COMBAT_STRIKE_BANDS.medium],
    [0, COMBAT_STRIKE_BANDS.light],
    [1, COMBAT_STRIKE_BANDS.light],
    [2, COMBAT_STRIKE_BANDS.medium],
    [3, COMBAT_STRIKE_BANDS.medium],
    [4, COMBAT_STRIKE_BANDS.heavy],
    [7, COMBAT_STRIKE_BANDS.heavy],
    [8, COMBAT_STRIKE_BANDS.colossal],
    [20, COMBAT_STRIKE_BANDS.colossal],
  ])("power %s selects its band", (power, expected) => {
    expect(combatStrikeBandForPower(power)).toEqual(expected);
  });

  it("keeps the unbanded slam's fixed impact and 500 ms total", () => {
    expect(FIXED_SLAM.flightMs).toBe(CARD_SLAM_FLIGHT_MS);
    expect(FIXED_SLAM.flightMs + FIXED_SLAM.returnMs).toBe(500);
  });

  it("is only for combat DamageDealt with a pre-event state", () => {
    const state = preState(8);
    expect(combatStrikeBandForEvent(combatHit(ATTACKER, { Player: PLAYER }), state))
      .toEqual(COMBAT_STRIKE_BANDS.colossal);
    expect(combatStrikeBandForEvent(combatHit(ATTACKER, { Player: PLAYER }, false), state)).toBeNull();
    expect(combatStrikeBandForEvent(combatHit(ATTACKER, { Player: PLAYER }), null)).toBeNull();
    // A source the pre-event state does not know (or one with no power) is the
    // 2-3 band, not today's fixed 200.
    expect(combatStrikeBandForEvent(combatHit(99, { Player: PLAYER }), state))
      .toEqual(COMBAT_STRIKE_BANDS.medium);
    expect(
      combatStrikeBandForEvent(
        { type: "GroupedDamageFlurry", data: { player_id: PLAYER, source_ids: [ATTACKER], total_damage: 2, hit_count: 1, damaging_hit_count: 1 } },
        state,
      ),
    ).toBeNull();
  });
});

describe("normalizeEvents combat strike timing", () => {
  it.each<[number, CombatStrikeBand]>([
    [1, COMBAT_STRIKE_BANDS.light],
    [3, COMBAT_STRIKE_BANDS.medium],
    [5, COMBAT_STRIKE_BANDS.heavy],
    [9, COMBAT_STRIKE_BANDS.colossal],
  ])("power %s carries its band, duration and impact", (power, band) => {
    const steps = normalizeEvents([combatHit(ATTACKER, { Player: PLAYER })], {
      preEventState: preState(power),
    });

    expect(steps).toHaveLength(1);
    const effect = steps[0].effects[0];
    expect(effect.strikeBand).toEqual(band);
    expect(effect.duration).toBe(durationFor(band));
    expect(steps[0].duration).toBe(durationFor(band));
    expect(effect.duration - EVENT_DURATIONS.DamageDealt).toBe(
      band.flightMs + band.returnMs - CARD_SLAM_TOTAL_MS,
    );
    expect(impactDelayMsForAnimationEvent(effect.event, null, effect.strikeBand)).toBe(band.flightMs);
    expect(compileStepsToBeats(steps)[0].impactAtMs).toBe(band.flightMs);
  });

  it("keeps a step longer than its impact when combat pacing is shortened", () => {
    const band = COMBAT_STRIKE_BANDS.colossal;
    const [step] = normalizeEvents([combatHit(ATTACKER, { Player: PLAYER })], {
      preEventState: preState(8),
      pacingMultipliers: { effects: 1, combat: 0.25, banners: 1 },
    });

    expect(step.duration).toBe(
      Math.round(EVENT_DURATIONS.DamageDealt * 0.25) + combatStrikeDurationBonusMs(band),
    );
    expect(step.duration).toBeGreaterThan(band.flightMs);
  });

  it.each([0, 0.1, 0.25, 1, 2])("ends no strike step before its impact at combat pacing %s", (combat) => {
    for (const power of [1, 3, 5, 9]) {
      const [step] = normalizeEvents([combatHit(ATTACKER, { Object: DEFENDER })], {
        preEventState: preState(power),
        pacingMultipliers: { effects: 1, combat, banners: 1 },
      });

      expect(step.duration).toBeGreaterThan(step.effects[0].strikeBand?.flightMs ?? Infinity);
    }
  });

  function combatState() {
    const state = preState(5, 1);
    state.combat = {
      attackers: [{ object_id: ATTACKER, defending_player: PLAYER, attack_target: { type: "Player", data: PLAYER } }],
      blocker_assignments: { [ATTACKER]: [DEFENDER] },
      blocker_to_attacker: { [DEFENDER]: [ATTACKER] },
      blockers_declared_by: [PLAYER], pending_blocker_declaration_events: [],
      damage_assignments: {}, pending_damage: [], first_strike_done: false,
      damage_step_index: null, regular_damage_done: false,
    };
    return { ...state, combat: state.combat };
  }

  it("keeps report order for reciprocal damage between two attackers", () => {
    const state = combatState();
    state.combat.attackers.push({ object_id: DEFENDER, defending_player: PLAYER, attack_target: { type: "Player", data: PLAYER } });
    state.combat.blocker_assignments = {};
    state.combat.blocker_to_attacker = {};
    const events = [combatHit(DEFENDER, { Object: ATTACKER }), combatHit(ATTACKER, { Object: DEFENDER })];
    const [step] = normalizeEvents(events, { preEventState: state });
    expect(step.effects.map((effect) => effect.event)).toEqual(events);
    expect(step.effects[1].strikeBand).toEqual(COMBAT_STRIKE_BANDS.light);
  });

  it("leads with the declared attacker when the blocker deals damage first", () => {
    const state = combatState();
    const block = combatHit(DEFENDER, { Object: ATTACKER });
    const attack = combatHit(ATTACKER, { Object: DEFENDER });
    const events = [block, attack];
    const [step] = normalizeEvents(events, { preEventState: state });
    expect(step.effects.map((effect) => effect.event)).toEqual([attack, block]);
    expect(events).toEqual([block, attack]);
    for (const hit of step.effects) {
      expect(hit.strikeBand).toEqual(COMBAT_STRIKE_BANDS.heavy);
      expect(hit.duration).toBe(durationFor(COMBAT_STRIKE_BANDS.heavy));
    }
    expect(step.duration).toBe(durationFor(COMBAT_STRIKE_BANDS.heavy));
    expect(compileStepsToBeats([step])[0].impactAtMs).toBe(COMBAT_STRIKE_BANDS.heavy.flightMs);
  });

  it("paired blocker damage keeps the slamming direction's band and duration", () => {
    const steps = normalizeEvents(
      [
        combatHit(ATTACKER, { Object: DEFENDER }),
        combatHit(DEFENDER, { Object: ATTACKER }),
      ],
      { preEventState: preState(4, 1) },
    );

    expect(steps).toHaveLength(1);
    const [first, second] = steps[0].effects;
    expect(steps[0].effects).toHaveLength(2);
    // Only the 4-power attacker slams; the 1-power blocker's return does not
    // shorten the step or move its impact frame.
    expect(first.strikeBand).toEqual(COMBAT_STRIKE_BANDS.heavy);
    expect(second.strikeBand).toEqual(COMBAT_STRIKE_BANDS.heavy);
    expect(second.duration).toBe(first.duration);
    expect(steps[0].duration).toBe(durationFor(COMBAT_STRIKE_BANDS.heavy));
    expect(impactDelayMsForAnimationEvent(first.event, null, first.strikeBand))
      .toBe(COMBAT_STRIKE_BANDS.heavy.flightMs);
    expect(impactDelayMsForAnimationEvent(second.event, null, second.strikeBand))
      .toBe(COMBAT_STRIKE_BANDS.heavy.flightMs);
  });

  it("leaves non-combat damage exactly as today even with a pre-event state", () => {
    const steps = normalizeEvents(
      [combatHit(ATTACKER, { Player: PLAYER }, false)],
      { preEventState: preState(8) },
    );

    expect(steps[0].effects[0].strikeBand).toBeUndefined();
    expect(steps[0].duration).toBe(EVENT_DURATIONS.DamageDealt);
    expect(impactDelayMsForAnimationEvent(steps[0].effects[0].event)).toBe(CARD_SLAM_FLIGHT_MS);
  });

  it("leaves combat damage with no pre-event state exactly as today", () => {
    const steps = normalizeEvents([combatHit(ATTACKER, { Player: PLAYER })]);

    expect(steps[0].effects[0].strikeBand).toBeUndefined();
    expect(steps[0].duration).toBe(EVENT_DURATIONS.DamageDealt);
    expect(compileStepsToBeats(steps)[0].impactAtMs).toBe(CARD_SLAM_FLIGHT_MS);
  });

  it("makes the life change land with the strike it follows", () => {
    const steps = normalizeEvents(
      [lifeLoss(ATTACKER), combatHit(ATTACKER, { Player: PLAYER })],
      { preEventState: preState(8) },
    );

    const effects = steps[0].effects;
    const lifeEffect = effects.find((effect) => effect.event.type === "LifeChanged");
    expect(lifeEffect).toBeDefined();
    expect(lifeChangeImpactDelayMs(lifeEffect!, effects, PLAYER)).toBe(COMBAT_STRIKE_BANDS.colossal.flightMs);
  });

  it("times a hit's loss by its own hit, not the first hit on the seat", () => {
    const first = { event: combatHit(ATTACKER, { Player: PLAYER }), duration: 900, strikeBand: COMBAT_STRIKE_BANDS.colossal };
    const own = { event: combatHit(DEFENDER, { Player: PLAYER }), duration: 900 };
    const loss = { event: lifeLoss(DEFENDER), duration: 300 };

    expect(lifeChangeImpactDelayMs(loss, [first, own, loss], PLAYER)).toBe(CARD_SLAM_FLIGHT_MS);
    expect(COMBAT_STRIKE_BANDS.colossal.flightMs).not.toBe(CARD_SLAM_FLIGHT_MS);
  });

  it("C10: times a lifelink gain by its own source's hits, not by another source's slower strike", () => {
    // Seat 0's two attackers hit seat 1. The heavy one is unrelated to the gain; the
    // lifelinker is the DEFENDER id here, with the fixed slam.
    const heavy = { event: combatHit(ATTACKER, { Player: PLAYER }), duration: 900, strikeBand: COMBAT_STRIKE_BANDS.colossal };
    const lifelinker = { event: combatHit(DEFENDER, { Player: PLAYER }), duration: 900 };
    const named = { event: namedGain(DEFENDER), duration: 300 };
    const unnamed = { event: { type: "LifeChanged", data: { player_id: 0, amount: 2 } } as GameEvent, duration: 300 };

    expect(lifeChangeImpactDelayMs(named, [heavy, lifelinker, named], 0)).toBe(CARD_SLAM_FLIGHT_MS);
    // An unnamed gain keeps today's delay: the latest landing of any damage in the step.
    expect(lifeChangeImpactDelayMs(unnamed, [heavy, lifelinker, unnamed], 0))
      .toBe(COMBAT_STRIKE_BANDS.colossal.flightMs);
    expect(COMBAT_STRIKE_BANDS.colossal.flightMs).not.toBe(CARD_SLAM_FLIGHT_MS);
  });

  it("C10b: a named gain whose source has no hit in the step waits for every hit, not the first hit on its seat", () => {
    // A resumed gain: its source's hits were reported by an earlier action. An unrelated
    // quick hit on the gaining seat must not time the sound; the step's slowest landing does.
    const quickOnSeat = { event: combatHit(DEFENDER, { Player: 0 }), duration: 900 };
    const heavyElsewhere = { event: combatHit(ATTACKER, { Player: PLAYER }), duration: 900, strikeBand: COMBAT_STRIKE_BANDS.colossal };
    const resumed = { event: namedGain(999), duration: 300 };

    expect(lifeChangeImpactDelayMs(resumed, [quickOnSeat, heavyElsewhere, resumed], 0))
      .toBe(COMBAT_STRIKE_BANDS.colossal.flightMs);
    expect(COMBAT_STRIKE_BANDS.colossal.flightMs).not.toBe(CARD_SLAM_FLIGHT_MS);
  });

  it("keeps the flurry's own impact timing (it does not use applyCardSlam)", () => {
    const sources = Array.from({ length: 12 }, (_, index) => index + 1);
    const steps = normalizeEvents(
      sources.flatMap((sourceId) => [lifeLoss(sourceId), combatHit(sourceId, { Player: PLAYER })]),
      { preEventState: preState(8) },
    );

    expect(steps).toHaveLength(1);
    expect(steps[0].effects[0].event.type).toBe("GroupedDamageFlurry");
    expect(steps[0].effects[0].strikeBand).toBeUndefined();
  });
});
