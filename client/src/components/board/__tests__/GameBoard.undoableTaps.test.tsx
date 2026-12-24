import { cleanup, render, screen } from "@testing-library/react";
import type { ReactNode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import {
  buildGameState,
  buildPlayers,
  buildPriorityWaitingFor,
} from "../../../test/factories/gameStateFactory.ts";
import { useBoardInteractionState } from "../BoardInteractionContext.tsx";
import { GameBoard } from "../GameBoard.tsx";

vi.mock("../ArchenemyPanel.tsx", () => ({ ArchenemyPanel: () => null }));
vi.mock("../PlanechasePanel.tsx", () => ({ PlanechasePanel: () => null }));
vi.mock("../CombatLine.tsx", () => ({ CombatLine: () => null }));
vi.mock("../../flexlayout/DraggableWidget.tsx", () => ({
  DraggableWidget: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
// Each player area reports the undo set the board hands it.
vi.mock("../PlayerArea.tsx", () => ({
  PlayerArea: ({ playerId }: { playerId: number }) => {
    const { undoableTapObjectIds } = useBoardInteractionState();
    return (
      <div
        data-testid={`player-area-${playerId}`}
        data-undoable={[...undoableTapObjectIds].sort((a, b) => a - b).join(" ")}
      />
    );
  },
}));

function renderBoard(waitingFor: WaitingFor, undoable: number[] | undefined) {
  const gameState = buildGameState({
    players: buildPlayers([
      { id: 0, life: 20 },
      { id: 1, life: 20 },
    ]),
    waiting_for: waitingFor,
    seat_order: [0, 1],
    eliminated_players: [],
    // Both lands are on the tap record; only the engine-published list says
    // which of them the live prompt lets the viewer undo.
    lands_tapped_for_mana: { 0: [7, 8] },
    derived: undoable === undefined ? undefined : { undoable_mana_taps: undoable },
  } as Parameters<typeof buildGameState>[0]);
  useGameStore.setState({
    gameMode: "local",
    gameState,
    waitingFor,
    legalActionsByObject: {},
  });
  render(<GameBoard effectiveMultiplayerBoardLayout="focused" />);
  return screen.getByTestId("player-area-0").getAttribute("data-undoable");
}

describe("GameBoard undo affordance", () => {
  beforeEach(() => {
    useUiStore.setState({ focusedOpponent: 1, blockerAssignments: new Map() });
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
  });

  afterEach(() => {
    cleanup();
    useGameStore.setState({ gameState: null });
    useUiStore.setState(useUiStore.getInitialState());
  });

  // CR 605.3b: the engine decides which taps can be undone (the reducer's own
  // check); the board renders that list and nothing from the tap record.
  it("renders exactly the engine-published undoable taps", () => {
    const offer = {
      type: "OptionalEffectChoice",
      data: { player: 0, source_id: 1, description: null },
    } as unknown as WaitingFor;
    expect(renderBoard(offer, [7])).toBe("7");
  });

  it("offers no undo the engine did not publish, whatever the tap record holds", () => {
    expect(renderBoard(buildPriorityWaitingFor(), undefined)).toBe("");
  });
});
