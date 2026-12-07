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

const gain: GameEvent[] = [{ type: "LifeChanged", data: { player_id: 1, amount: 3, new_total: 23 } }];
const hit: GameEvent[] = [
  { type: "DamageDealt", data: { source_id: 11, target: { Player: 1 }, amount: 3, is_combat: true } },
  { type: "LifeChanged", data: { player_id: 1, amount: -3, new_total: 17 } },
];

/** Every painted copy of `amount`: floating numbers, and readout pops. */
function painted(amount: string) {
  return {
    floats: screen.queryAllByText(amount).length,
    pops: document.querySelectorAll(`[data-pop="${amount}"]`).length,
  };
}

function play(events: GameEvent[], readoutOnHud: boolean, panelOpen = false) {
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
    vi.advanceTimersByTime(CARD_SLAM_FLIGHT_MS + 20);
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
        play([{ type: "LifeChanged", data: { player_id: 1, amount: 0, new_total: 20 } }, ...gain], true);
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
