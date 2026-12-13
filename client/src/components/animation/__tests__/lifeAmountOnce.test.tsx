import { cleanup, render, screen } from "@testing-library/react";
import { act } from "react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent } from "../../../adapter/types.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { director } from "../../../animation/director.ts";
import { HIT_LANDING_TIMEOUT_MS } from "../../../animation/stepLandings.ts";
import type { AnimationStep } from "../../../animation/types.ts";
import {
  CARD_SLAM_FLIGHT_MS,
  defaultPacingMultipliers,
  GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS,
} from "../../../animation/types.ts";
import { currentSnapshot } from "../../../hooks/useGameDispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameState, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { LifeTotal } from "../../controls/LifeTotal.tsx";
import { AnimationOverlay } from "../AnimationOverlay.tsx";
import { cancelCardSlams } from "../CardSlamAnimation.tsx";
import type { CardVfxSpec } from "../cardVfx/cardVfxSpecs.ts";
import type { CardVfxLayerHandle } from "../cardVfx/CardVfxLayer.tsx";

vi.mock("../ParticleCanvas.tsx", () => ({ ParticleCanvas: () => null }));

const layer = vi.hoisted(() => ({
  supported: false,
  present: vi.fn<(spec: CardVfxSpec, classic: () => void, onImpact?: () => void) => void>(),
}));
vi.mock("../cardVfx/CardVfxLayer.tsx", async () => {
  // The mock factory is hoisted before imports; React must load inside it.
  const { forwardRef, useImperativeHandle } = await import("react");
  return {
    cardVfxSupported: () => layer.supported,
    CardVfxLayer: forwardRef<CardVfxLayerHandle>((_props, ref) => {
      useImperativeHandle(ref, () => ({ present: layer.present }));
      return null;
    }),
  };
});

const motionPreference = vi.hoisted(() => ({ reduced: false }));
vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => motionPreference.reduced,
}));

const containerRef = { current: null } as RefObject<HTMLDivElement | null>;

// Components read reduced motion through framer-motion (mocked above) or the
// media query; both answer from `motionPreference`.
const originalMatchMedia = window.matchMedia;
beforeEach(() => {
  window.matchMedia = ((query: string) => ({
    matches: query.includes("prefers-reduced-motion: reduce") && motionPreference.reduced,
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia;
});
afterEach(() => {
  window.matchMedia = originalMatchMedia;
});

const gain: GameEvent[] = [{ type: "LifeChanged", data: { player_id: 1, amount: 3, new_total: { total: 23 } } }];
const hit: GameEvent[] = [
  { type: "LifeChanged", data: { player_id: 1, amount: -3, new_total: { total: 17 }, damage_source: 11 } },
  { type: "DamageDealt", data: { source_id: 11, target: { Player: 1 }, amount: 3, is_combat: true } },
];

/** Every painted copy of `amount`: floating numbers, and readout pops. */
function painted(amount: string) {
  return {
    floats: screen.queryAllByText(amount).length,
    pops: document.querySelectorAll(`[data-pop="${amount}"]`).length,
  };
}

function play(
  events: GameEvent[],
  readoutOnHud: boolean,
  panelOpen = false,
  advanceMs = CARD_SLAM_FLIGHT_MS + 20,
  seat = 1,
  pacing = defaultPacingMultipliers(),
) {
  render(
    <>
      <AnimationOverlay containerRef={containerRef} />
      {/* A second readout of the seat outside its HUD, as the sandbox
          life-correction panel mounts. */}
      {panelOpen ? <LifeTotal playerId={1} hideLabel /> : null}
      {readoutOnHud ? (
        <div data-player-hud={seat}>
          <LifeTotal playerId={seat} hideLabel pop />
        </div>
      ) : (
        // An opponent tab: the seat's HUD with its own number and no readout.
        <button type="button" data-player-hud={seat}>20</button>
      )}
    </>,
  );
  act(() => {
    useAnimationStore.getState().enqueueSteps(normalizeEvents(events, { pacingMultipliers: pacing }), 1);
  });
  act(() => {
    vi.advanceTimersByTime(advanceMs);
  });
}

describe("a life change paints its amount once", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    currentSnapshot.clear();
    useGameStore.setState({ gameState: buildGameState(), engineCommitEpoch: 1 });
  });

  afterEach(() => {
    cleanup();
    useAnimationStore.getState().clearQueue();
    motionPreference.reduced = false;
    useGameStore.getState().reset();
    currentSnapshot.clear();
    vi.clearAllTimers();
    vi.useRealTimers();
  });

  for (const vfxQuality of ["full", "minimal"] as const) {
    describe(`${vfxQuality} effects`, () => {
      beforeEach(() => {
        usePreferencesStore.setState({ vfxQuality, animationSpeedMultiplier: 1 });
      });

      it("a gain shows only the readout's pop", () => {
        play(gain, true);
        expect(painted("+3")).toEqual({ floats: 0, pops: 1 });
      });

      it("damage to a player shows only the readout's pop", () => {
        play(hit, true);
        expect(painted("-3")).toEqual({ floats: 0, pops: 1 });
      });

      it("a seat with no readout keeps its floating number for a gain", () => {
        play(gain, false);
        expect(painted("+3")).toEqual({ floats: 1, pops: 0 });
      });

      it("a seat with no readout keeps its floating number for damage", () => {
        play(hit, false);
        expect(painted("-3")).toEqual({ floats: 1, pops: 0 });
      });

      // The engine also reports a zero-valued LifeChanged (CR 119.9: gaining 0
      // life is no life-gain event).
      it("a zero change ahead of a gain does not swallow the gain", () => {
        play([{ type: "LifeChanged", data: { player_id: 1, amount: 0, new_total: { total: 20 } } }, ...gain], true);
        expect(painted("+3")).toEqual({ floats: 0, pops: 1 });
      });

      it("a second readout outside the HUD adds no pop beside the HUD's", () => {
        play(gain, true, true);
        expect(painted("+3")).toEqual({ floats: 0, pops: 1 });
      });

      it("a second readout outside the HUD adds no pop beside a floating number", () => {
        play(gain, false, true);
        expect(painted("+3")).toEqual({ floats: 1, pops: 0 });
      });

      it("reduced motion keeps the floating number and no pop", () => {
        motionPreference.reduced = true;
        play(gain, true);
        expect(painted("+3")).toEqual({ floats: 1, pops: 0 });
      });
    });
  }
});

// The engine reports each source's life loss just before its damage; the order
// is pinned by `life_loss_precedes_combat_damage_event.rs`.
/** The loss `source`'s damage causes (CR 120.3a). */
const lose = (amount: number, newTotal: number, source: number): GameEvent => ({
  type: "LifeChanged",
  data: { player_id: 1, amount: -amount, new_total: { total: newTotal }, damage_source: source },
});
/** A change that is no hit's: a gain, or a loss nothing's damage causes. */
const change = (amount: number, newTotal: number): GameEvent =>
  ({ type: "LifeChanged", data: { player_id: 1, amount, new_total: { total: newTotal } } });
const strikeFrom = (source: number, amount: number): GameEvent =>
  ({ type: "DamageDealt", data: { source_id: source, target: { Player: 1 }, amount, is_combat: true } });

/** Flying Men (1/1) and Wind Drake (2/2), both unblocked. */
const unequalHits: GameEvent[] = [lose(1, 19, 11), strikeFrom(11, 1), lose(2, 17, 12), strikeFrom(12, 2)];

/** Eleven Warrior tokens and Glistener Elf: 12 damage, 11 life lost, 1 poison. */
const flurry: GameEvent[] = [
  ...Array.from({ length: 11 }, (_, i) => [lose(1, 19 - i, 20 + i), strikeFrom(20 + i, 1)]).flat(),
  { type: "PlayerCounterChanged", data: { player: 1, counter_kind: "Poison", delta: 1 } },
  strikeFrom(31, 1),
  {
    type: "CombatDamageDealtToPlayer",
    data: {
      player_id: 1,
      source_amounts: Array.from({ length: 12 }, (_, i): [number, number] => [20 + i, 1]),
      total_damage: 12,
    },
  },
];

/** Eleven Warriors and Bilious Skulldweller (toxic 1) attacking beside a
 *  Vorinclex, Monstrous Raider that stays home: 12 life lost, 2 poison. The
 *  replacement (CR 614.1a) lands between the last hit's life loss and its
 *  damage. */
const replacedFlurry: GameEvent[] = [
  ...flurry.slice(0, 22),
  lose(1, 8, 31),
  { type: "ReplacementApplied", data: { source_id: 99, event_type: "AddCounter" } },
  { type: "PlayerCounterChanged", data: { player: 1, counter_kind: "Poison", delta: 2 } },
  ...flurry.slice(23),
];

/** A lifelink-style exchange on one seat: damage to itself, then the same gain
 *  (CR 120.3a, CR 120.3f). The order is pinned by
 *  `life_loss_precedes_combat_damage_event.rs`. */
const selfDamageThenGain = (amount: number): GameEvent[] => [
  lose(amount, 20 - amount, 11),
  { type: "DamageDealt", data: { source_id: 11, target: { Player: 1 }, amount, is_combat: false } },
  { type: "LifeChanged", data: { player_id: 1, amount, new_total: { total: 20 } } },
];

/** A noncombat hit on seat 1. */
const burnFrom = (source: number, amount: number): GameEvent =>
  ({ type: "DamageDealt", data: { source_id: source, target: { Player: 1 }, amount, is_combat: false } });

/** A kicked Archangel of Wrath aimed at its controller while an opponent has Tainted Remedy:
 *  the lifelink gain becomes a second loss of the same size on the same seat (CR 614.1a),
 *  which is no hit's. */
const remedied: GameEvent[] = [
  lose(2, 18, 11),
  burnFrom(11, 2),
  { type: "ReplacementApplied", data: { source_id: 99, event_type: "GainLife" } },
  change(-2, 16),
];

/** Orcish Artillery aimed at its controller: 2 damage, then 3, from one source. */
const artillery: GameEvent[] = [lose(2, 18, 11), burnFrom(11, 2), lose(3, 15, 11), burnFrom(11, 3)];

/** A combat aggregate (CR 510.2) on seat 1: one entry per source that hit it.
 *  The batch's lifelink results are reported ahead of it. */
const aggregate = (amounts: [number, number][]): GameEvent => ({
  type: "CombatDamageDealtToPlayer",
  data: {
    player_id: 1,
    source_amounts: amounts,
    total_damage: amounts.reduce((sum, [, amount]) => sum + amount, 0),
  },
});

/** Twelve Warrior tokens hit seat 1, and its own lifelink blocker of another attacker gains it 3. */
const flurryThenGain: GameEvent[] = [
  ...Array.from({ length: 12 }, (_, i) => [lose(1, 19 - i, 20 + i), strikeFrom(20 + i, 1)]).flat(),
  change(3, 11),
  aggregate(Array.from({ length: 12 }, (_, i): [number, number] => [20 + i, 1])),
];

/** A change on seat 0, the attacking seat, that is no hit's. */
const attackerChange = (amount: number, newTotal: number): GameEvent =>
  ({ type: "LifeChanged", data: { player_id: 0, amount, new_total: { total: newTotal } } });

/** Child of Night (2/1, lifelink) attacks seat 1 unblocked. */
const childOfNight: GameEvent[] = [lose(2, 18, 11), strikeFrom(11, 2), attackerChange(2, 22)];

/** Child of Night blocked by a 1/1: damage both ways, then its controller's gain. */
const blockedChildOfNight: GameEvent[] = [
  { type: "DamageDealt", data: { source_id: 11, target: { Object: 12 }, amount: 2, is_combat: true } },
  { type: "DamageDealt", data: { source_id: 12, target: { Object: 11 }, amount: 1, is_combat: true } },
  attackerChange(2, 22),
];

/** A lifelink gain (CR 120.3f) for seat 0, named for the source whose damage caused it. */
const lifelinkGain = (amount: number, newTotal: number, source: number): GameEvent =>
  ({ type: "LifeChanged", data: { player_id: 0, amount, new_total: { total: newTotal }, damage_source: source } });

/** Child of Night ("Lifelink", source 11), declared first, and Flying Men ("Flying", source 12)
 *  attack seat 1 unblocked. The engine reports the lifelink gain after both hits. */
const childAndFlyingMen = (gain: GameEvent): GameEvent[] => [
  lose(2, 18, 11), strikeFrom(11, 2), lose(1, 17, 12), strikeFrom(12, 1), gain,
];

/** Child of Night, named, blocked by a 1/1: damage both ways, then its controller's gain. */
const namedBlockedChildOfNight: GameEvent[] = [
  ...blockedChildOfNight.slice(0, 2),
  lifelinkGain(2, 22, 11),
];

/** Child of Night and eleven Warriors attack a Tainted Remedy controller: the
 *  lifelink gain becomes the attacker's loss (CR 614.1a). */
const remediedAttackFlurry: GameEvent[] = [
  lose(2, 18, 20),
  strikeFrom(20, 2),
  ...Array.from({ length: 11 }, (_, i) => [lose(1, 17 - i, 21 + i), strikeFrom(21 + i, 1)]).flat(),
  { type: "ReplacementApplied", data: { source_id: 99, event_type: "GainLife" } },
  attackerChange(-2, 18),
  aggregate(Array.from({ length: 12 }, (_, i): [number, number] => [20 + i, i === 0 ? 2 : 1])),
];

/** Plays `events` to the end, recording when each painted amount first appeared
 *  and what the seat had landed on at that moment. */
function record(events: GameEvent[], amounts: string[], readoutOnHud = true, seat = 1) {
  const steps = normalizeEvents(events);
  let landedAt: number | undefined;
  const seen = new Map<Element, { amount: string; at: number; total: number | undefined }>();
  play(events, readoutOnHud, false, 0, seat);
  const end = steps.reduce((sum, step) => sum + step.duration, 0) + 200;
  for (let at = 0; at <= end; at += 10) {
    const total = useAnimationStore.getState().displayedLife?.totals.get(seat)?.total;
    if (total !== undefined) landedAt ??= at;
    for (const amount of amounts) {
      for (const node of [...screen.queryAllByText(amount), ...document.querySelectorAll(`[data-pop="${amount}"]`)]) {
        if (!seen.has(node)) seen.set(node, { amount, at, total });
      }
    }
    act(() => {
      vi.advanceTimersByTime(10);
    });
  }
  return { steps, paints: [...seen.values()], landedAt };
}

describe("each hit paints its own amount at its own impact", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    currentSnapshot.clear();
    useGameStore.setState({ gameState: buildGameState(), engineCommitEpoch: 1 });
  });

  afterEach(() => {
    cleanup();
    useAnimationStore.getState().clearQueue();
    motionPreference.reduced = false;
    useGameStore.getState().reset();
    currentSnapshot.clear();
    vi.clearAllTimers();
    vi.useRealTimers();
  });

  for (const vfxQuality of ["full", "minimal"] as const) {
    describe(`${vfxQuality} effects`, () => {
      beforeEach(() => {
        usePreferencesStore.setState({ vfxQuality, animationSpeedMultiplier: 1 });
      });

      it("two unequal hits show -1 then -2, once each, landing 19 then 17", () => {
        const { steps, paints, landedAt } = record(unequalHits, ["-1", "-2"]);
        expect(paints.map(({ amount }) => amount)).toEqual(["-1", "-2"]);
        const [first, second] = paints;
        expect(first.at).toBe(landedAt);
        expect(first.at).toBeLessThan(steps[0].duration);
        expect(first.total).toBe(19);
        expect(second.at).toBeGreaterThanOrEqual(steps[0].duration);
        expect(second.at).toBeLessThan(steps[0].duration + steps[1].duration);
        expect(second.total).toBe(17);
      });

      it("a grouped flurry shows its damage once, not the smaller life loss", () => {
        const { paints } = record(flurry, ["-11", "-12"]);
        expect(paints.map(({ amount }) => amount)).toEqual(["-12"]);
        expect(useAnimationStore.getState().displayedLife?.totals.get(1)?.total).toBe(9);
      });

      it("a grouped flurry lands a loss that a replaced result separates from its hit", () => {
        const { paints } = record(replacedFlurry, ["-1", "-12"]);
        expect(paints.map(({ amount }) => amount)).toEqual(["-12"]);
        // The seat lands on 8 on the flurry's impact, with its number.
        expect(paints[0].at).toBeGreaterThanOrEqual(GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS);
        expect(paints[0].total).toBe(8);
        expect(useAnimationStore.getState().displayedLife?.totals.get(1)?.total).toBe(8);
      });

      for (const readoutOnHud of [true, false]) {
        for (const reduced of [false, true]) {
          it(`a gain turned into a loss paints its own -2 beside the hit's, ${readoutOnHud ? "with" : "without"} a readout, ${reduced ? "reduced" : "full"} motion`, () => {
            motionPreference.reduced = reduced;
            const { paints } = record(remedied, ["-2"], readoutOnHud);
            expect(paints.map(({ amount }) => amount)).toEqual(["-2", "-2"]);
            expect(useAnimationStore.getState().displayedLife?.totals.get(1)?.total).toBe(16);
          });
        }
      }

      it("a hit with no loss of its own does not stand for an equal loss beside it", () => {
        const { paints } = record([burnFrom(11, 2), change(-2, 18)], ["-2"]);
        expect(paints.map(({ amount }) => amount)).toEqual(["-2", "-2"]);
      });

      it("two hits of one source show -2 then -3, once each, landing 18 then 15", () => {
        const { paints } = record(artillery, ["-2", "-3"]);
        expect(paints.map(({ amount }) => amount)).toEqual(["-2", "-3"]);
        expect(paints.map(({ total }) => total)).toEqual([18, 15]);
      });

      it("a gain collected into a flurry is not netted against the hits' loss", () => {
        const { paints } = record(flurryThenGain, ["-12", "+3", "-9"]);
        expect(paints.map(({ amount }) => amount).sort()).toEqual(["+3", "-12"]);
        expect(useAnimationStore.getState().displayedLife?.totals.get(1)?.total).toBe(11);
      });

      // Seat 0 gains or loses beside damage to another seat or to creatures.
      for (const [name, events, amount, total, impact] of [
        ["Child of Night's gain", childOfNight, "+2", 22, CARD_SLAM_FLIGHT_MS],
        ["a blocked Child of Night's gain", blockedChildOfNight, "+2", 22, CARD_SLAM_FLIGHT_MS],
        ["a remedied lifelink loss in a flurry", remediedAttackFlurry, "-2", 18, GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS],
      ] as const) {
        for (const readoutOnHud of [true, false]) {
          for (const reduced of [false, true]) {
            it(`${name} waits for the damage, ${readoutOnHud ? "with" : "without"} a readout, ${reduced ? "reduced" : "full"} motion`, () => {
              motionPreference.reduced = reduced;
              const { paints, landedAt } = record([...events], [amount], readoutOnHud, 0);
              expect(paints.map((paint) => paint.amount)).toEqual([amount]);
              // Reduced motion owns a still cue at the hit's impact; a flurry
              // owns its burst. With no source card mounted, full motion lands
              // no later than the slam's contact would.
              const owned = impact === GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS || reduced;
              expect(paints[0].at).toBeGreaterThanOrEqual(owned ? impact : 0);
              expect(paints[0].at).toBeLessThan(impact + 40);
              expect(paints[0].total).toBe(total);
              expect(landedAt).toBe(paints[0].at);
            });
          }
        }
      }

      // The gain is its lifelink source's: it paints at that source's own impact, never at a later
      // hit's. Flying Men's hit is the second step.
      for (const [name, events, amount] of [
        ["a named Child of Night's gain beside Flying Men's hit", childAndFlyingMen(lifelinkGain(2, 22, 11)), "+2"],
        ["a named blocked Child of Night's gain", namedBlockedChildOfNight, "+2"],
      ] as const) {
        for (const readoutOnHud of [true, false]) {
          for (const reduced of [false, true]) {
            it(`${name} paints once at its source's impact, ${readoutOnHud ? "with" : "without"} a readout, ${reduced ? "reduced" : "full"} motion`, () => {
              motionPreference.reduced = reduced;
              const { steps, paints, landedAt } = record([...events], [amount], readoutOnHud, 0);
              expect(paints.map((paint) => paint.amount)).toEqual([amount]);
              expect(paints[0].at).toBeGreaterThanOrEqual(reduced ? CARD_SLAM_FLIGHT_MS : 0);
              expect(paints[0].at).toBeLessThan(CARD_SLAM_FLIGHT_MS + 40);
              // Not later than the first step: a gain merged into Flying Men's step would paint
              // with that hit, after this step's whole duration.
              expect(paints[0].at).toBeLessThan(steps[0].duration);
              expect(paints[0].total).toBe(22);
              expect(landedAt).toBe(paints[0].at);
            });
          }
        }
      }

      // A kicked Archangel of Wrath's 2 damage to Air Elemental, and its controller's gain.
      for (const readoutOnHud of [true, false]) {
        it(`a struck permanent and the gain land together under reduced motion, ${readoutOnHud ? "with" : "without"} a readout`, () => {
          motionPreference.reduced = true;
          const { paints, landedAt } = record([
            { type: "DamageDealt", data: { source_id: 11, target: { Object: 12 }, amount: 2, is_combat: false } },
            attackerChange(2, 22),
          ], ["-2", "+2"], readoutOnHud, 0);
          expect(paints.map((paint) => paint.amount).sort()).toEqual(["+2", "-2"]);
          expect(paints[0].at).toBe(paints[1].at);
          expect(landedAt).toBe(paints[0].at);
          expect(paints.map((paint) => paint.total)).toEqual([22, 22]);
        });
      }

      // Pacing turned down ends a beat before a card's slam would land.
      for (const reduced of [false, true]) {
        it(`a beat paced shorter than its hit still shows the loss and the gain, ${reduced ? "reduced" : "full"} motion`, () => {
          motionPreference.reduced = reduced;
          const brisk = { ...defaultPacingMultipliers(), combat: 0.1, effects: 0.1 };
          play(selfDamageThenGain(2), true, false, 0, 1, brisk);
          const seen = new Set<string>();
          for (let at = 0; at <= CARD_SLAM_FLIGHT_MS + 100; at += 10) {
            for (const amount of ["-2", "+2"]) {
              if (screen.queryAllByText(amount).length > 0 || document.querySelector(`[data-pop="${amount}"]`)) {
                seen.add(amount);
              }
            }
            act(() => {
              vi.advanceTimersByTime(10);
            });
          }
          expect([...seen].sort()).toEqual(["+2", "-2"]);
          expect(useAnimationStore.getState().displayedLife?.totals.get(1)?.total).toBe(20);
        });
      }

      // Each card is aimed at its own controller.
      for (const [card, amount] of [["Lightning Helix", 3], ["a kicked Archangel of Wrath", 2]] as const) {
        for (const readoutOnHud of [true, false]) {
          for (const reduced of [false, true]) {
            it(`${card} on yourself paints -${amount}, then +${amount} when the hit lands, ${readoutOnHud ? "with" : "without"} a readout, ${reduced ? "reduced" : "full"} motion`, () => {
              motionPreference.reduced = reduced;
              const { paints } = record(selfDamageThenGain(amount), [`-${amount}`, `+${amount}`], readoutOnHud);
              expect(paints.map((paint) => paint.amount).sort()).toEqual([`+${amount}`, `-${amount}`]);
              const loss = paints.find((paint) => paint.amount === `-${amount}`)!;
              const gain = paints.find((paint) => paint.amount === `+${amount}`)!;
              // The gain waits for the hit and lands with it, no later than
              // the hit's contact.
              if (reduced) expect(gain.at).toBe(CARD_SLAM_FLIGHT_MS);
              else expect(gain.at).toBeLessThanOrEqual(CARD_SLAM_FLIGHT_MS);
              expect(loss.at).toBe(gain.at);
              expect(useAnimationStore.getState().displayedLife?.totals.get(1)?.total).toBe(20);
            });
          }
        }
      }
    });
  }
});

/** Twelve unblocked 1/1 lifelinkers of `attacker`, ids 20-31 (Scute Swarm copies under Whip of
 *  Erebos, "Creatures you control have lifelink"), hit `defender` at 20. The engine reports each
 *  hit's loss and damage, then one named gain per source (CR 702.15e: separate life gain events,
 *  the attacker's 20 -> 21 ... 32), then the combat aggregate; twelve sources collapse to one
 *  grouped flurry (`life_loss_precedes_combat_damage_event.rs` pins the order). */
const lifelinkFlurry = (attacker: number, defender: number): GameEvent[] => {
  const sources = Array.from({ length: 12 }, (_, i) => 20 + i);
  return [
    ...sources.flatMap((source, i): GameEvent[] => [
      { type: "LifeChanged", data: { player_id: defender, amount: -1, new_total: { total: 19 - i }, damage_source: source } },
      { type: "DamageDealt", data: { source_id: source, target: { Player: defender }, amount: 1, is_combat: true } },
    ]),
    ...sources.map((source, i): GameEvent => ({
      type: "LifeChanged",
      data: { player_id: attacker, amount: 1, new_total: { total: 21 + i }, damage_source: source },
    })),
    {
      type: "CombatDamageDealtToPlayer",
      data: {
        player_id: defender,
        source_amounts: sources.map((source): [number, number] => [source, 1]),
        total_damage: 12,
      },
    },
  ];
};

/** Plays `events` and returns what `record` saw plus every total the HUD published for `seat`. */
function recordPublished(events: GameEvent[], amounts: string[], readoutOnHud: boolean, seat: number) {
  const totals: number[] = [];
  const stop = useAnimationStore.subscribe((state) => {
    const total = state.displayedLife?.totals.get(seat)?.total;
    if (total !== undefined && total !== totals[totals.length - 1]) totals.push(total);
  });
  try {
    return { ...record(events, amounts, readoutOnHud, seat), totals };
  } finally {
    stop();
  }
}

const GAIN_TOTALS = Array.from({ length: 12 }, (_, i) => 21 + i);

/** Thirteen Scute Swarm copies (1/1, ids 20-32) of `attacker` under Whip of Erebos ("Creatures you
 *  control have lifelink") attack `defender` at 20; the second declared copy (21) is blocked by
 *  Flying Men (1/1, Flying, id 40). CR 510.1b-c: twelve sources hit the player, the blocked one hits
 *  Flying Men. CR 702.15e: thirteen separate gains, reported in the engine's order (see
 *  `two_lifelink_gains_in_a_blocked_combat_follow_all_hits_in_the_reported_order`): the first
 *  unblocked source, the blocked one, then the remaining eleven (21 -> 33). The blocker's hit on its
 *  attacker is reported first, then each attacker's hits in declared order; the aggregate (CR 510.2)
 *  lists the twelve sources that reached the player. */
const blockedLifelinkFlurry = (attacker: number, defender: number): GameEvent[] => {
  const BLOCKED = 21;
  const FLYING_MEN = 40;
  const sources = Array.from({ length: 13 }, (_, i) => 20 + i);
  const unblocked = sources.filter((source) => source !== BLOCKED);
  const unblockedHit = (source: number, i: number): GameEvent[] => [
    { type: "LifeChanged", data: { player_id: defender, amount: -1, new_total: { total: 19 - i }, damage_source: source } },
    { type: "DamageDealt", data: { source_id: source, target: { Player: defender }, amount: 1, is_combat: true } },
  ];
  const creatureHit = (source: number, target: number): GameEvent =>
    ({ type: "DamageDealt", data: { source_id: source, target: { Object: target }, amount: 1, is_combat: true } });
  return [
    creatureHit(FLYING_MEN, BLOCKED),
    ...unblockedHit(unblocked[0], 0),
    creatureHit(BLOCKED, FLYING_MEN),
    ...unblocked.slice(1).flatMap((source, k) => unblockedHit(source, k + 1)),
    ...sources.map((source, i): GameEvent => ({
      type: "LifeChanged",
      data: { player_id: attacker, amount: 1, new_total: { total: 21 + i }, damage_source: source },
    })),
    {
      type: "CombatDamageDealtToPlayer",
      data: {
        player_id: defender,
        source_amounts: unblocked.map((source): [number, number] => [source, 1]),
        total_damage: 12,
      },
    },
  ];
};

const BLOCKED_GAIN_TOTALS = Array.from({ length: 13 }, (_, i) => 21 + i);

describe("a grouped lifelink attack shows its gain once, at its impact", () => {
  beforeEach(() => {
    vi.useFakeTimers();
    currentSnapshot.clear();
    useGameStore.setState({ gameState: buildGameState(), engineCommitEpoch: 1 });
  });

  afterEach(() => {
    cleanup();
    useAnimationStore.getState().clearQueue();
    motionPreference.reduced = false;
    useGameStore.getState().reset();
    currentSnapshot.clear();
    vi.clearAllTimers();
    vi.useRealTimers();
  });

  for (const vfxQuality of ["full", "minimal"] as const) {
    describe(`${vfxQuality} effects`, () => {
      beforeEach(() => {
        usePreferencesStore.setState({ vfxQuality, animationSpeedMultiplier: 1 });
      });

      for (const readoutOnHud of [true, false]) {
        it(`two seats: twelve lifelinkers show one +12 beside 32, never twelve +1, ${readoutOnHud ? "with" : "without"} a readout`, () => {
          const { paints, totals } = recordPublished(lifelinkFlurry(0, 1), ["+12", "+1", "-12"], readoutOnHud, 0);
          expect(paints.map(({ amount }) => amount).sort()).toEqual(["+12", "-12"]);
          const gain = paints.find(({ amount }) => amount === "+12")!;
          // The number appears at the flurry's impact, with the seat's whole gain landed.
          expect(gain.at).toBeGreaterThanOrEqual(GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS);
          expect(gain.total).toBe(32);
          // The engine's twelve readings each publish once, in order.
          expect(totals).toEqual(GAIN_TOTALS);
          expect(useAnimationStore.getState().displayedLife?.totals.get(0)?.total).toBe(32);
          expect(useAnimationStore.getState().displayedLife?.totals.get(1)?.total).toBe(8);
        });
      }

      it("three seats: a bystander's life stays out of the gain of seat 2's lifelinkers hitting seat 1", () => {
        useGameStore.setState({ gameState: gameStateFactory.withPlayers(0, 1, 2).build() });
        const { paints, totals } = recordPublished(lifelinkFlurry(2, 1), ["+12", "+1", "-12"], true, 2);
        expect(paints.map(({ amount }) => amount).sort()).toEqual(["+12", "-12"]);
        expect(paints.find(({ amount }) => amount === "+12")!.total).toBe(32);
        expect(totals).toEqual(GAIN_TOTALS);
        const displayed = useAnimationStore.getState().displayedLife?.totals;
        expect(displayed?.get(2)?.total).toBe(32);
        expect(displayed?.get(1)?.total).toBe(8);
        expect(displayed?.has(0)).toBe(false);
      });

      it("a shared-life side shows one +12 and publishes every reading to both members", () => {
        useGameStore.setState({
          gameState: gameStateFactory.withPlayers(0, 1, 2, 3).build({
            derived: { shared_life: [[0, 1], [2, 3]].map((members) => ({ members, current: 20, starting: 20 })) },
          }),
        });
        const { paints, totals } = recordPublished(lifelinkFlurry(0, 2), ["+12", "+1", "-12"], true, 1);
        expect(paints.map(({ amount }) => amount).sort()).toEqual(["+12", "-12"]);
        expect(totals).toEqual(GAIN_TOTALS);
        expect(useAnimationStore.getState().displayedLife?.totals.get(0)?.total).toBe(32);
      });

      // The client initially groups the blocked Scute's gain with its hit on Flying Men, then
      // moves it behind the first unblocked gain to preserve report order. One flurry releases all thirteen gains.
      for (const readoutOnHud of [true, false]) {
        it(`two seats: a blocked Scute among twelve unblocked shows one +13 beside 33 at the flurry's impact, ${readoutOnHud ? "with" : "without"} a readout`, () => {
          const events = blockedLifelinkFlurry(0, 1);
          const { steps, paints, totals } = recordPublished(
            events, ["+13", "+12", "+11", "+2", "+1", "-12"], readoutOnHud, 0,
          );
          // The blocker's exchange is one step; every gain, the blocked one included, rides the flurry.
          expect(steps).toHaveLength(2);
          expect(steps[steps.length - 1].effects.flatMap(({ event }) =>
            event.type === "LifeChanged" && event.data.amount > 0 ? [event.data.damage_source] : [],
          )).toEqual(Array.from({ length: 13 }, (_, i) => 20 + i));
          // One number for the seat's whole +13, never +1, +1 and +11 at one impact.
          expect(paints.map(({ amount }) => amount).sort()).toEqual(["+13", "-12"]);
          const gain = paints.find(({ amount }) => amount === "+13")!;
          expect(gain.at).toBeGreaterThanOrEqual(GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS);
          expect(gain.total).toBe(33);
          // The engine's thirteen readings each publish once, in report order.
          expect(totals).toEqual(BLOCKED_GAIN_TOTALS);
          expect(useAnimationStore.getState().displayedLife?.totals.get(0)?.total).toBe(33);
          expect(useAnimationStore.getState().displayedLife?.totals.get(1)?.total).toBe(8);
        });
      }

      it("three seats: the same blocked board shows one +13 for seat 2 and leaves seat 0 out", () => {
        useGameStore.setState({ gameState: gameStateFactory.withPlayers(0, 1, 2).build() });
        const { paints, totals } = recordPublished(
          blockedLifelinkFlurry(2, 1), ["+13", "+12", "+11", "+2", "+1", "-12"], true, 2,
        );
        expect(paints.map(({ amount }) => amount).sort()).toEqual(["+13", "-12"]);
        expect(paints.find(({ amount }) => amount === "+13")!.total).toBe(33);
        expect(totals).toEqual(BLOCKED_GAIN_TOTALS);
        const displayed = useAnimationStore.getState().displayedLife?.totals;
        expect(displayed?.get(2)?.total).toBe(33);
        expect(displayed?.get(1)?.total).toBe(8);
        expect(displayed?.has(0)).toBe(false);
      });

      // Child of Night (2/1, lifelink) is blocked by Flying Men; a second Child of Night is not.
      // The gains release with their own source's impact, so each shows its own number.
      it("gains at distinct impacts keep their own +2 at their own times, landing 22 then 24", () => {
        const events: GameEvent[] = [
          { type: "DamageDealt", data: { source_id: 11, target: { Object: 12 }, amount: 2, is_combat: true } },
          { type: "DamageDealt", data: { source_id: 12, target: { Object: 11 }, amount: 1, is_combat: true } },
          lose(2, 18, 13),
          strikeFrom(13, 2),
          lifelinkGain(2, 22, 11),
          lifelinkGain(2, 24, 13),
          aggregate([[13, 2]]),
        ];
        const { steps, paints, totals } = recordPublished(events, ["+2"], true, 0);
        expect(steps.length).toBeGreaterThanOrEqual(2);
        expect(paints.map(({ amount }) => amount)).toEqual(["+2", "+2"]);
        expect(paints.map(({ total }) => total)).toEqual([22, 24]);
        expect(paints[1].at).toBeGreaterThanOrEqual(steps[0].duration);
        expect(totals).toEqual([22, 24]);
      });

      // Vampire Nighthawk ("Flying, deathtouch, lifelink", 11) and Child of Night ("Lifelink",
      // 12), both seat 0's, fight: the two hits land at one impact, then the two named gains.
      it("one seat's two lifelinkers fighting each other show one +4 and publish 22 then 24", () => {
        const fight: GameEvent[] = [
          { type: "DamageDealt", data: { source_id: 11, target: { Object: 12 }, amount: 2, is_combat: false } },
          { type: "DamageDealt", data: { source_id: 12, target: { Object: 11 }, amount: 2, is_combat: false } },
          lifelinkGain(2, 22, 11),
          lifelinkGain(2, 24, 12),
        ];
        const { steps, paints, totals } = recordPublished(fight, ["+4", "+2"], true, 0);
        // Reach-guard: one exchange step holds both hits and both gains.
        expect(steps).toHaveLength(1);
        expect(paints.map(({ amount }) => amount)).toEqual(["+4"]);
        expect(paints[0].total).toBe(24);
        expect(totals).toEqual([22, 24]);
      });

      // Whip of Erebos ("Creatures you control have lifelink") in a three-player game: seat 0
      // attacks seat 1 and seat 2 with twelve unblocked Scute Swarm copies each (1/1, ids 20-31 and
      // 40-51). CR 702.15e: each of the 24 sources causes its own gain event. The engine reports
      // every hit first, then all 24 gains (21 -> 44), then the two per-player aggregates (the
      // combat drain settles the gains, then appends the aggregates).
      it("with two flurries, each flurry's twelve gains show as one +12 at that flurry's impact", () => {
        useGameStore.setState({ gameState: gameStateFactory.withPlayers(0, 1, 2).build() });
        const first = Array.from({ length: 12 }, (_, i) => 20 + i);
        const second = Array.from({ length: 12 }, (_, i) => 40 + i);
        const hitsOn = (defender: number, sources: number[]): GameEvent[] => sources.flatMap((source, i): GameEvent[] => [
          { type: "LifeChanged", data: { player_id: defender, amount: -1, new_total: { total: 19 - i }, damage_source: source } },
          { type: "DamageDealt", data: { source_id: source, target: { Player: defender }, amount: 1, is_combat: true } },
        ]);
        const aggregateOn = (defender: number, sources: number[]): GameEvent => ({
          type: "CombatDamageDealtToPlayer",
          data: {
            player_id: defender,
            source_amounts: sources.map((source): [number, number] => [source, 1]),
            total_damage: 12,
          },
        });
        const gains = [...first, ...second].map((source, i): GameEvent => ({
          type: "LifeChanged",
          data: { player_id: 0, amount: 1, new_total: { total: 21 + i }, damage_source: source },
        }));
        const { steps, paints, totals } = recordPublished([
          ...hitsOn(1, first), ...hitsOn(2, second), ...gains, aggregateOn(1, first), aggregateOn(2, second),
        ], ["+12", "+1"], true, 0);
        const gainSources = (step: AnimationStep) => step.effects.flatMap(({ event }) =>
          event.type === "LifeChanged" && event.data.amount > 0 ? [event.data.damage_source] : []);
        // Each flurry's step holds its own twelve gains; no life-only step follows either flurry.
        expect(steps).toHaveLength(2);
        expect(gainSources(steps[0])).toEqual(first);
        expect(gainSources(steps[1])).toEqual(second);
        // One +12 per flurry, at that flurry's impact, with each engine reading published once.
        expect(paints.map(({ amount }) => amount)).toEqual(["+12", "+12"]);
        expect(paints[0].at).toBeGreaterThanOrEqual(GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS);
        expect(paints[0].at).toBeLessThan(steps[0].duration);
        expect(paints[1].at).toBeGreaterThanOrEqual(steps[0].duration + GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS);
        expect(paints[1].at).toBeLessThanOrEqual(steps[0].duration + GROUPED_DAMAGE_FLURRY_IMPACT_DELAY_MS + 40);
        expect(paints.map(({ total }) => total)).toEqual([32, 44]);
        expect(totals).toEqual(Array.from({ length: 24 }, (_, i) => 21 + i));
      });
    });
  }
});

describe("presenter-reported landing through the mounted overlay and HUD", () => {
  let cards: HTMLElement[];
  let frames: FrameRequestCallback[];
  const instant = { ...defaultPacingMultipliers(), combat: 0, effects: 0 };
  const permanentHit: GameEvent = {
    type: "DamageDealt",
    data: { source_id: 11, target: { Object: 12 }, amount: 2, is_combat: false },
  };

  beforeEach(() => {
    vi.useFakeTimers();
    cards = [];
    frames = [];
    vi.spyOn(performance, "now").mockReturnValue(0);
    vi.spyOn(window, "requestAnimationFrame").mockImplementation((frame) => {
      frames.push(frame);
      return frames.length;
    });
    currentSnapshot.clear();
    useGameStore.setState({ gameState: buildGameState(), engineCommitEpoch: 1 });
    usePreferencesStore.setState({ cardAnimationStyle: "classic", vfxQuality: "full", animationSpeedMultiplier: 1 });
    layer.present.mockImplementation((_spec, classic) => classic());
  });

  afterEach(() => {
    cleanup();
    for (const card of cards) card.remove();
    useAnimationStore.getState().clearQueue();
    useAnimationStore.getState().setCardVfxReady(false);
    useGameStore.getState().reset();
    currentSnapshot.clear();
    motionPreference.reduced = false;
    layer.supported = false;
    layer.present.mockReset();
    vi.clearAllTimers();
    vi.restoreAllMocks();
    vi.useRealTimers();
  });

  function mountCard(id: number) {
    const card = document.createElement("div");
    card.dataset.objectId = String(id);
    card.getBoundingClientRect = () => new DOMRect(id * 30, 100, 63, 88);
    document.body.append(card);
    cards.push(card);
    return card;
  }

  function lateClassicHit() {
    mountCard(11);
    mountCard(12);
    play([permanentHit, attackerChange(2, 22)], true, false, 0, 0, instant);
    expect(cards[0].style.zIndex).toBe("100"); // The real applyCardSlam started.
    expect(frames.length).toBeGreaterThan(0);
    act(() => { vi.advanceTimersByTime(CARD_SLAM_FLIGHT_MS + 40); });
    expect(painted("-2")).toEqual({ floats: 0, pops: 0 });
    expect(painted("+2")).toEqual({ floats: 0, pops: 0 });
    expect(screen.getByText("20")).toBeInTheDocument();
    expect(useAnimationStore.getState().activeStep).not.toBeNull();
  }

  it("F1: an Instant-paced Classic slam lands damage, gain and 22 on its late impact frame before draining", () => {
    lateClassicHit();
    act(() => { for (const frame of frames.splice(0)) frame(CARD_SLAM_FLIGHT_MS + 40); });
    expect(painted("-2")).toEqual({ floats: 1, pops: 0 });
    expect(painted("+2")).toEqual({ floats: 0, pops: 1 });
    expect(screen.getByText("22")).toBeInTheDocument();
    expect(useAnimationStore.getState().activeStep).not.toBeNull();
    act(() => { vi.advanceTimersByTime(1); });
    expect(useAnimationStore.getState().activeStep).toBeNull();
  });

  it("F3: an Instant-paced reduced-motion permanent hit paints once and advances without a flight wait", () => {
    motionPreference.reduced = true;
    play([{ ...permanentHit, data: { ...permanentHit.data, amount: 3 } }], false, false, 0, 1, instant);
    expect(painted("-3")).toEqual({ floats: 1, pops: 0 });
    expect(useAnimationStore.getState().activeStep).toBeNull();
    act(() => { vi.advanceTimersByTime(CARD_SLAM_FLIGHT_MS + 1); });
    expect(painted("-3")).toEqual({ floats: 1, pops: 0 });
  });

  it("a cancelled slam lands pending totals once instead of leaving a hold", () => {
    lateClassicHit();
    act(() => cancelCardSlams());
    expect(painted("-2")).toEqual({ floats: 1, pops: 0 });
    expect(painted("+2")).toEqual({ floats: 0, pops: 1 });
    expect(screen.getByText("22")).toBeInTheDocument();
    act(() => { for (const frame of frames.splice(0)) frame(300); vi.advanceTimersByTime(1); });
    expect(useAnimationStore.getState().activeStep).toBeNull();
    expect(painted("-2")).toEqual({ floats: 1, pops: 0 });
  });

  it("caps a renderer that never reports and ignores its eventual stale frame", () => {
    lateClassicHit();
    act(() => { vi.advanceTimersByTime(HIT_LANDING_TIMEOUT_MS + 1); });
    expect(painted("-2")).toEqual({ floats: 1, pops: 0 });
    expect(painted("+2")).toEqual({ floats: 0, pops: 1 });
    expect(screen.getByText("22")).toBeInTheDocument();
    expect(useAnimationStore.getState().activeStep).toBeNull();
    act(() => { for (const frame of frames.splice(0)) frame(300); });
    expect(painted("-2")).toEqual({ floats: 1, pops: 0 });
  });

  // A fight deals no hit to a player, so the single +4 shows as a float or a pop
  // depending on the readout; the test is that it shows exactly once.
  const shown = (amount: string) => { const { floats, pops } = painted(amount); return floats + pops; };

  // Vampire Nighthawk (11) and Child of Night (12), both lifelink and both seat 0's, fight: one
  // exchange, so the two named gains are one run that waits on the slam's impact.
  function lateFight() {
    mountCard(11);
    mountCard(12);
    const published: number[] = [];
    const stop = useAnimationStore.subscribe((state) => {
      const total = state.displayedLife?.totals.get(0)?.total;
      if (total !== undefined && total !== published[published.length - 1]) published.push(total);
    });
    play([
      { type: "DamageDealt", data: { source_id: 11, target: { Object: 12 }, amount: 2, is_combat: false } },
      { type: "DamageDealt", data: { source_id: 12, target: { Object: 11 }, amount: 2, is_combat: false } },
      lifelinkGain(2, 22, 11),
      lifelinkGain(2, 24, 12),
    ], true, false, 0, 0, instant);
    act(() => { vi.advanceTimersByTime(CARD_SLAM_FLIGHT_MS + 40); });
    // Reach-guard: the impact has not reported, so nothing is shown or published yet.
    expect(shown("+4")).toBe(0);
    expect(published).toEqual([]);
    return { published, stop };
  }

  it("the watchdog publishes two gains of one run in order, announcing one +4, and a late impact adds nothing", () => {
    const { published, stop } = lateFight();
    act(() => { vi.advanceTimersByTime(HIT_LANDING_TIMEOUT_MS + 1); });
    expect(published).toEqual([22, 24]);
    expect(shown("+4")).toBe(1);
    expect(painted("+2")).toEqual({ floats: 0, pops: 0 });
    expect(screen.getByText("24")).toBeInTheDocument();
    act(() => { for (const frame of frames.splice(0)) frame(300); vi.advanceTimersByTime(1); });
    stop();
    expect(published).toEqual([22, 24]);
    expect(shown("+4")).toBe(1);
    expect(painted("+2")).toEqual({ floats: 0, pops: 0 });
  });

  it.each(["block", "all", "abandon", "hidden", "cancelled"] as const)(
    "%s drops a cancelled run's pending totals and rejects stale impact callbacks", (reason) => {
      lateClassicHit();
      act(() => {
        if (reason === "block" || reason === "all") director.skip(reason);
        else if (reason === "abandon") director.abandon();
        else if (reason === "cancelled") useAnimationStore.getState().cancelPresentation();
        else {
          vi.spyOn(document, "hidden", "get").mockReturnValue(true);
          document.dispatchEvent(new Event("visibilitychange"));
        }
      });
      act(() => { for (const frame of frames.splice(0)) frame(300); vi.advanceTimersByTime(1); });
      expect(painted("-2")).toEqual({ floats: 0, pops: 0 });
      expect(painted("+2")).toEqual({ floats: 0, pops: 0 });
      expect(screen.queryByText("22")).not.toBeInTheDocument();
      expect(useAnimationStore.getState().displayedLife).toBeNull();
      expect(useAnimationStore.getState().activeStep).toBeNull();
    },
  );
});
