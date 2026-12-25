import { act, cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { EMPTY_LEGAL_ACTIONS, type EngineSnapshot } from "../../adapter/types";
import { gameStateFactory } from "../../test/factories/gameStateFactory";
import { setGameStoreForTest } from "../../test/helpers/gameStoreHelpers";
import { playerToastKey, useMultiplayerStore } from "../../stores/multiplayerStore";
import { useGameStore } from "../../stores/gameStore";
import {
  absentSeat,
  clearAbsenceOnReturn,
  clearSeatAbsence,
  raiseSeatAbsence,
  useClearEndedAbsences,
} from "../seatAbsence";

/** The last state received before a notice: `seats` seats, `eliminated` of them out. */
function received(eliminated: number[], seats = 4): EngineSnapshot {
  const base = gameStateFactory.build();
  const players = Array.from({ length: seats }, (_, id) => ({ ...base.players[0], id }));
  const state = { ...base, players, eliminated_players: eliminated };
  return { state, legalResult: EMPTY_LEGAL_ACTIONS, seq: 1 };
}

function away(seat: number, newest?: EngineSnapshot) {
  raiseSeatAbsence(seat, newest);
  const store = useMultiplayerStore.getState();
  store.showToast(`seat ${seat} is away`, { countdownSeconds: 120, key: playerToastKey(seat) });
}

const awaited = () => [...useMultiplayerStore.getState().disconnectedPlayers].sort();
const countdowns = () => [...useMultiplayerStore.getState().toasts.keys()].sort();

/** The board: `seats` seats with `eliminated` of them out. */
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
  useMultiplayerStore.setState({
    disconnectedPlayers: new Set(),
    absenceBaselines: new Map(),
    toasts: new Map(),
  });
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
    clearSeatAbsence(1);
    expect(awaited()).toEqual([2]);
    expect(countdowns()).toEqual([playerToastKey(2)]);
    clearSeatAbsence(2);
    expect(awaited()).toEqual([]);
  });
});

describe("a seat that comes back", () => {
  it("ends only its own wait in a running game", () => {
    away(1, received([]));
    away(2, received([]));
    expect(clearAbsenceOnReturn(2, received([3]))).toBe(true);
    expect(awaited()).toEqual([1]);
    expect(countdowns()).toEqual([playerToastKey(1)]);
    expect(clearAbsenceOnReturn(1, received([3]))).toBe(false);
  });

  it.each([
    { returning: 2, why: "a renumbered seat's" },
    { returning: 3, why: "an awaited seat's" },
  ])("ends every wait from before the game: $why return", ({ returning }) => {
    away(1);
    away(3);
    expect(clearAbsenceOnReturn(returning)).toBe(false);
    expect(awaited()).toEqual([]);
    expect(countdowns()).toEqual([]);
  });

  it("ends every wait from before this viewer's own reconnect, and no later one", () => {
    away(1, received([]));
    away(2, received([]));
    useMultiplayerStore.getState().doubtAbsences();
    away(3, received([]));
    expect(clearAbsenceOnReturn(2)).toBe(true);
    expect(awaited()).toEqual([3]);
  });

  it("ends the wait for a seat knocked out by then, which the server may never report", () => {
    away(2, received([]));
    away(3, received([]));
    // Received, and not on the board yet.
    expect(clearAbsenceOnReturn(3, received([0, 2]))).toBe(false);
    expect(countdowns()).toEqual([]);
  });

  it("keeps the wait for a seat that was already out when announced", () => {
    // Only the AI seats, 2 and 4, play on.
    away(1, received([0, 1, 3], 5));
    away(3, received([0, 1, 3], 5));
    expect(clearAbsenceOnReturn(1, received([0, 1, 3], 5))).toBe(true);
    expect(awaited()).toEqual([3]);
  });

  it("goes by the latest notice for a seat, as after a takeback", () => {
    away(1, received([0, 1, 3], 5));
    away(3, received([0, 1, 3], 5));
    away(3, received([0], 5));
    expect(clearAbsenceOnReturn(1, received([0, 3], 5))).toBe(false);
  });

  it("trusts a wait again once the server repeats it after the reconnect", () => {
    away(1, received([]));
    useMultiplayerStore.getState().doubtAbsences();
    away(1, received([]));
    expect(clearAbsenceOnReturn(2)).toBe(true);
    expect(awaited()).toEqual([1]);
  });

  it("leaves the waits of a running game alone when nobody awaited it", () => {
    // This viewer's own connection was down when seat 2 left.
    away(3, received([]));
    expect(clearAbsenceOnReturn(2)).toBe(true);
    expect(awaited()).toEqual([3]);
    expect(countdowns()).toEqual([playerToastKey(3)]);
  });
});

describe("useClearEndedAbsences", () => {
  it.each([
    { why: "this viewer plays on", before: [], after: [3] },
    { why: "only AI seats play on", before: [0], after: [0, 3] },
  ])("keeps a knocked-out seat's countdown for the server to end: $why", ({ before, after }) => {
    const onNone = vi.fn();
    table(4, before);
    away(3, received(before));
    renderHook(() => useClearEndedAbsences("game", onNone));
    act(() => table(4, after));
    // This viewer goes out next, if not out yet: only AI seats are left.
    act(() => table(4, [0, 3]));
    expect(awaited()).toEqual([3]);
    expect(countdowns()).toEqual([playerToastKey(3)]);
    expect(onNone).not.toHaveBeenCalled();

    act(() => table(4, [0, 3], 1));
    expect(countdowns()).toEqual([]);
    expect(onNone).toHaveBeenCalledOnce();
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
