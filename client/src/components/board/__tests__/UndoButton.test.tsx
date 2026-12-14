import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { buildEngineAdapterMock, mockLocalPosition } from "../../../test/factories/engineAdapterFactory.ts";
import { buildGameState, waitingForFactory } from "../../../test/factories/gameStateFactory.ts";
import { UndoButton } from "../UndoButton.tsx";

describe("UndoButton", () => {
  afterEach(() => {
    cleanup();
    useGameStore.getState().reset();
  });

  it("does not render once the game has ended, even with history", () => {
    // The checkpointed actions leave the ring non-empty at the end of almost
    // every game; with the results collapsed this button is clickable, and a
    // game that has ended (CR 104.1) is not rewound, as the engine refuses a
    // takeback then (`game/takeback.rs`). The first test below is the
    // paired positive: the same history mid-game does render.
    const state = buildGameState();
    const waitingFor = waitingForFactory.gameOver(0).build();
    useGameStore.setState({
      adapter: buildEngineAdapterMock(state),
      stateHistory: [{ state, scope: mockLocalPosition(state).scope!, undoWindow: 0, logSeq: 0 }],
      localPosition: mockLocalPosition({ ...state, waiting_for: waitingFor }),
      gameMode: "ai",
      waitingFor,
    });

    render(<UndoButton />);

    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  it("renders when single-player history exists", () => {
    const state = buildGameState();
    const context = mockLocalPosition(state);
    useGameStore.setState({
      adapter: buildEngineAdapterMock(state),
      stateHistory: [{ state, scope: context.scope!, undoWindow: 0, logSeq: 0 }],
      localPosition: context,
      gameMode: "ai",
    });

    render(<UndoButton />);

    expect(screen.getByRole("button", { name: /undo/i })).toBeInTheDocument();
  });

  it("hides a checkpoint from a different game in the same installation", () => {
    const earlier = buildGameState({ game_number: 1 });
    const current = buildGameState({ game_number: 2 });
    useGameStore.setState({
      adapter: buildEngineAdapterMock(current),
      stateHistory: [{ state: earlier, scope: mockLocalPosition(earlier).scope!, undoWindow: 0, logSeq: 0 }],
      localPosition: mockLocalPosition(current),
      gameMode: "ai",
    });

    render(<UndoButton />);

    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  it("hides a checkpoint whose Undo window an irreversible action closed", () => {
    // A pass, a new step, a spell committed to the stack or a revealed card
    // closes the engine's Undo window; the paired positive is "renders when
    // single-player history exists", the same history in the live window.
    const state = buildGameState();
    const context = mockLocalPosition(state);
    useGameStore.setState({
      adapter: buildEngineAdapterMock(state),
      stateHistory: [{ state, scope: context.scope!, undoWindow: 0, logSeq: 0 }],
      localPosition: { ...context, undoWindow: 1 },
      gameMode: "ai",
    });

    render(<UndoButton />);

    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  it("does not render without history", () => {
    useGameStore.setState({ stateHistory: [], gameMode: "ai" });

    render(<UndoButton />);

    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  it("never renders in multiplayer, even with history", () => {
    // Multiplayer state is authoritative and shared — a client-side rewind
    // would desync, so the affordance must stay hidden regardless of history.
    const state = buildGameState();
    const context = mockLocalPosition(state);
    useGameStore.setState({
      adapter: buildEngineAdapterMock(state),
      stateHistory: [{ state, scope: context.scope!, undoWindow: 0, logSeq: 0 }],
      localPosition: context,
      gameMode: "online",
    });

    render(<UndoButton />);

    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });
});
