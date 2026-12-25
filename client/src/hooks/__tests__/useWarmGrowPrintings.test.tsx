import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ObjectId } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../test/factories/gameStateFactory.ts";
import { useWarmGrowPrintings } from "../useWarmGrowPrintings.ts";

const warm = vi.hoisted(() => vi.fn<(objectId: ObjectId) => void>());

vi.mock("../../animation/growEligibility.ts", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../animation/growEligibility.ts")>()),
  warmGrowPrintings: warm,
}));

const motion = vi.hoisted(() => ({ reduced: false }));
vi.mock("framer-motion", async (importOriginal) => ({
  ...(await importOriginal<typeof import("framer-motion")>()),
  useReducedMotion: () => motion.reduced,
}));

function setReducedMotion(matches: boolean): void {
  Object.defineProperty(window, "matchMedia", {
    configurable: true,
    writable: true,
    value: (query: string) => ({
      matches,
      media: query,
      onchange: null,
      addListener: () => {},
      removeListener: () => {},
      addEventListener: () => {},
      removeEventListener: () => {},
      dispatchEvent: () => false,
    }),
  });
}

beforeEach(() => {
  warm.mockReset();
  motion.reduced = false;
  setReducedMotion(false);
  usePreferencesStore.setState({
    battlefieldCardDisplay: "art_crop",
    animationSpeedMultiplier: 1,
    cardAnimationStyle: "webgl",
  });
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
});

describe("useWarmGrowPrintings", () => {
  it("warms the printings of cards in the hand and on the stack only", () => {
    const hand = buildGameObject({ id: 1, zone: "Hand", display_visible_to_viewer: true });
    const stack = buildGameObject({ id: 2, zone: "Stack", display_visible_to_viewer: true });
    const battlefield = buildGameObject({ id: 3, zone: "Battlefield" });
    const graveyard = buildGameObject({ id: 4, zone: "Graveyard" });
    const library = buildGameObject({ id: 5, zone: "Library" });
    const exile = buildGameObject({ id: 6, zone: "Exile" });
    const command = buildGameObject({ id: 7, zone: "Command" });
    useGameStore.setState({
      gameState: buildGameState({
        objects: buildObjectMap(hand, stack, battlefield, graveyard, library, exile, command),
      }),
    });

    renderHook(() => useWarmGrowPrintings());

    expect(warm.mock.calls.map(([id]) => id)).toEqual([1, 2]);
  });

  it("warms nothing when the battlefield shows full cards", () => {
    usePreferencesStore.setState({ battlefieldCardDisplay: "full_card" });
    const hand = buildGameObject({ id: 1, zone: "Hand" });
    const stack = buildGameObject({ id: 2, zone: "Stack" });
    useGameStore.setState({
      gameState: buildGameState({ objects: buildObjectMap(hand, stack) }),
    });

    renderHook(() => useWarmGrowPrintings());

    expect(warm).not.toHaveBeenCalled();
  });

  it("warms only the newly arrived cards when the objects change", () => {
    const hand = buildGameObject({ id: 1, zone: "Hand", display_visible_to_viewer: true });
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand) }) });
    renderHook(() => useWarmGrowPrintings());
    expect(warm.mock.calls.map(([id]) => id)).toEqual([1]);

    warm.mockClear();
    const handAgain = buildGameObject({ id: 1, zone: "Hand", display_visible_to_viewer: true });
    const stack = buildGameObject({ id: 2, zone: "Stack", display_visible_to_viewer: true });
    const battlefield = buildGameObject({ id: 3, zone: "Battlefield" });
    act(() => {
      useGameStore.setState({
        gameState: buildGameState({ objects: buildObjectMap(handAgain, stack, battlefield) }),
      });
    });

    expect(warm.mock.calls.map(([id]) => id)).toEqual([2]);
  });

  it("does not warm a named hand card that is not visible, and warms it once it is", () => {
    const hidden = buildGameObject({
      id: 1, name: "Hidden Creature", zone: "Hand", display_visible_to_viewer: false,
    });
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hidden) }) });
    renderHook(() => useWarmGrowPrintings());
    expect(warm).not.toHaveBeenCalled();

    const shown = buildGameObject({
      id: 1, name: "Hidden Creature", zone: "Hand", display_visible_to_viewer: true,
    });
    act(() => {
      useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(shown) }) });
    });
    expect(warm.mock.calls.map(([id]) => id)).toEqual([1]);
  });

  it.each(["OS reduced motion", "app reduced motion", "zero animation speed"] as const)(
    "warms nothing under %s",
    (mode) => {
      if (mode === "OS reduced motion") setReducedMotion(true);
      if (mode === "app reduced motion") motion.reduced = true;
      if (mode === "zero animation speed") usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      const hand = buildGameObject({ id: 1, zone: "Hand", display_visible_to_viewer: true });
      useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand) }) });

      renderHook(() => useWarmGrowPrintings());

      expect(warm).not.toHaveBeenCalled();
    },
  );

  it("still warms with the Classic card animation style", () => {
    usePreferencesStore.setState({ cardAnimationStyle: "classic" });
    const hand = buildGameObject({ id: 1, zone: "Hand", display_visible_to_viewer: true });
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand) }) });

    renderHook(() => useWarmGrowPrintings());

    expect(warm.mock.calls.map(([id]) => id)).toEqual([1]);
  });
});
