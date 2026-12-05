import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { buildGameState, waitingForFactory } from "../../../test/factories/gameStateFactory.ts";
import { UndoButton } from "../UndoButton.tsx";

describe("UndoButton", () => {
  afterEach(() => {
    cleanup();
    useGameStore.setState({ stateHistory: [], gameMode: null, waitingFor: null });
  });

  it("does not render once the game has ended, even with history", () => {
    // The checkpointed actions leave the ring non-empty at the end of almost
    // every game; with the results collapsed this button is clickable, and a
    // game that has ended (CR 104.1) is not rewound, as the engine refuses a
    // takeback then (`game/takeback.rs`). The first test below is the
    // paired positive: the same history mid-game does render.
    useGameStore.setState({
      stateHistory: [{ state: buildGameState(), logSeq: 0 }],
      gameMode: "ai",
      waitingFor: waitingForFactory.gameOver(0).build(),
    });

    render(<UndoButton />);

    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  it("renders when single-player history exists", () => {
    useGameStore.setState({
      stateHistory: [{ state: buildGameState(), logSeq: 0 }],
      gameMode: "ai",
    });

    render(<UndoButton />);

    expect(screen.getByRole("button", { name: /undo/i })).toBeInTheDocument();
  });

  it("does not render without history", () => {
    useGameStore.setState({ stateHistory: [], gameMode: "ai" });

    render(<UndoButton />);

    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  it("never renders in multiplayer, even with history", () => {
    // Multiplayer state is authoritative and shared — a client-side rewind
    // would desync, so the affordance must stay hidden regardless of history.
    useGameStore.setState({
      stateHistory: [{ state: buildGameState(), logSeq: 0 }],
      gameMode: "online",
    });

    render(<UndoButton />);

    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });
});
