import { cleanup, render, screen } from "@testing-library/react";
import { act } from "react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent } from "../../../adapter/types.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { CARD_SLAM_FLIGHT_MS } from "../../../animation/types.ts";
import { currentSnapshot } from "../../../hooks/useGameDispatch.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { LifeTotal } from "../../controls/LifeTotal.tsx";
import { AnimationOverlay } from "../AnimationOverlay.tsx";

vi.mock("../ParticleCanvas.tsx", () => ({ ParticleCanvas: () => null }));

const motionPreference = vi.hoisted(() => ({ reduced: false }));
vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => motionPreference.reduced,
}));

const containerRef = { current: null } as RefObject<HTMLDivElement | null>;

const gain: GameEvent[] = [{ type: "LifeChanged", data: { player_id: 1, amount: 3, new_total: { total: 23 } } }];
const hit: GameEvent[] = [
  { type: "LifeChanged", data: { player_id: 1, amount: -3, new_total: { total: 17 } } },
  { type: "DamageDealt", data: { source_id: 11, target: { Player: 1 }, amount: 3, is_combat: true } },
];

/** Every painted copy of `amount`: floating numbers, and readout pops. */
function painted(amount: string) {
  return {
    floats: screen.queryAllByText(amount).length,
    pops: document.querySelectorAll(`[data-pop="${amount}"]`).length,
  };
}

function play(events: GameEvent[], readoutOnHud: boolean, panelOpen = false, advanceMs = CARD_SLAM_FLIGHT_MS + 20) {
  render(
    <>
      <AnimationOverlay containerRef={containerRef} />
      {/* A second readout of the seat outside its HUD, as the sandbox
          life-correction panel mounts. */}
      {panelOpen ? <LifeTotal playerId={1} hideLabel /> : null}
      {readoutOnHud ? (
        <div data-player-hud="1">
          <LifeTotal playerId={1} hideLabel pop />
        </div>
      ) : (
        // An opponent tab: the seat's HUD with its own number and no readout.
        <button type="button" data-player-hud="1">20</button>
      )}
    </>,
  );
  act(() => {
    useAnimationStore.getState().enqueueSteps(normalizeEvents(events), 1);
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
const lose = (amount: number, newTotal: number): GameEvent =>
  ({ type: "LifeChanged", data: { player_id: 1, amount: -amount, new_total: { total: newTotal } } });
const strikeFrom = (source: number, amount: number): GameEvent =>
  ({ type: "DamageDealt", data: { source_id: source, target: { Player: 1 }, amount, is_combat: true } });

/** Flying Men (1/1) and Wind Drake (2/2), both unblocked. */
const unequalHits: GameEvent[] = [lose(1, 19), strikeFrom(11, 1), lose(2, 17), strikeFrom(12, 2)];

/** Eleven Warrior tokens and Glistener Elf: 12 damage, 11 life lost, 1 poison. */
const flurry: GameEvent[] = [
  ...Array.from({ length: 11 }, (_, i) => [lose(1, 19 - i), strikeFrom(20 + i, 1)]).flat(),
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
  lose(1, 8),
  { type: "ReplacementApplied", data: { source_id: 99, event_type: "AddCounter" } },
  { type: "PlayerCounterChanged", data: { player: 1, counter_kind: "Poison", delta: 2 } },
  ...flurry.slice(23),
];

/** A lifelink-style exchange on one seat: damage to itself, then the same gain
 *  (CR 120.3a, CR 120.3f). The order is pinned by
 *  `life_loss_precedes_combat_damage_event.rs`. */
const selfDamageThenGain = (amount: number): GameEvent[] => [
  lose(amount, 20 - amount),
  { type: "DamageDealt", data: { source_id: 11, target: { Player: 1 }, amount, is_combat: false } },
  { type: "LifeChanged", data: { player_id: 1, amount, new_total: { total: 20 } } },
];

/** Plays `events` to the end, recording when each painted amount first appeared
 *  and what the seat had landed on at that moment. */
function record(events: GameEvent[], amounts: string[], readoutOnHud = true) {
  const steps = normalizeEvents(events);
  const seen = new Map<Element, { amount: string; at: number; total: number | undefined }>();
  play(events, readoutOnHud, false, 0);
  const end = steps.reduce((sum, step) => sum + step.duration, 0) + 200;
  for (let at = 0; at <= end; at += 10) {
    const total = useAnimationStore.getState().displayedLife?.totals.get(1)?.total;
    for (const amount of amounts) {
      for (const node of [...screen.queryAllByText(amount), ...document.querySelectorAll(`[data-pop="${amount}"]`)]) {
        if (!seen.has(node)) seen.set(node, { amount, at, total });
      }
    }
    act(() => {
      vi.advanceTimersByTime(10);
    });
  }
  return { steps, paints: [...seen.values()] };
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
        const { steps, paints } = record(unequalHits, ["-1", "-2"]);
        expect(paints.map(({ amount }) => amount)).toEqual(["-1", "-2"]);
        const [first, second] = paints;
        expect(first.at).toBeGreaterThanOrEqual(CARD_SLAM_FLIGHT_MS);
        expect(first.at).toBeLessThan(steps[0].duration);
        expect(first.total).toBe(19);
        expect(second.at).toBeGreaterThanOrEqual(steps[0].duration + CARD_SLAM_FLIGHT_MS);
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
        expect(useAnimationStore.getState().displayedLife?.totals.get(1)?.total).toBe(8);
      });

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
              expect(gain.at).toBeGreaterThanOrEqual(CARD_SLAM_FLIGHT_MS);
              expect(loss.at).toBeLessThanOrEqual(gain.at);
              // No card slams here: the damage number shows at once, or with the
              // landed total under reduced motion.
              if (reduced) expect(loss.at).toBeGreaterThanOrEqual(CARD_SLAM_FLIGHT_MS);
              expect(useAnimationStore.getState().displayedLife?.totals.get(1)?.total).toBe(20);
            });
          }
        }
      }
    });
  }
});
