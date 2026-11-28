/**
 * Runtime test for Resolve All consent actor routing in `waitingPlayer`. The
 * `ResolveAllConsent` prompt names its actor `representative` (no `player`
 * field), mirroring the engine's `WaitingFor::acting_authority`. `GamePage`
 * mounts `ResolveAllConsentModal` only while `useCanActForWaitingState` is
 * true, so a null actor leaves the prompt with no renderer.
 */
import { renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { WaitingFor } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { buildGameState, buildPlayers } from "../../test/factories/gameStateFactory.ts";
import { useCanActForWaitingState, waitingPlayer } from "../usePlayerId";

// Seat 0 proposed; seat 1 is the representative being asked.
const CONSENT: WaitingFor = {
  type: "ResolveAllConsent",
  data: { epoch: 1, representative: 1 },
};

function setLocalSeat(seat: number) {
  useGameStore.setState({
    gameMode: "online",
    gameState: buildGameState({
      active_player: 0,
      players: buildPlayers([0, 1]),
      priority_player: 1,
      waiting_for: CONSENT,
    }),
    waitingFor: CONSENT,
  });
  useMultiplayerStore.setState({ activePlayerId: seat, isSpectator: false });
}

describe("useCanActForWaitingState — Resolve All consent routing", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  afterEach(() => {
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  it("names the representative as the waiting player", () => {
    expect(waitingPlayer(CONSENT)).toBe(1);
  });

  it("is true for the representative's seat", () => {
    setLocalSeat(1);
    const { result } = renderHook(() => useCanActForWaitingState());
    expect(result.current).toBe(true);
  });

  it("is false for another seat", () => {
    setLocalSeat(0);
    const { result } = renderHook(() => useCanActForWaitingState());
    expect(result.current).toBe(false);
  });
});
