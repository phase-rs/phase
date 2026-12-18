import { act } from "react";
import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildEngineAdapterMock, mockLocalPosition } from "../../../test/factories/engineAdapterFactory.ts";
import { buildGameState, waitingForFactory } from "../../../test/factories/gameStateFactory.ts";
import { RAIL_PARTS } from "../../../hooks/useRailFootprintReserve.ts";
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
      stateHistory: [{ state, scope: mockLocalPosition(state).scope!, logSeq: 0 }],
      localPosition: mockLocalPosition({ ...state, waiting_for: waitingFor }),
      gameMode: "ai",
      waitingFor,
    });

    render(<UndoButton />);

    expect(screen.queryByRole("button")).not.toBeInTheDocument();
    // Its place stays, so the finished board behind the results does not move.
    expect(document.querySelector("[data-undo-reserve]")).toBeInTheDocument();
  });

  it("renders when single-player history exists", () => {
    const state = buildGameState();
    const context = mockLocalPosition(state);
    useGameStore.setState({
      adapter: buildEngineAdapterMock(state),
      stateHistory: [{ state, scope: context.scope!, logSeq: 0 }],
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
      stateHistory: [{ state: earlier, scope: mockLocalPosition(earlier).scope!, logSeq: 0 }],
      localPosition: mockLocalPosition(current),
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

  it("keeps its place while there is nothing to undo, only in a game that offers Undo", () => {
    const state = buildGameState();
    const context = mockLocalPosition(state);
    useGameStore.setState({ adapter: buildEngineAdapterMock(state), stateHistory: [], localPosition: context, gameMode: "ai" });
    const { container } = render(<UndoButton />);
    const reserve = container.querySelector("[data-undo-reserve]");
    expect(reserve).toHaveClass("invisible");
    expect(reserve).toHaveAttribute("aria-hidden", "true");
    expect(reserve).toHaveTextContent("Undo");
    // The board makes room for the rail's buttons, so the kept place is one.
    expect(reserve!.matches(RAIL_PARTS)).toBe(true);
    expect(screen.queryByRole("button")).toBeNull();

    act(() => useGameStore.setState({ stateHistory: [{ state, scope: context.scope!, logSeq: 0 }] }));
    const button = screen.getByRole("button", { name: /undo/i });
    expect(container.querySelector("[data-undo-reserve]")).toBeNull();
    // Every box-sizing class is shared; only colour and interaction differ.
    for (const name of reserve!.className.split(" ").filter((name) => name !== "invisible")) expect(button).toHaveClass(name);

    act(() => useGameStore.setState({ gameMode: "online" }));
    expect(container).toBeEmptyDOMElement();
  });

  it("keeps no place where its arrival moves nothing (holdPlace off)", () => {
    const state = buildGameState();
    const context = mockLocalPosition(state);
    useGameStore.setState({ adapter: buildEngineAdapterMock(state), stateHistory: [], localPosition: context, gameMode: "ai" });
    const { container } = render(<UndoButton holdPlace={false} />);
    expect(container).toBeEmptyDOMElement();

    act(() => useGameStore.setState({ stateHistory: [{ state, scope: context.scope!, logSeq: 0 }] }));
    expect(screen.getByRole("button", { name: /undo/i })).toBeInTheDocument();
  });

  it("never renders in multiplayer, even with history", () => {
    // Multiplayer state is authoritative and shared — a client-side rewind
    // would desync, so the affordance must stay hidden regardless of history.
    const state = buildGameState();
    const context = mockLocalPosition(state);
    useGameStore.setState({
      adapter: buildEngineAdapterMock(state),
      stateHistory: [{ state, scope: context.scope!, logSeq: 0 }],
      localPosition: context,
      gameMode: "online",
    });

    render(<UndoButton />);

    expect(screen.queryByRole("button")).not.toBeInTheDocument();
  });

  it("fades in when a step becomes undoable, and not when the game loads with one", () => {
    const animate = vi.fn();
    const original = Object.getOwnPropertyDescriptor(Element.prototype, "animate");
    Object.defineProperty(Element.prototype, "animate", { configurable: true, value: animate });
    try {
      const state = buildGameState();
      const context = mockLocalPosition(state);
      const stateHistory = [{ state, scope: context.scope!, logSeq: 0 }];
      usePreferencesStore.setState({ animationSpeedMultiplier: 1 });
      useGameStore.setState({ adapter: buildEngineAdapterMock(state), stateHistory, localPosition: context, gameMode: "ai" });
      render(<UndoButton />);
      expect(animate).not.toHaveBeenCalled();
      act(() => useGameStore.setState({ stateHistory: [] }));
      act(() => useGameStore.setState({ stateHistory }));
      expect(animate).toHaveBeenCalledExactlyOnceWith([{ opacity: 0 }, { opacity: 1 }], expect.objectContaining({ duration: 200 }));
    } finally {
      if (original) Object.defineProperty(Element.prototype, "animate", original);
      else Reflect.deleteProperty(Element.prototype, "animate");
    }
  });
});
