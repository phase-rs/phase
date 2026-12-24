/**
 * Runtime test for Resolve All consent routing. The `ResolveAllConsent` prompt
 * names its actor `representative` (no `player` field), mirroring the engine's
 * `WaitingFor::acting_authority`. Who may answer is the submitter the engine
 * froze at proposal time, so the actor gate follows the engine-issued answers.
 * `GamePage` mounts `ResolveAllConsentModal` only while
 * `useCanActForWaitingState` is true; `Prompt` below repeats that mount.
 */
import { cleanup, render, renderHook, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { GameAction, WaitingFor } from "../../adapter/types";
import { ResolveAllConsentModal } from "../../components/modal/ResolveAllConsentModal.tsx";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { buildGameState, buildPlayers } from "../../test/factories/gameStateFactory.ts";
import { getCanActForWaitingState, useCanActForWaitingState, waitingPlayer } from "../usePlayerId";

// Seat 0 proposed; seat 1 is the representative being asked.
const CONSENT: WaitingFor = {
  type: "ResolveAllConsent",
  data: { epoch: 4, representative: 1 },
};

function answers(epoch = 4): GameAction[] {
  return (["Grant", "Decline"] as const).map((type) => ({
    type: "RespondResolveAllConsent",
    data: { epoch, decision: { type } },
  }));
}

// `legalActions` is what the engine issued to this client.
function setLocalSeat(
  seat: number,
  legalActions: GameAction[],
  { turnController, isSpectator = false }: { turnController?: number; isSpectator?: boolean } = {},
) {
  useGameStore.setState({
    gameMode: "online",
    gameState: buildGameState({
      active_player: 1,
      players: buildPlayers([0, 1, 2]),
      // Priority stays with the proposer while consent is pending.
      priority_player: 0,
      turn_decision_controller: turnController,
      waiting_for: CONSENT,
    }),
    waitingFor: CONSENT,
    legalActions,
  });
  useMultiplayerStore.setState({ activePlayerId: seat, isSpectator });
}

function Prompt() {
  return useCanActForWaitingState() ? <ResolveAllConsentModal /> : null;
}

function canAct() {
  const { result } = renderHook(() => useCanActForWaitingState());
  expect(getCanActForWaitingState()).toBe(result.current);
  return result.current;
}

describe("useCanActForWaitingState — Resolve All consent routing", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  it("names the representative as the waiting player", () => {
    expect(waitingPlayer(CONSENT)).toBe(1);
  });

  it("shows the dialog to a representative who was issued the answers", () => {
    setLocalSeat(1, answers());
    expect(canAct()).toBe(true);
    render(<Prompt />);
    expect(screen.getAllByRole("button")).toHaveLength(2);
  });

  it("shows nothing to another seat", () => {
    setLocalSeat(0, []);
    expect(canAct()).toBe(false);
  });

  it("shows the dialog to the controller the engine issued the answers to", () => {
    // CR 723.5: seat 2 controls representative 1's turn.
    setLocalSeat(2, answers(), { turnController: 2 });
    expect(canAct()).toBe(true);
    render(<Prompt />);
    expect(screen.getAllByRole("button")).toHaveLength(2);
  });

  it("does not let the controlled representative act", () => {
    // Staying false also keeps `DialogHost` from anchoring an empty overlay.
    setLocalSeat(1, [], { turnController: 2 });
    expect(canAct()).toBe(false);
    const { container } = render(<Prompt />);
    expect(container).toBeEmptyDOMElement();
  });

  it("does not let a seat that was only offered a revocation act", () => {
    // What a seat that already granted, such as the proposer, receives.
    setLocalSeat(0, [
      { type: "RevokeResolveAllConsent", data: { epoch: 4, representative: 0 } },
    ]);
    expect(canAct()).toBe(false);
  });

  it("ignores answers issued for an earlier proposal", () => {
    setLocalSeat(1, answers(3));
    expect(canAct()).toBe(false);
  });

  it("never lets a spectator act", () => {
    setLocalSeat(1, answers(), { isSpectator: true });
    expect(canAct()).toBe(false);
  });
});
