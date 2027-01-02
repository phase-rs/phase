import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { AttackTarget, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { buildGameObject, buildObjectMap } from "../../../test/factories/gameObjectFactory.ts";
import { buildGameState, gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import { MeldChoiceModal } from "../MeldChoiceModal.tsx";

const dispatch = vi.fn();
vi.mock("../../../hooks/useGameDispatch.ts", () => ({ useGameDispatch: () => dispatch }));

const valid_targets: AttackTarget[] = [
  { type: "Player", data: 3 },
  { type: "Planeswalker", data: 10 },
  { type: "Player", data: 1 },
  { type: "Player", data: 4 },
  { type: "Battle", data: 11 },
  { type: "Player", data: 2 },
];

afterEach(() => {
  cleanup();
  dispatch.mockClear();
  useMultiplayerStore.setState({ playerNames: new Map(), activePlayerId: null });
  useGameStore.setState({ gameMode: null, gameState: null, waitingFor: null });
});

describe("MeldChoiceModal attack targets", () => {
  function renderControlledAttack(playerNames: Map<number, string>) {
    const waitingFor: WaitingFor = {
      type: "EntryAttackTargetChoice",
      data: {
        player: 1,
        object_id: 9,
        valid_targets: [
          { type: "Player", data: 1 },
          { type: "Player", data: 2 },
          { type: "Player", data: 0 },
        ],
      },
    };
    useMultiplayerStore.setState({ activePlayerId: 0, playerNames });
    useGameStore.setState({
      gameMode: "online",
      waitingFor,
      gameState: gameStateFactory.withPlayers(0, 1, 2).build({
        waiting_for: waitingFor,
        active_player: 1,
        turn_decision_controller: 0,
      }),
    });
    render(<MeldChoiceModal />);
  }

  it("distinguishes duplicate names and relabels open choices when only names change", () => {
    renderControlledAttack(new Map([[1, "Jos\u00e9"], [2, " Jose\u0301"]]));
    expect(screen.getByRole("button", { name: "Jos\u00e9 (Seat 2)" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Jose\u0301 (Seat 3)" })).toBeInTheDocument();

    act(() => {
      useMultiplayerStore.setState({ playerNames: new Map([[1, "Seat 3"]]) });
    });
    expect(screen.getByRole("button", { name: "Seat 3 (Seat 2)" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Seat 3 (Seat 3)" })).toBeInTheDocument();
  });

  it("drops direction controls, so a name cannot read like another player's", () => {
    renderControlledAttack(new Map([[1, "Alex"], [2, "\u202exelA\u202c"]]));
    expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual(["Alex", "xelA", "You"]);

    act(() => useMultiplayerStore.setState({ playerNames: new Map([[1, "Alex"], [2, "\u2067Alex"]]) }));
    expect(screen.getAllByRole("button").map((button) => button.textContent))
      .toEqual(["Alex (Seat 2)", "Alex (Seat 3)", "You"]);
  });

  it("reserves You for the viewer when controlling another player's attack", () => {
    renderControlledAttack(new Map([[0, "Dana"], [1, "Morgan"], [2, "Alex"]]));
    expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual([
      "Morgan", "Alex", "You",
    ]);
  });

  it.each([
    { type: "EntryAttackTargetChoice", title: "Choose what Warrior attacks", object_id: 9 },
    { type: "EntryAttackTargetChoice", title: "Choose What It Attacks", object_id: 99 },
    { type: "MeldAttackTargetChoice", title: "Choose what Titan attacks" },
  ] as const)("shows $title and preserves target order", (prompt) => {
    const { type, title } = prompt;
    const waitingFor: WaitingFor = type === "EntryAttackTargetChoice"
      ? { type, data: { player: 0, object_id: prompt.object_id, valid_targets } }
      : {
          type,
          data: {
            player: 0,
            valid_targets,
            context: {
              source_id: 7,
              partner_id: 8,
              controller: 0,
              expected_source: "Left",
              expected_partner: "Right",
              result: "Titan",
              entry: { type: "TappedAndAttacking", data: { destination: { type: "AnyDefender" } } },
            },
          },
        };
    useMultiplayerStore.setState({
      activePlayerId: 0,
      playerNames: new Map([[1, "Jace"], [2, "Bob{W}"], [3, "Invasion (Battle)"]]),
    });
    useGameStore.setState({
      gameMode: "online",
      waitingFor,
      gameState: buildGameState({
        waiting_for: waitingFor,
        objects: buildObjectMap(
          buildGameObject({ id: 9, name: "Warrior" }),
          buildGameObject({ id: 10, name: "Jace" }),
          buildGameObject({ id: 11, name: "Invasion" }),
        ),
      }),
    });
    render(<MeldChoiceModal />);
    expect(screen.getByRole("heading", { name: title })).toBeInTheDocument();
    expect(screen.getAllByRole("button").map((button) => button.textContent)).toEqual([
      "Invasion (Battle) (Seat 4)", "Jace (Planeswalker)", "Jace", "Seat 5", "Invasion (Battle)", "Bob{W}",
    ]);
    fireEvent.click(screen.getByRole("button", { name: "Jace" }));
    expect(dispatch).toHaveBeenCalledWith({
      type: "ChooseEntryAttackTarget", data: { target: { type: "Player", data: 1 } },
    });
  });
});
