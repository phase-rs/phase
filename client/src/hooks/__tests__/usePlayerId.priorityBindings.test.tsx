/**
 * CR 805.5a + CR 723.5: a shared-team priority window parks on its
 * representative, but every living teammate that has not passed still owes the
 * decision. The engine publishes those owners (and their authorized submitters)
 * in `derived.priority_decision_bindings`; the client authority must route
 * authorization through them instead of the single `waitingFor` player.
 */
import { renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { DecisionBinding, GameState } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import {
  buildGameState,
  buildPlayers,
  buildPriorityWaitingFor,
  recommendedPassView,
} from "../../test/factories/gameStateFactory.ts";
import { useCanActForWaitingState } from "../usePlayerId";

const PRIORITY_ON_SEAT_0 = buildPriorityWaitingFor({ data: { player: 0 } });

function gameWith(bindings: DecisionBinding[]): GameState {
  return buildGameState({
    active_player: 0,
    players: buildPlayers([0, 1, 2, 3]),
    waiting_for: PRIORITY_ON_SEAT_0,
    derived: { priority_decision_bindings: bindings },
  });
}

function setLocalSeat(seat: number, bindings: DecisionBinding[]) {
  useGameStore.setState({
    gameMode: "online",
    gameState: gameWith(bindings),
    waitingFor: PRIORITY_ON_SEAT_0,
  });
  useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: false });
}

describe("useCanActForWaitingState — shared-team priority bindings", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  afterEach(() => {
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  it("authorizes the teammate still owing the decision after the representative passed", () => {
    const bindings: DecisionBinding[] = [
      { semantic_owner: 1, authorized_actor: 1 },
    ];

    setLocalSeat(1, bindings);
    const teammate = renderHook(() => useCanActForWaitingState());
    expect(teammate.result.current).toBe(true);

    // The representative already passed but still holds the window: their
    // controls stay as before.
    setLocalSeat(0, bindings);
    const representative = renderHook(() => useCanActForWaitingState());
    expect(representative.result.current).toBe(true);

    // A seat on the other team gains nothing.
    setLocalSeat(2, bindings);
    const opponent = renderHook(() => useCanActForWaitingState());
    expect(opponent.result.current).toBe(false);
  });

  it("authorizes the turn controller paired with a teammate owner", () => {
    const bindings: DecisionBinding[] = [
      { semantic_owner: 0, authorized_actor: 2 },
      { semantic_owner: 1, authorized_actor: 2 },
    ];

    setLocalSeat(2, bindings);
    const { result } = renderHook(() => useCanActForWaitingState());
    expect(result.current).toBe(true);

    // The controlled teammate owns a decision but may not submit it.
    setLocalSeat(1, bindings);
    const controlled = renderHook(() => useCanActForWaitingState());
    expect(controlled.result.current).toBe(false);
  });

  it("keeps an individual window closed to a non-owner when nothing is published", () => {
    setLocalSeat(1, []);
    const { result } = renderHook(() => useCanActForWaitingState());
    expect(result.current).toBe(false);
  });

  it("follows the engine's submission answer after the prompt rotates to the teammate", () => {
    // CR 805.5a: the representative (seat 0) passed and the window now names
    // teammate 1, while the team still has priority. The engine collapses the
    // pending bindings to the teammate's singleton, yet still issues the
    // representative a submission slot, so the viewer projection decides.
    const rotated = buildPriorityWaitingFor({ data: { player: 1 } });
    const rotatedGame = buildGameState({
      active_player: 0,
      players: buildPlayers([0, 1, 2, 3]),
      waiting_for: rotated,
      derived: { priority_decision_bindings: [] },
    });
    const view = (canSubmit: boolean) => ({ ...recommendedPassView("pass", 0), canSubmit });
    const seeded = (seat: number, canSubmit: boolean | null) => {
      useGameStore.setState({
        gameMode: "online",
        gameState: rotatedGame,
        waitingFor: rotated,
        viewerInteraction: canSubmit === null ? null : view(canSubmit),
      });
      useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: false });
      return renderHook(() => useCanActForWaitingState()).result.current;
    };

    expect(seeded(0, true)).toBe(true);
    expect(seeded(0, false)).toBe(false);
    // Nothing published yet: the named seat keeps its controls.
    expect(seeded(1, null)).toBe(true);
    expect(seeded(0, null)).toBe(false);
  });
});
