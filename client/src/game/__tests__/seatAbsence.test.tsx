import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { gameStateFactory } from "../../test/factories/gameStateFactory";
import { setGameStoreForTest } from "../../test/helpers/gameStoreHelpers";
import { playerToastKey, useMultiplayerStore } from "../../stores/multiplayerStore";
import { useGameStore } from "../../stores/gameStore";
import { absentSeat, clearSeatAbsence, useClearEndedAbsences } from "../seatAbsence";

function away(seat: number) {
  const store = useMultiplayerStore.getState();
  store.setPlayerDisconnected(seat);
  store.showToast(`seat ${seat} is away`, { countdownSeconds: 120, key: playerToastKey(seat) });
}

const awaited = () => [...useMultiplayerStore.getState().disconnectedPlayers].sort();
const countdowns = () => [...useMultiplayerStore.getState().toasts.keys()].sort();

/** A table of `seats` seats with `eliminated` of them out. */
function table(seats: number, eliminated: number[], winner?: number) {
  const base = gameStateFactory.build();
  const players = Array.from({ length: seats }, (_, id) => ({ ...base.players[0], id }));
  const gameState = { ...base, players, eliminated_players: eliminated };
  setGameStoreForTest(
    winner === undefined
      ? { gameState }
      : { gameState, waitingFor: { type: "GameOver", data: { winner } } },
  );
}

beforeEach(() => {
  table(4, []);
});

afterEach(() => {
  cleanup();
  useMultiplayerStore.setState({ disconnectedPlayers: new Set(), toasts: new Map() });
  useGameStore.setState({ gameState: null, waitingFor: null });
});

describe("the seat a notice names", () => {
  it("is the one the server names, for a player or a watcher", () => {
    expect(absentSeat(2, 0)).toBe(2);
    expect(absentSeat(3, null)).toBe(3);
  });

  it("is the other seat when the server names none", () => {
    expect(absentSeat(undefined, 0)).toBe(1);
    expect(absentSeat(undefined, 1)).toBe(0);
  });
});

describe("two seats away at once", () => {
  it("keeps waiting for one when the other comes back", () => {
    away(1);
    away(2);
    expect(clearSeatAbsence(1)).toBe(true);
    expect(awaited()).toEqual([2]);
    expect(countdowns()).toEqual([playerToastKey(2)]);
    expect(clearSeatAbsence(2)).toBe(false);
  });
});

describe("useClearEndedAbsences", () => {
  it("drops the knocked-out seat's countdown and keeps the other", () => {
    const onNone = vi.fn();
    away(1);
    away(2);
    renderHook(() => useClearEndedAbsences("game", onNone));
    expect(awaited()).toEqual([1, 2]);

    act(() => table(4, [2]));
    expect(awaited()).toEqual([1]);
    expect(countdowns()).toEqual([playerToastKey(1)]);
    expect(onNone).not.toHaveBeenCalled();

    act(() => table(4, [1, 2]));
    expect(countdowns()).toEqual([]);
    expect(onNone).toHaveBeenCalledOnce();
  });

  it("drops a countdown raised for a seat that is already out", () => {
    const onNone = vi.fn();
    table(4, [3]);
    renderHook(() => useClearEndedAbsences("game", onNone));
    act(() => away(3));
    expect(awaited()).toEqual([]);
    expect(onNone).toHaveBeenCalledOnce();
  });

  it("shows the countdown again for a seat a takeback puts back in", () => {
    const onNone = vi.fn();
    away(3);
    renderHook(() => useClearEndedAbsences("game", onNone));
    act(() => table(4, [3]));
    expect(countdowns()).toEqual([]);

    // The restored state arrives, then the server's new notice.
    act(() => table(4, []));
    act(() => away(3));
    expect(awaited()).toEqual([3]);
    expect(countdowns()).toEqual([playerToastKey(3)]);
    act(() => {
      expect(clearSeatAbsence(3)).toBe(false);
    });
    expect(countdowns()).toEqual([]);
  });

  it("drops every countdown when the game ends", () => {
    const onNone = vi.fn();
    away(1);
    away(3);
    renderHook(() => useClearEndedAbsences("game", onNone));
    // Neither awaited seat was knocked out: the end alone drops both.
    act(() => table(4, [2], 0));
    expect(countdowns()).toEqual([]);
    expect(onNone).toHaveBeenCalledOnce();
  });

  it("drops a countdown when the page moves to another game", () => {
    const onNone = vi.fn();
    away(2);
    const { rerender } = renderHook(({ game }) => useClearEndedAbsences(game, onNone), {
      initialProps: { game: "first" },
    });
    expect(awaited()).toEqual([2]);
    rerender({ game: "second" });
    expect(awaited()).toEqual([]);
    expect(countdowns()).toEqual([]);
    expect(onNone).toHaveBeenCalled();
  });

  it("keeps the countdown for a match loser between two-player games", () => {
    const onNone = vi.fn();
    away(1);
    renderHook(() => useClearEndedAbsences("game", onNone));
    act(() => table(2, [1]));
    expect(awaited()).toEqual([1]);
    expect(onNone).not.toHaveBeenCalled();
  });
});
