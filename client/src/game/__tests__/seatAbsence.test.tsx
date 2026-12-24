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

/** The last state received before a notice: a table of four, `eliminated` out. */
function received(seq: number, eliminated: number[]): EngineSnapshot {
  const base = gameStateFactory.build();
  const players = Array.from({ length: 4 }, (_, id) => ({ ...base.players[0], id }));
  const state = { ...base, players, eliminated_players: eliminated };
  return { state, legalResult: EMPTY_LEGAL_ACTIONS, seq };
}

function away(seat: number, newest?: EngineSnapshot) {
  raiseSeatAbsence(seat, newest);
  const store = useMultiplayerStore.getState();
  store.showToast(`seat ${seat} is away`, { countdownSeconds: 120, key: playerToastKey(seat) });
}

const awaited = () => [...useMultiplayerStore.getState().disconnectedPlayers].sort();
const countdowns = () => [...useMultiplayerStore.getState().toasts.keys()].sort();

/** The last board seq; each commit takes the next unless a test names one. */
let committed = 0;

/** The board: `seats` seats with `eliminated` of them out, committed at `seq`. */
function table(seats: number, eliminated: number[], winner?: number, seq = ++committed) {
  const base = gameStateFactory.build();
  const players = Array.from({ length: seats }, (_, id) => ({ ...base.players[0], id }));
  const gameState = { ...base, players, eliminated_players: eliminated };
  setGameStoreForTest(
    winner === undefined
      ? { gameState, lastCommittedSeq: seq }
      : { gameState, lastCommittedSeq: seq, waitingFor: { type: "GameOver", data: { winner } } },
  );
}

beforeEach(() => {
  committed = 0;
  useMultiplayerStore.setState({ activePlayerId: 0 });
  table(4, []);
});

afterEach(() => {
  cleanup();
  useMultiplayerStore.setState({
    disconnectedPlayers: new Set(),
    absenceBaselines: new Map(),
    toasts: new Map(),
    activePlayerId: null,
  });
  useGameStore.setState({ gameState: null, waitingFor: null, lastCommittedSeq: 0 });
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

describe("a seat that comes back", () => {
  it("ends only its own wait in a running game", () => {
    away(1, received(5, []));
    away(2, received(5, []));
    expect(clearAbsenceOnReturn(2)).toBe(true);
    expect(awaited()).toEqual([1]);
    expect(countdowns()).toEqual([playerToastKey(1)]);
    expect(clearAbsenceOnReturn(1)).toBe(false);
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
    away(1, received(5, []));
    away(2, received(5, []));
    useMultiplayerStore.getState().doubtAbsences();
    away(3, received(6, []));
    expect(clearAbsenceOnReturn(2)).toBe(true);
    expect(awaited()).toEqual([3]);
  });

  it("ends the wait for a seat knocked out by then, which the server may never report", () => {
    away(2, received(5, []));
    away(3, received(5, []));
    // Received, and not on the board yet.
    expect(clearAbsenceOnReturn(3, received(6, [0, 2]))).toBe(false);
    expect(countdowns()).toEqual([]);
  });

  it("keeps the wait for a seat that was already out when announced", () => {
    away(1, received(5, []));
    away(3, received(5, [0, 3]));
    expect(clearAbsenceOnReturn(1, received(6, [0, 3]))).toBe(true);
    expect(awaited()).toEqual([3]);
  });

  it("trusts a wait again once the server repeats it after the reconnect", () => {
    away(1, received(5, []));
    useMultiplayerStore.getState().doubtAbsences();
    away(1, received(6, []));
    expect(clearAbsenceOnReturn(2)).toBe(true);
    expect(awaited()).toEqual([1]);
  });

  it("leaves the waits of a running game alone when nobody awaited it", () => {
    // This viewer's own connection was down when seat 2 left.
    away(3, received(5, []));
    expect(clearAbsenceOnReturn(2)).toBe(true);
    expect(awaited()).toEqual([3]);
    expect(countdowns()).toEqual([playerToastKey(3)]);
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

  it("keeps a countdown raised while the board lags behind a takeback", () => {
    const onNone = vi.fn();
    // The board still shows seat 3 out; the state received since has it back in.
    table(4, [3], undefined, 5);
    renderHook(() => useClearEndedAbsences("game", onNone));
    act(() => away(3, received(6, [])));
    expect(awaited()).toEqual([3]);

    act(() => table(4, [], undefined, 6));
    expect(awaited()).toEqual([3]);
    expect(onNone).not.toHaveBeenCalled();

    act(() => table(4, [3], undefined, 7));
    expect(awaited()).toEqual([]);
    expect(countdowns()).toEqual([]);
    expect(onNone).toHaveBeenCalledOnce();
  });

  it("keeps a countdown for a seat that was already out, until the game ends", () => {
    const onNone = vi.fn();
    // Only AI seats play on: the server still waits for the knocked-out seat.
    table(4, [3], undefined, 5);
    renderHook(() => useClearEndedAbsences("game", onNone));
    act(() => away(3, received(5, [3])));
    act(() => table(4, [3], undefined, 6));
    expect(awaited()).toEqual([3]);
    expect(countdowns()).toEqual([playerToastKey(3)]);
    expect(onNone).not.toHaveBeenCalled();

    act(() => table(4, [3], 0, 7));
    expect(countdowns()).toEqual([]);
    expect(onNone).toHaveBeenCalledOnce();
  });

  it("keeps the last human's countdown when only AI seats play on", () => {
    const onNone = vi.fn();
    // This viewer, seat 0, is out already; seat 3 is away and then out too.
    table(4, [0], undefined, 5);
    away(3, received(5, [0]));
    renderHook(() => useClearEndedAbsences("game", onNone));
    act(() => table(4, [0, 3], undefined, 6));
    expect(awaited()).toEqual([3]);
    expect(countdowns()).toEqual([playerToastKey(3)]);
    expect(onNone).not.toHaveBeenCalled();

    act(() => table(4, [0, 3], 1, 7));
    expect(countdowns()).toEqual([]);
    expect(onNone).toHaveBeenCalledOnce();
  });

  it.each([null, 255])("leaves a knocked-out seat to the server's return for a viewer without a seat (%s)", (viewer) => {
    useMultiplayerStore.setState({ activePlayerId: viewer });
    away(3, received(5, []));
    renderHook(() => useClearEndedAbsences("game", vi.fn()));
    act(() => table(4, [3], undefined, 6));
    expect(awaited()).toEqual([3]);
    act(() => {
      expect(clearAbsenceOnReturn(3)).toBe(false);
    });
    expect(countdowns()).toEqual([]);
  });

  it("compares with the latest notice for a seat", () => {
    const onNone = vi.fn();
    table(4, [], undefined, 5);
    away(3, received(5, [3]));
    away(3, received(6, []));
    renderHook(() => useClearEndedAbsences("game", onNone));
    act(() => table(4, [3], undefined, 7));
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
