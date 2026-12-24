import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { GameAction, WaitingFor } from "../../../adapter/types.ts";
import { isWaitingForHandled } from "../../../game/waitingForRegistry.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { DrawStepOrderModalContent } from "../DrawStepOrderModal.tsx";

type DrawStepOrderWaitingFor = Extract<WaitingFor, { type: "ChooseDrawStepOrder" }>;

function drawStepOrderWaitingFor(): DrawStepOrderWaitingFor {
  return {
    type: "ChooseDrawStepOrder",
    data: { player: 2, candidates: [2, 3], ordered: [] },
  };
}

afterEach(() => {
  cleanup();
  useMultiplayerStore.setState({ playerNames: new Map() });
});

describe("DrawStepOrderModalContent", () => {
  it("registers the waiting state as handled", () => {
    expect(isWaitingForHandled(drawStepOrderWaitingFor())).toBe(true);
  });

  it("dispatches the selected teammate in draw order", () => {
    useMultiplayerStore.setState({
      playerNames: new Map([
        [2, "Alice"],
        [3, "Bob"],
      ]),
    });
    const dispatch = vi.fn<(action: GameAction) => void>();
    render(
      <DrawStepOrderModalContent
        waitingFor={drawStepOrderWaitingFor()}
        dispatch={dispatch}
      />,
    );

    expect(screen.getByRole("heading", { name: "Choose Draw Order" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Bob" }));

    expect(dispatch).toHaveBeenCalledWith({
      type: "ChooseDrawStepPlayer",
      data: { player: 3 },
    });
  });
});
