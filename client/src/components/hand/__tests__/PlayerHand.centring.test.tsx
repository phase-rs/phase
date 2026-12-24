import { act, cleanup, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const centring = vi.hoisted(() => ({ centre: vi.fn() }));
vi.mock("../../../hooks/useBandCentring.ts", () => ({ centreBandWithHand: () => centring.centre() }));

import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { PlayerHand } from "../PlayerHand.tsx";

const CARDS = [401, 402, 403, 404].map((id) => gameObjectFactory.withId(id).inHand().named(`Card ${id}`).build());
const stateWith = (hand: number[]) => gameStateFactory
  .withPlayers({ id: 0, hand }, 1)
  .withObjects(...CARDS)
  .activePlayer(0).inPhase("PreCombatMain").priority(0)
  .build();

describe("PlayerHand centring", () => {
  beforeEach(() => {
    Object.defineProperty(window, "innerWidth", { configurable: true, value: 1440 });
    centring.centre.mockClear();
  });
  afterEach(() => {
    cleanup();
    useGameStore.setState({ gameMode: null, gameState: null, waitingFor: null, legalActionsByObject: {} });
  });

  it("is asked for in the render that shows other cards, and not for a new order", () => {
    const show = (hand: number[]) => {
      const state = stateWith(hand);
      useGameStore.setState({ gameMode: "local", gameState: state, waitingFor: state.waiting_for });
    };
    show([401, 402]);
    const { container } = render(<PlayerHand slimBar />);
    centring.centre.mockClear();
    // The new card is already in the row when the hand asks.
    const shown: number[] = [];
    centring.centre.mockImplementation(() => { shown.push(container.querySelectorAll("[data-hand-card]").length); });

    act(() => show([401, 402, 403]));
    expect(shown).toEqual([3]);
    act(() => show([402, 401, 403]));
    expect(shown).toEqual([3]);
    act(() => show([402, 401]));
    expect(shown).toHaveLength(2);
    // As many cards, but others: a hand thrown away and drawn anew.
    act(() => show([403, 404]));
    expect(shown).toHaveLength(3);
  });

  it("is asked for when a card goes from the hand straight to the castable cards beside it", () => {
    const first = stateWith([401, 402]);
    useGameStore.setState({ gameMode: "local", gameState: first, waitingFor: first.waiting_for });
    const { container } = render(<PlayerHand slimBar />);
    centring.centre.mockClear();
    const next = stateWith([402]);
    next.players[0].graveyard = [401];
    next.objects[401] = { ...next.objects[401], zone: "Graveyard" };
    act(() => useGameStore.setState({
      gameState: next, legalActionsByObject: { 401: [{ type: "CastSpell", data: { object_id: 401, card_id: 401, targets: [] } }] },
    }));
    expect(container.querySelector("[data-zone-fan-card]")).not.toBeNull();
    expect(centring.centre).toHaveBeenCalledOnce();
  });

  it("is left to the row's own glide when cards do not move", () => {
    const { animationSpeedMultiplier } = usePreferencesStore.getState();
    try {
      usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      const first = stateWith([401, 402]);
      useGameStore.setState({ gameMode: "local", gameState: first, waitingFor: first.waiting_for });
      render(<PlayerHand slimBar />);
      act(() => useGameStore.setState({ gameState: stateWith([401, 402, 403]) }));
      expect(centring.centre).not.toHaveBeenCalled();
      // The row may still be on its way when motion comes back: it is not taken out of its glide.
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier: 1 }));
      expect(centring.centre).not.toHaveBeenCalled();
    } finally {
      usePreferencesStore.setState({ animationSpeedMultiplier });
    }
  });
});
