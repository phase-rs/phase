import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { GameAction, WaitingFor } from "../../../adapter/types.ts";
import { VoteChoiceModal } from "../VoteChoiceModal.tsx";

vi.mock("../../../stores/multiplayerStore.ts", () => ({
  getPlayerDisplayName: (seat: number) => ["Ada", "Lin", "Sam", "Sam"][seat],
}));

const legalActions: GameAction[] = [];
vi.mock("../../../stores/gameStore.ts", () => ({
  useGameStore: (select: (state: { legalActions: GameAction[] }) => unknown) =>
    select({ legalActions }),
}));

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
  dispatch.mockClear();
  legalActions.length = 0;
});

describe("VoteChoiceModal", () => {
  it("offers Done voting only for a legal decline", () => {
    legalActions.push({ type: "DecideOptionalEffect", data: { accept: true } });
    const { rerender } = render(<VoteChoiceModal data={objectVote()} />);
    expect(screen.queryByRole("button", { name: "Done voting" })).toBeNull();
    const decline = { type: "DecideOptionalEffect", data: { accept: false } } as const;
    legalActions.push(decline);
    rerender(<VoteChoiceModal data={objectVote()} />);
    fireEvent.click(screen.getByRole("button", { name: "Done voting" }));
    expect(dispatch).toHaveBeenCalledWith(decline);
  });

  it("names player candidates, disables withdrawn seats and submits the list index", () => {
    const data = { ...objectVote([0]), candidate_objects: [], candidate_players: [1, 0] };
    render(<VoteChoiceModal data={data} />);
    expect(screen.getByRole("button", { name: "Lin" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "Ada" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(dispatch).toHaveBeenCalledWith({
      type: "SubmitVoteCandidate",
      data: { candidate_index: 1 },
    });
  });

  it("tells players with the same name apart by seat", () => {
    const data = {
      ...objectVote(),
      candidate_objects: [],
      candidate_players: [3, 0, 2],
      options: ["Player 4", "Player 1", "Player 3"],
    };
    render(<VoteChoiceModal data={data} />);
    expect(screen.getByRole("button", { name: "Ada" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Sam · Seat 3" })).toBeEnabled();
    fireEvent.click(screen.getByRole("button", { name: "Sam · Seat 4" }));
    fireEvent.click(screen.getByRole("button", { name: "Confirm" }));
    expect(dispatch).toHaveBeenCalledWith({
      type: "SubmitVoteCandidate",
      data: { candidate_index: 0 },
    });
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
