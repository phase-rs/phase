import { cleanup, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { ScryOutcomeOverlay } from "../ScryOutcomeOverlay.tsx";

beforeEach(() => {
  useUiStore.getState().resetScryOutcome();
});

afterEach(() => {
  cleanup();
  useUiStore.getState().resetScryOutcome();
});

describe("ScryOutcomeOverlay", () => {
  it("shows the public top and bottom placement outcome", () => {
    useUiStore.setState({ scryOutcome: { playerId: 1, topCount: 1, bottomCount: 2 } });

    render(<ScryOutcomeOverlay />);

    expect(screen.getByText("Scry complete")).toBeInTheDocument();
    expect(screen.getByTestId("scry-outcome")).toHaveTextContent("Opp 2 — 1 on top · 2 on bottom");
  });

  it("names seat zero instead of saying You to a spectator", () => {
    const { gameMode } = useGameStore.getState();
    const { playerNames } = useMultiplayerStore.getState();
    useGameStore.setState({ gameMode: "spectate" });
    useMultiplayerStore.setState({ playerNames: new Map([[0, "Alice"]]) });
    useUiStore.setState({ scryOutcome: { playerId: 0, topCount: 1, bottomCount: 2 } });

    try {
      render(<ScryOutcomeOverlay />);

      expect(screen.getByTestId("scry-outcome")).toHaveTextContent("Alice — 1 on top · 2 on bottom");
    } finally {
      cleanup();
      useGameStore.setState({ gameMode });
      useMultiplayerStore.setState({ playerNames });
    }
  });

  it("renders nothing when there is no completed scry outcome", () => {
    const { container } = render(<ScryOutcomeOverlay />);

    expect(container).toBeEmptyDOMElement();
  });
});
