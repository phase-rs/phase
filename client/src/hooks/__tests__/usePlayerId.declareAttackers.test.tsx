/**
 * Runtime regressions for CR 805.10b team-owned attack declarations in
 * Two-Headed Giant (Team 0 = seats 0/1, Team 1 = seats 2/3).
 *
 * The declare-attackers window parks on the attacking team's representative
 * (seat 0), but any living member of that team may submit the combined
 * attack. The engine publishes the entitled seats in
 * `derived.declare_attackers_decision_bindings`; the ally (seat 1) must see
 * and answer the prompt while the window sits on the host, and the opposing
 * team (seats 2/3) must not.
 */
import { cleanup, renderHook } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { DecisionBinding, WaitingFor } from "../../adapter/types";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { useUiStore } from "../../stores/uiStore";
import { buildGameState, buildPlayers } from "../../test/factories/gameStateFactory.ts";
import { getCanActForWaitingState, useCanActForWaitingState } from "../usePlayerId";

const DECLARE_ATTACKERS_P0: WaitingFor = {
  type: "DeclareAttackers",
  data: { player: 0, valid_attacker_ids: [10, 11] },
};

const TEAM_BINDINGS: DecisionBinding[] = [
  { semantic_owner: 0, authorized_actor: 0 },
  { semantic_owner: 1, authorized_actor: 1 },
];

function seedDeclarationWindow(
  localSeat: number,
  bindings?: DecisionBinding[],
  uniqueSubmitter?: number,
) {
  useGameStore.setState({
    gameMode: "online",
    gameState: buildGameState({
      active_player: 0,
      players: buildPlayers([0, 1, 2, 3]),
      priority_player: 0,
      waiting_for: DECLARE_ATTACKERS_P0,
      derived: {
        ...(uniqueSubmitter === undefined
          ? {}
          : { unique_authorized_submitter: uniqueSubmitter }),
        ...(bindings === undefined
          ? {}
          : { declare_attackers_decision_bindings: bindings }),
      },
    }),
    waitingFor: DECLARE_ATTACKERS_P0,
  });
  useMultiplayerStore.setState({ activePlayerId: localSeat, isSpectator: false });
}

function canAct(): boolean {
  const { result } = renderHook(() => useCanActForWaitingState());
  expect(getCanActForWaitingState()).toBe(result.current);
  return result.current;
}

describe("useCanActForWaitingState — team-owned DeclareAttackers (CR 805.10b)", () => {
  beforeEach(() => {
    useGameStore.getState().reset();
    useUiStore.setState({ selectedCardIds: [] });
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
    useUiStore.setState({ selectedCardIds: [] });
    useMultiplayerStore.setState({ activePlayerId: null, isSpectator: false });
  });

  it("lets the ally and the host act on the team declaration", () => {
    for (const seat of [0, 1]) {
      seedDeclarationWindow(seat, TEAM_BINDINGS);
      expect(canAct()).toBe(true);
    }
  });

  it("blocks the opposing team on the declaration", () => {
    for (const seat of [2, 3]) {
      seedDeclarationWindow(seat, TEAM_BINDINGS);
      expect(canAct()).toBe(false);
    }
  });

  it("falls back to the holder on wire paths without the bindings projection", () => {
    seedDeclarationWindow(0);
    expect(canAct()).toBe(true);

    seedDeclarationWindow(1);
    expect(canAct()).toBe(false);
  });

  it("routes a controlled team declaration to the controller, not the teammates", () => {
    const controlled: DecisionBinding[] = [
      { semantic_owner: 0, authorized_actor: 2 },
      { semantic_owner: 1, authorized_actor: 2 },
    ];
    seedDeclarationWindow(2, controlled, 2);
    expect(canAct()).toBe(true);

    for (const seat of [0, 1]) {
      seedDeclarationWindow(seat, controlled, 2);
      expect(canAct()).toBe(false);
    }
  });
});
