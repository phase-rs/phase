import { cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { WaitingFor } from "../../adapter/types";
import { buildGameState, gameStateFactory } from "../../test/factories/gameStateFactory";
import { setGameStoreForTest } from "../../test/helpers/gameStoreHelpers";
import { playerToastKey, useMultiplayerStore } from "../../stores/multiplayerStore";
import { useGameStore } from "../../stores/gameStore";
import { applyAwaitedSeats, useClearEndedAbsences } from "../seatAbsence";

const message = (seat: number) => `seat ${seat} is away`;

function replace(seats: [playerId: number, graceSeconds: number][], toastMessage = message) {
  return applyAwaitedSeats(
    seats.map(([playerId, graceSeconds]) => ({ playerId, graceSeconds })),
    toastMessage,
  );
}

const awaited = () => [...useMultiplayerStore.getState().disconnectedPlayers].sort();
const countdowns = () => [...useMultiplayerStore.getState().toasts.keys()].sort();
const toastOf = (seat: number) => useMultiplayerStore.getState().toasts.get(playerToastKey(seat));

const PRIORITY: WaitingFor = { type: "Priority", data: { player: 0 } };

function table(seats: number, waitingFor: WaitingFor = PRIORITY) {
  const base = gameStateFactory.build();
  const players = Array.from({ length: seats }, (_, id) => ({ ...base.players[0], id }));
  const gameState = { ...base, players, eliminated_players: [], waiting_for: waitingFor };
  setGameStoreForTest({ gameState, waitingFor });
  return gameState;
}

function betweenGames() {
  const waitingFor: WaitingFor = {
    type: "BetweenGamesSideboard",
    data: {
      player: 0,
      game_number: 2,
      score: { p0_wins: 1, p1_wins: 0, draws: 0 },
      min_main_deck_size: 60,
      max_sideboard_size: 15,
    },
  };
  const gameState = buildGameState({
    match_phase: "BetweenGames",
    match_score: { p0_wins: 1, p1_wins: 0, draws: 0 },
    waiting_for: waitingFor,
    eliminated_players: [1],
  });
  setGameStoreForTest({ gameState, waitingFor });
  return gameState;
}

beforeEach(() => {
  table(4);
});

afterEach(() => {
  cleanup();
  useMultiplayerStore.setState({ disconnectedPlayers: new Set(), toasts: new Map() });
  useGameStore.setState({ gameState: null, waitingFor: null });
});

describe("the server's awaited-seat list", () => {
  it("marks every listed seat and gives each its own countdown", () => {
    const before = Date.now();
    expect(replace([[1, 60], [2, 90]])).toBe(true);
    expect(awaited()).toEqual([1, 2]);
    expect(countdowns()).toEqual([playerToastKey(1), playerToastKey(2)]);
    expect(toastOf(1)?.message).toBe("seat 1 is away");
    expect(toastOf(2)?.showCountdown).toBe(true);
    expect(toastOf(2)?.expiresAt).toBeGreaterThanOrEqual(before + 90_000);
  });

  it("replaces the list, never adds to it", () => {
    replace([[1, 60], [2, 60]]);
    expect(replace([[3, 60]])).toBe(true);
    expect(awaited()).toEqual([3]);
    expect(countdowns()).toEqual([playerToastKey(3)]);
    expect(replace([])).toBe(false);
    expect(awaited()).toEqual([]);
    expect(countdowns()).toEqual([]);
  });

  it("leaves toasts of other kinds alone", () => {
    useMultiplayerStore.getState().showToast("connection warning");
    replace([[1, 60]]);
    expect(countdowns()).toEqual(["generic", playerToastKey(1)]);
    replace([]);
    expect(countdowns()).toEqual(["generic"]);
  });

  it("keeps a toast whose countdown already ends within 2 s of the given time", () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(10_000);
      replace([[1, 60]]);
      const toast = toastOf(1);
      expect(toast?.expiresAt).toBe(70_000);

      vi.advanceTimersByTime(1_000);
      replace([[1, 59]]);
      expect(toastOf(1)).toBe(toast);

      replace([[1, 56]]);
      expect(toastOf(1)?.expiresAt).toBe(67_000);
    } finally {
      vi.useRealTimers();
    }
  });
});

it("still waits for a seat with no seconds left, but shows no countdown", () => {
  expect(replace([[1, 0], [2, 60]])).toBe(true);
  expect(awaited()).toEqual([1, 2]);
  expect(countdowns()).toEqual([playerToastKey(2)]);
});

it("ends a running countdown at once when its seat has no seconds left, and still waits for the seat", () => {
  replace([[1, 60], [2, 60]]);
  const other = toastOf(2);
  expect(replace([[1, 0], [2, 60]])).toBe(true);
  expect(awaited()).toEqual([1, 2]);
  expect(countdowns()).toEqual([playerToastKey(2)]);
  expect(toastOf(2)).toBe(other);
});

it("names the seat in a running countdown once its name is known", () => {
  replace([[1, 60]]);
  replace([[1, 60]], () => "Ann is away");
  expect(toastOf(1)?.message).toBe("Ann is away");
});

describe("useClearEndedAbsences", () => {
  it("keeps a countdown through BetweenGamesSideboard until the awaited list empties", () => {
    const onNone = vi.fn();
    table(2);
    replace([[1, 120]]);
    renderHook(() => useClearEndedAbsences("game", onNone));
    betweenGames();
    expect(awaited()).toEqual([1]);
    expect(countdowns()).toEqual([playerToastKey(1)]);
    expect(onNone).not.toHaveBeenCalled();

    replace([]);
    expect(awaited()).toEqual([]);
    expect(countdowns()).toEqual([]);
    expect(onNone).not.toHaveBeenCalled();
  });

  it("ends a countdown when the match ends after BetweenGamesSideboard", () => {
    const onNone = vi.fn();
    table(2);
    replace([[1, 120]]);
    renderHook(() => useClearEndedAbsences("game", onNone));
    const state = betweenGames();
    setGameStoreForTest({
      gameState: { ...state, waiting_for: { type: "GameOver", data: { winner: 0 } } },
      waitingFor: { type: "GameOver", data: { winner: 0 } },
    });
    expect(awaited()).toEqual([]);
    expect(countdowns()).toEqual([]);
    expect(onNone).toHaveBeenCalledOnce();
  });

  it.each([2, 4])("drops every countdown when a %i-player game ends", (seats) => {
    const onNone = vi.fn();
    table(seats);
    replace([[1, 120]]);
    renderHook(() => useClearEndedAbsences("game", onNone));
    expect(countdowns()).toEqual([playerToastKey(1)]);

    setGameStoreForTest({
      gameState: buildGameState({ waiting_for: { type: "GameOver", data: { winner: 0 } } }),
      waitingFor: { type: "GameOver", data: { winner: 0 } },
    });
    expect(awaited()).toEqual([]);
    expect(countdowns()).toEqual([]);
    expect(onNone).toHaveBeenCalledOnce();
  });

  it("drops a countdown when the page moves to another game", () => {
    const onNone = vi.fn();
    replace([[2, 120]]);
    const { rerender } = renderHook(({ game }) => useClearEndedAbsences(game, onNone), {
      initialProps: { game: "first" },
    });
    expect(awaited()).toEqual([2]);
    rerender({ game: "second" });
    expect(awaited()).toEqual([]);
    expect(countdowns()).toEqual([]);
    expect(onNone).toHaveBeenCalled();
  });
});
