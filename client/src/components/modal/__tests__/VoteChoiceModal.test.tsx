import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { GameAction, WaitingFor } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { VoteChoiceModal } from "../VoteChoiceModal.tsx";

const dispatch = vi.fn<(action: GameAction) => void>();
vi.mock("../../../hooks/useGameDispatch.ts", () => ({
  useGameDispatch: () => dispatch,
}));

type VoteChoice = Extract<WaitingFor, { type: "VoteChoice" }>;

function objectVote(withdrawn_candidates?: number[]): VoteChoice["data"] {
  return {
    player: 2,
    remaining_votes: 1,
    options: ["birds of paradise", "llanowar elves"],
    option_labels: ["Birds of Paradise", "Llanowar Elves"],
    remaining_voters: [],
    tallies: [0, 0],
    controller: 0,
    source_id: 7,
    actor: { type: "SubjectActs" },
    candidate_objects: [11, 12],
    withdrawn_candidates,
  };
}

afterEach(() => {
  cleanup();
  useMultiplayerStore.setState({ playerNames: new Map(), activePlayerId: null });
  useGameStore.setState({ gameMode: null });
  dispatch.mockClear();
});

describe("VoteChoiceModal", () => {
  it.each(["Morgan", undefined])("labels the delegated subject with name %s", (name) => {
    useMultiplayerStore.setState({ playerNames: new Map(name ? [[2, name]] : []) });
    render(<VoteChoiceModal data={{ ...objectVote(), actor: { type: "Delegated", data: 0 } }} />);
    expect(screen.getByText(`Choose a label for ${name ?? "Seat 3"}`)).toBeInTheDocument();
  });

  it.each([1, 2])("names the subject when the viewer controls actor %i", (actor) => {
    useGameStore.setState({ gameMode: "online" });
    useMultiplayerStore.setState({
      activePlayerId: 0,
      playerNames: new Map([[0, "Dana"], [1, "Alex"], [2, "Morgan"]]),
    });
    render(<VoteChoiceModal data={{ ...objectVote(), actor: { type: "Delegated", data: actor } }} />);
    expect(screen.getByText("Choose a label for Morgan")).toBeInTheDocument();
  });

  it("asks for a label for yourself when the subject is the viewer", () => {
    useGameStore.setState({ gameMode: "online" });
    useMultiplayerStore.setState({ activePlayerId: 2, playerNames: new Map([[2, "Morgan"]]) });
    render(<VoteChoiceModal data={{ ...objectVote(), actor: { type: "Delegated", data: 1 } }} />);
    expect(screen.getByText("Choose a label for yourself")).toBeInTheDocument();
  });

  it("tells an opponent called yourself from the viewer", () => {
    useGameStore.setState({ gameMode: "online" });
    useMultiplayerStore.setState({ activePlayerId: 0, playerNames: new Map([[0, "Dana"], [2, "yourself "]]) });
    render(<VoteChoiceModal data={{ ...objectVote(), actor: { type: "Delegated", data: 0 } }} />);
    expect(screen.queryByText("Choose a label for yourself")).not.toBeInTheDocument();
    expect(screen.getByText(/^Choose a label for yourself .*3/)).toBeInTheDocument();
  });

  it("labels another player as friend or foe for the player being controlled", () => {
    useGameStore.setState({ gameMode: "online" });
    useMultiplayerStore.setState({ activePlayerId: 0, playerNames: new Map([[1, "Alex"], [2, "Morgan"]]) });
    render(<VoteChoiceModal data={{
      ...objectVote(),
      options: ["friend", "foe"],
      option_labels: ["Friend", "Foe"],
      candidate_objects: [],
      actor: { type: "Delegated", data: 1 },
    }} />);
    expect(screen.getByText("Choose a label for Morgan")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Foe" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(dispatch).toHaveBeenCalledWith({ type: "ChooseOption", data: { choice: "foe" } });
  });

  it("submits an object vote by its position in the engine's list", () => {
    render(<VoteChoiceModal data={objectVote([0])} />);
    fireEvent.click(screen.getByRole("button", { name: "Llanowar Elves" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(dispatch).toHaveBeenCalledWith({
      type: "SubmitVoteCandidate",
      data: { candidate_index: 1 },
    });
  });

  it("does not offer a candidate the engine withdrew", () => {
    render(<VoteChoiceModal data={objectVote([0])} />);
    expect(screen.getByRole("button", { name: "Birds of Paradise" })).toBeDisabled();
  });

  it("cannot confirm a selection that is withdrawn while the prompt is open", () => {
    const { rerender } = render(<VoteChoiceModal data={objectVote()} />);
    fireEvent.click(screen.getByRole("button", { name: "Birds of Paradise" }));
    expect(screen.getByRole("button", { name: "Confirm" })).toBeEnabled();
    rerender(<VoteChoiceModal data={objectVote([0])} />);
    expect(screen.getByRole("button", { name: "Confirm" })).toBeDisabled();
  });
});
