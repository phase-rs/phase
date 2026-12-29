import { act, cleanup, render } from "@testing-library/react";
import { useEffect } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { CompanionInfo, GameAction } from "../../../adapter/types.ts";

const centring = vi.hoisted(() => ({ centre: vi.fn() }));
vi.mock("../../../hooks/useBandCentring.ts", () => ({ centreBandWithHand: () => centring.centre() }));

import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { setGameStoreForTest } from "../../../test/helpers/gameStoreHelpers.ts";
import { PlayerHand } from "../PlayerHand.tsx";

const CARDS = [401, 402, 403, 404].map((id) => gameObjectFactory.withId(id).inHand().named(`Card ${id}`).build());
const stateWith = (hand: number[]) => gameStateFactory
  .withPlayers({ id: 0, hand }, 1)
  .withObjects(...CARDS)
  .activePlayer(0).inPhase("PreCombatMain").priority(0)
  .build();
// Flashback and "cast from exile" cards: they appear as wings only through legal actions.
const GRAVEYARD_CARD = gameObjectFactory.withId(405).instant().inGraveyard().named("Think Twice").build();
const EXILE_CARD = gameObjectFactory.withId(406).creature(3, 3).inExile().named("Misthollow Griffin").build();
const cast = (id: number): GameAction => ({ type: "CastSpell", data: { object_id: id, card_id: id, targets: [] } });
const stateWithWings = ({ hand, graveyard = [], exile = [], companion }: {
  hand: number[];
  graveyard?: number[];
  exile?: number[];
  companion?: CompanionInfo;
}) => gameStateFactory
  .withPlayers({ id: 0, hand, graveyard, companion }, 1)
  .withObjects(...CARDS, GRAVEYARD_CARD, EXILE_CARD)
  .activePlayer(0).inPhase("PreCombatMain").priority(0)
  .build({ exile });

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
      setGameStoreForTest({ gameMode: "local", gameState: stateWith(hand) });
    };
    show([401, 402]);
    const { container } = render(<PlayerHand slimBar />);
    centring.centre.mockClear();
    // The new card is already in the row when the hand asks.
    const shown: number[] = [];
    centring.centre.mockImplementation(() => { shown.push(container.querySelectorAll("[data-hand-card]").length); });

    show([401, 402, 403]);
    expect(shown).toEqual([3]);
    show([402, 401, 403]);
    expect(shown).toEqual([3]);
    show([402, 401]);
    expect(shown).toHaveLength(2);
    // As many cards, but others: a hand thrown away and drawn anew.
    show([403, 404]);
    expect(shown).toHaveLength(3);
  });

  it("is asked for before the render's passive effects, so the row is placed before it is painted", () => {
    const order: string[] = [];
    // Ahead of the hand, so that its passive effect would run before one of the hand's.
    const Witness = () => {
      const held = useGameStore((s) => s.gameState?.players[0].hand.length);
      useEffect(() => { order.push("passive"); }, [held]);
      return null;
    };
    setGameStoreForTest({ gameMode: "local", gameState: stateWith([401, 402]) });
    render(<><Witness /><PlayerHand slimBar /></>);
    order.length = 0;
    centring.centre.mockImplementation(() => { order.push("centre"); });

    setGameStoreForTest({ gameState: stateWith([401, 402, 403]) });
    expect(order).toEqual(["centre", "passive"]);
  });

  it("is asked for when a card goes from the hand straight to the castable cards beside it", () => {
    setGameStoreForTest({ gameMode: "local", gameState: stateWith([401, 402]) });
    const { container } = render(<PlayerHand slimBar />);
    centring.centre.mockClear();
    const next = stateWith([402]);
    next.players[0].graveyard = [401];
    next.objects[401] = { ...next.objects[401], zone: "Graveyard" };
    setGameStoreForTest({
      gameState: next, legalActionsByObject: { 401: [cast(401)] },
    });
    expect(container.querySelector("[data-zone-fan-card]")).not.toBeNull();
    expect(centring.centre).toHaveBeenCalledOnce();
  });

  it("is asked for when a castable graveyard card loses its action, with the hand unchanged", () => {
    const state = stateWithWings({ hand: [401, 402], graveyard: [405] });
    setGameStoreForTest({ gameMode: "local", gameState: state, legalActionsByObject: { 405: [cast(405)] } });
    const { container } = render(<PlayerHand slimBar />);
    expect(container.querySelector("[data-zone-fan-card]")).not.toBeNull();
    centring.centre.mockClear();
    setGameStoreForTest({ gameState: state, legalActionsByObject: {} });
    expect(centring.centre).toHaveBeenCalledOnce();
  });

  it("is asked for when a castable exile card loses its action, with the hand unchanged", () => {
    const state = stateWithWings({ hand: [401, 402], exile: [406] });
    setGameStoreForTest({ gameMode: "local", gameState: state, legalActionsByObject: { 406: [cast(406)] } });
    const { container } = render(<PlayerHand slimBar />);
    expect(container.querySelector("[data-zone-fan-card]")).not.toBeNull();
    centring.centre.mockClear();
    setGameStoreForTest({ gameState: state, legalActionsByObject: {} });
    expect(centring.centre).toHaveBeenCalledOnce();
  });

  it("is asked for when the companion leaves the fan, with the hand unchanged", () => {
    const companion: CompanionInfo = { card: { card: { name: "Lurrus of the Dream-Den" }, count: 1 }, used: false };
    setGameStoreForTest({ gameMode: "local", gameState: stateWithWings({ hand: [401, 402], companion }) });
    const { container } = render(<PlayerHand slimBar />);
    expect(container.querySelector("[data-companion-fan-card]")).not.toBeNull();
    centring.centre.mockClear();
    setGameStoreForTest({ gameState: stateWithWings({ hand: [401, 402], companion: { ...companion, used: true } }) });
    expect(centring.centre).toHaveBeenCalledOnce();
  });

  it("is left to the row's own glide when cards do not move", () => {
    const { animationSpeedMultiplier } = usePreferencesStore.getState();
    try {
      usePreferencesStore.setState({ animationSpeedMultiplier: 0 });
      setGameStoreForTest({ gameMode: "local", gameState: stateWith([401, 402]) });
      render(<PlayerHand slimBar />);
      setGameStoreForTest({ gameState: stateWith([401, 402, 403]) });
      expect(centring.centre).not.toHaveBeenCalled();
      // The row may still be on its way when motion comes back: it is not taken out of its glide.
      act(() => usePreferencesStore.setState({ animationSpeedMultiplier: 1 }));
      expect(centring.centre).not.toHaveBeenCalled();
    } finally {
      usePreferencesStore.setState({ animationSpeedMultiplier });
    }
  });
});
