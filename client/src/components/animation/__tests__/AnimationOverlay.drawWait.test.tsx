import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameState } from "../../../adapter/types.ts";
import { director } from "../../../animation/director.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { audioManager } from "../../../audio/AudioManager.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { AnimationOverlay } from "../AnimationOverlay.tsx";

vi.mock("../MillRevealAnimation.tsx", () => ({ MillRevealAnimation: () => null }));
vi.mock("../RippleRevealAnimation.tsx", () => ({ RippleRevealAnimation: () => null }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: null, isLoading: false, isRotated: false, isFlip: false }),
  useCardBackImage: () => ({ src: "back.png", isLoading: false }),
}));
vi.mock("../ParticleCanvas.tsx", async () => {
  // The factory is hoisted above the module's static imports.
  const { forwardRef } = await import("react");
  return { ParticleCanvas: forwardRef(() => null) };
});

const containerRef = { current: null } as RefObject<HTMLDivElement | null>;

function drawEvents(first: number, second: number): GameEvent[] {
  return [first, second].flatMap((object_id, index): GameEvent[] => [
    { type: "ZoneChanged", data: { object_id, from: "Library", to: "Hand" } },
    { type: "CardDrawn", data: { object_id, player_id: 0, nth_in_turn: index + 1, nth_in_step: index + 1 } },
  ]);
}

function stateWith(
  hand: number[],
  library: number[],
  objects: GameState["objects"],
): GameState {
  return gameStateFactory
    .withPlayers({ id: 0, hand, library, graveyard: [9] }, 1)
    .withObjects(...Object.values(objects))
    .build();
}

beforeEach(() => {
  useAnimationStore.getState().clearQueue();
  usePreferencesStore.setState({
    cardAnimationStyle: "classic",
    vfxQuality: "full",
    animationSpeedMultiplier: 1,
    handSort: "none",
  });
  useUiStore.setState({ handFilter: "creatures" });
});

afterEach(() => {
  cancelPresentationTails();
  cleanup();
  document.body.replaceChildren();
  useAnimationStore.getState().clearQueue();
  useGameStore.getState().reset();
  useUiStore.setState({ handFilter: "none" });
  vi.clearAllMocks();
  vi.restoreAllMocks();
  vi.useRealTimers();
});

async function playDivinationDraw(order: readonly [number, number], flightEndMs: number) {
  vi.useFakeTimers();
  const divination = gameObjectFactory.sorcery().withId(9).named("Divination").inGraveyard().build();
  const elvesInLibrary = {
    ...gameObjectFactory.creature(1, 1).withId(11).named("Llanowar Elves").inLibrary().build(),
    display_visible_to_viewer: false,
  };
  const forestInLibrary = {
    ...gameObjectFactory.land().withId(12).named("Forest").inLibrary().build(),
    display_visible_to_viewer: false,
  };
  const elvesInHand = {
    ...gameObjectFactory.creature(1, 1).withId(11).named("Llanowar Elves").inHand().build(),
    display_visible_to_viewer: true,
  };
  const forestInHand = {
    ...gameObjectFactory.land().withId(12).named("Forest").inHand().build(),
    display_visible_to_viewer: true,
  };
  const pre = stateWith([], [...order], { 9: divination, 11: elvesInLibrary, 12: forestInLibrary });
  const post = stateWith([...order], [], { 9: divination, 11: elvesInHand, 12: forestInHand });
  const steps = normalizeEvents(drawEvents(order[0], order[1]), { preEventState: pre, postEventState: post });
  expect(steps).toHaveLength(1);
  const step = steps[0];
  expect(step.effects.map((effect) => effect.drawSound)).toEqual([true, true]);
  expect(step.effects.map((effect) => effect.drawFlight?.delayMs)).toEqual([0, 120]);
  expect(step.duration).toBe(570);

  const hand = document.createElement("div");
  hand.setAttribute("data-player-hand", "");
  hand.setAttribute("data-draw-hand", "0");
  Object.defineProperty(hand, "offsetWidth", { configurable: true, value: 1000 });
  hand.getBoundingClientRect = () => new DOMRect(0, 500, 1000, 227);
  document.body.append(hand);
  // Lay out the inert prediction row the way the real fan lays out its slots.
  vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
    if (this === hand) return new DOMRect(0, 500, 1000, 227);
    const row = this.parentElement;
    if (row?.style.position === "absolute" && row.parentElement === hand) {
      Object.defineProperty(this, "offsetWidth", { configurable: true, value: 64 });
      Object.defineProperty(this, "offsetHeight", { configurable: true, value: 90 });
      return new DOMRect(420, 520, 64, 90);
    }
    return new DOMRect(0, 0, 0, 0);
  });

  const sfx = vi.spyOn(audioManager, "playSfx").mockImplementation(() => {});
  const drawCues = () => sfx.mock.calls.filter(([kind]) => kind === "CardDrawn");
  act(() => {
    useGameStore.setState({ gameState: pre, lastCommittedSeq: 0 });
  });
  const { unmount } = render(<AnimationOverlay containerRef={containerRef} />);
  try {
    let run!: Promise<void>;
    await act(async () => {
      run = director.play({ steps, snapshotSeq: 1, state: post });
    });
    await act(async () => { await vi.advanceTimersByTimeAsync(120); });
    expect(drawCues(), "both draws sound, including the filtered Forest").toHaveLength(2);
    await act(async () => { await vi.advanceTimersByTimeAsync(flightEndMs - 1 - 120); });
    expect(useAnimationStore.getState().activeStep, `active at ${flightEndMs - 1} ms`).not.toBeNull();
    await act(async () => { await vi.advanceTimersByTimeAsync(1); });
    expect(useAnimationStore.getState().activeStep, `ended at ${flightEndMs} ms`).toBeNull();
    await act(async () => { await run; });
  } finally {
    unmount();
  }
}

describe("AnimationOverlay draw wait", () => {
  it("ends the Divination draw beat with the creature's flight when the hand filter hides the Forest", async () => {
    await playDivinationDraw([11, 12], 450);
  });

  it("keeps the beat for the creature's delayed flight when the hidden Forest is drawn first", async () => {
    await playDivinationDraw([12, 11], 570);
  });
});
