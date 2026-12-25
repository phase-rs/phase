import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { ObjectId } from "../../adapter/types.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { buildGameObject, buildObjectMap } from "../../test/factories/gameObjectFactory.ts";
import { buildGameState } from "../../test/factories/gameStateFactory.ts";
import { useWarmGrowPrintings } from "../useWarmGrowPrintings.ts";

const warm = vi.hoisted(() => vi.fn<(objectId: ObjectId) => void>());

vi.mock("../../animation/growEligibility.ts", () => ({
  warmGrowPrintings: warm,
}));

beforeEach(() => {
  warm.mockReset();
  usePreferencesStore.setState({ battlefieldCardDisplay: "art_crop" });
});

afterEach(() => {
  cleanup();
  useGameStore.getState().reset();
});

describe("useWarmGrowPrintings", () => {
  it("warms the printings of cards in the hand and on the stack only", () => {
    const hand = buildGameObject({ id: 1, zone: "Hand" });
    const stack = buildGameObject({ id: 2, zone: "Stack" });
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
    const hand = buildGameObject({ id: 1, zone: "Hand" });
    useGameStore.setState({ gameState: buildGameState({ objects: buildObjectMap(hand) }) });
    renderHook(() => useWarmGrowPrintings());
    expect(warm.mock.calls.map(([id]) => id)).toEqual([1]);

    warm.mockClear();
    const handAgain = buildGameObject({ id: 1, zone: "Hand" });
    const stack = buildGameObject({ id: 2, zone: "Stack" });
    const battlefield = buildGameObject({ id: 3, zone: "Battlefield" });
    act(() => {
      useGameStore.setState({
        gameState: buildGameState({ objects: buildObjectMap(handAgain, stack, battlefield) }),
      });
    });

    expect(warm.mock.calls.map(([id]) => id)).toEqual([2]);
  });
});
