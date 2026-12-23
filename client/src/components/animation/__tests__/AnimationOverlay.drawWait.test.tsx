import { act, cleanup, render } from "@testing-library/react";
import type { RefObject } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameEvent, GameState } from "../../../adapter/types.ts";
import { director } from "../../../animation/director.ts";
import { resetDrawApproachEstimate } from "../../../animation/drawApproach.ts";
import { normalizeEvents } from "../../../animation/eventNormalizer.ts";
import { cancelPresentationTails } from "../../../animation/presentationTail.ts";
import { audioManager } from "../../../audio/AudioManager.ts";
import { useAnimationStore } from "../../../stores/animationStore.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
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
  resetDrawApproachEstimate();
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

  it("plays no redraw flight, holds no veil and adds no wait when seat 1's review row is not on screen yet", async () => {
    vi.useFakeTimers();
    useUiStore.setState({ handFilter: "none" });
    useMultiplayerStore.setState({ activePlayerId: 1 });
    const oldHand = [201, 202, 203, 204, 205, 206, 207];
    const newHand = [101, 102, 103, 104, 105, 106, 107];
    const libraryCards = newHand.map((id) => ({
      ...gameObjectFactory.land().withId(id).named(id === newHand[0] ? "Dandân" : "Island").ownedBy(1).inLibrary().build(),
      display_visible_to_viewer: false,
    }));
    const handCards = newHand.map((id) => ({
      ...gameObjectFactory.land().withId(id).named(id === newHand[0] ? "Dandân" : "Island").ownedBy(1).inHand().build(),
      display_visible_to_viewer: true,
    }));
    // Seat 1 declared a mulligan, then seat 0 kept (CR 103.5, shared library).
    // The pre-commit board still shows seat 1 "opponent deciding"; the post
    // state waits on seat 1's review prompt, whose row is not mounted yet.
    const pre = gameStateFactory
      .withPlayers({ id: 0, hand: [], library: [] }, { id: 1, hand: oldHand, library: newHand })
      .withObjects(...libraryCards)
      .waitingFor({
        type: "MulliganDecision",
        data: {
          pending: [{ player: 0, mulligan_count: 0, phase: { type: "Declare" } }],
          free_first_mulligan: false,
          declared: [{ player: 1, mulligan_count: 0, kind: { type: "Regular" } }],
        },
      })
      .build();
    const post = gameStateFactory
      .withPlayers({ id: 0, hand: [], library: [] }, { id: 1, hand: newHand, library: [] })
      .withObjects(...handCards)
      .waitingFor({
        type: "MulliganDecision",
        data: {
          pending: [{ player: 1, mulligan_count: 1, phase: { type: "Declare" } }],
          free_first_mulligan: false,
          declared: [],
        },
      })
      .build();
    const events: GameEvent[] = newHand.flatMap((object_id, index): GameEvent[] => [
      { type: "ZoneChanged", data: { object_id, from: "Library", to: "Hand" } },
      { type: "CardDrawn", data: { object_id, player_id: 1, nth_in_turn: index + 1, nth_in_step: index + 1 } },
    ]);
    const steps = normalizeEvents(events, { preEventState: pre, postEventState: post });
    expect(steps).toHaveLength(1);
    expect(steps[0].effects).toHaveLength(newHand.length);
    expect(steps[0].effects.every((effect) => effect.drawSound === true)).toBe(true);

    const hand = document.createElement("div");
    hand.setAttribute("data-player-hand", "");
    hand.setAttribute("data-draw-hand", "1");
    Object.defineProperty(hand, "offsetWidth", { configurable: true, value: 1000 });
    hand.getBoundingClientRect = () => new DOMRect(0, 500, 1000, 227);
    document.body.append(hand);
    // Lay out the board-hand prediction row so the old board fallback would
    // have posed and flown the redraw.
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

    act(() => {
      useGameStore.setState({ gameState: pre, gameMode: "online", lastCommittedSeq: 0 });
    });
    const { unmount } = render(<AnimationOverlay containerRef={containerRef} />);
    try {
      let run!: Promise<void>;
      await act(async () => {
        run = director.play({ steps, snapshotSeq: 1, state: post });
      });
      expect([...useAnimationStore.getState().drawVeils.keys()], "no card is veiled for a flight that never starts").toEqual([]);
      expect(useAnimationStore.getState().flightVeiledObjectIds.size, "no flight veil is held either").toBe(0);
      expect(document.querySelector("[data-hand-draw-flight]"), "the redraw does not fly").toBeNull();
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(useAnimationStore.getState().activeStep, "the draw adds no wait").toBeNull();
      await act(async () => { await run; });
    } finally {
      unmount();
      useMultiplayerStore.setState({ activePlayerId: null });
    }
  });

  it("F2: plays no redraw flight into a departing review row when the post-state is BottomCards", async () => {
    vi.useFakeTimers();
    useUiStore.setState({ handFilter: "none" });
    useMultiplayerStore.setState({ activePlayerId: 1 });
    const oldHand = [201, 202, 203, 204, 205, 206, 207];
    const newHand = [101, 102, 103, 104, 105, 106, 107];
    const libraryCards = newHand.map((id) => ({
      ...gameObjectFactory.land().withId(id).named(id === newHand[0] ? "Dandân" : "Island").ownedBy(1).inLibrary().build(),
      display_visible_to_viewer: false,
    }));
    const handCards = newHand.map((id) => ({
      ...gameObjectFactory.land().withId(id).named(id === newHand[0] ? "Dandân" : "Island").ownedBy(1).inHand().build(),
      display_visible_to_viewer: true,
    }));
    const pre = gameStateFactory
      .withPlayers({ id: 0, hand: [], library: [] }, { id: 1, hand: oldHand, library: newHand })
      .withObjects(...libraryCards)
      .waitingFor({
        type: "MulliganDecision",
        data: {
          pending: [{ player: 0, mulligan_count: 0, phase: { type: "Declare" } }],
          free_first_mulligan: false,
          declared: [{ player: 1, mulligan_count: 0, kind: { type: "Regular" } }],
        },
      })
      .build();
    const post = gameStateFactory
      .withPlayers({ id: 0, hand: [], library: [] }, { id: 1, hand: newHand, library: [] })
      .withObjects(...handCards)
      .waitingFor({
        type: "MulliganDecision",
        data: {
          pending: [{
            player: 1, mulligan_count: 1,
            phase: { type: "BottomCards", count: 7, then: { type: "Keep" } },
          }],
          free_first_mulligan: false,
          declared: [],
        },
      })
      .build();
    const events: GameEvent[] = newHand.flatMap((object_id, index): GameEvent[] => [
      { type: "ZoneChanged", data: { object_id, from: "Library", to: "Hand" } },
      { type: "CardDrawn", data: { object_id, player_id: 1, nth_in_turn: index + 1, nth_in_step: index + 1 } },
    ]);
    const steps = normalizeEvents(events, { preEventState: pre, postEventState: post });
    expect(steps).toHaveLength(1);
    expect(steps[0].effects).toHaveLength(newHand.length);

    // The departing Declare row is on screen and laid out, so measuring it
    // would pose and fly the redraw.
    const panel = document.createElement("div");
    panel.setAttribute("data-mulligan-panel", "open");
    const review = document.createElement("div");
    review.setAttribute("data-draw-review-hand", "1");
    Object.defineProperty(review, "offsetWidth", { configurable: true, value: 800 });
    Object.defineProperty(review, "offsetHeight", { configurable: true, value: 280 });
    review.getBoundingClientRect = () => new DOMRect(100, 200, 800, 280);
    const sample = document.createElement("div");
    sample.setAttribute("data-draw-hand-card", String(newHand[0]));
    Object.defineProperty(sample, "offsetWidth", { configurable: true, value: 120 });
    Object.defineProperty(sample, "offsetHeight", { configurable: true, value: 168 });
    review.append(sample);
    panel.append(review);
    document.body.append(panel);
    vi.spyOn(HTMLElement.prototype, "getBoundingClientRect").mockImplementation(function (this: HTMLElement) {
      if (this === review) return new DOMRect(100, 200, 800, 280);
      const row = this.parentElement;
      if (row?.style.position === "absolute" && row.parentElement === panel) {
        const index = [...row.children].indexOf(this);
        Object.defineProperty(this, "offsetWidth", { configurable: true, value: 120 });
        Object.defineProperty(this, "offsetHeight", { configurable: true, value: 168 });
        return new DOMRect(100 + index * 84, 200, 120, 168);
      }
      return new DOMRect(0, 0, 0, 0);
    });

    act(() => {
      useGameStore.setState({ gameState: pre, gameMode: "online", lastCommittedSeq: 0 });
    });
    const { unmount } = render(<AnimationOverlay containerRef={containerRef} />);
    try {
      let run!: Promise<void>;
      await act(async () => {
        run = director.play({ steps, snapshotSeq: 1, state: post });
      });
      expect([...useAnimationStore.getState().drawVeils.keys()], "no card is veiled for a flight that never starts").toEqual([]);
      expect(useAnimationStore.getState().flightVeiledObjectIds.size, "no flight veil is held either").toBe(0);
      expect(document.querySelector("[data-hand-draw-flight]"), "the redraw does not fly").toBeNull();
      await act(async () => { await vi.advanceTimersByTimeAsync(0); });
      expect(useAnimationStore.getState().activeStep, "the draw adds no wait").toBeNull();
      await act(async () => { await run; });
    } finally {
      unmount();
      useMultiplayerStore.setState({ activePlayerId: null });
    }
  });
});
