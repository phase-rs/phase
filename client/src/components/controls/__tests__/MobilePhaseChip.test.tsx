import { act, cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { SEAT_COLORS } from "../../../hooks/useSeatColor.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameState, buildPriorityWaitingFor } from "../../../test/factories/gameStateFactory.ts";
import { MobilePhaseChip } from "../MobilePhaseChip.tsx";

describe("MobilePhaseChip", () => {
  beforeEach(() => {
    // Factory default: phase PreCombatMain, active_player 0.
    useGameStore.setState({ gameState: buildGameState() });
    usePreferencesStore.setState({ phaseStops: [] });
  });

  afterEach(() => {
    cleanup();
  });

  it("shows the current phase name", () => {
    render(<MobilePhaseChip />);

    expect(
      screen.getByRole("button", { name: /Current phase: Main Phase 1\./ }),
    ).toHaveTextContent("Main Phase 1");
  });

  it.each([
    ["the viewer's seat color when the viewer shares the active team's turn", { active: 1, side: [0, 1], color: 0 }],
    // LOTR: The Two Towers Horde: the two commanders take the side's turns alternately.
    ["the active player's seat color on another side's shared turn", { active: 3, side: [2, 3], color: 3 }],
    ["a lone opponent's seat color on their turn", { active: 3, side: [3], color: 3 }],
  ])("uses %s", (_name, { active, side, color }) => {
    const { gameMode, gameState } = useGameStore.getState();
    useGameStore.setState({
      gameMode: "ai",
      gameState: buildGameState({
        seat_order: [0, 1, 2, 3],
        active_player: active,
        derived: { turn: { owner: { type: "Team", data: side } } },
      }),
    });

    try {
      render(<MobilePhaseChip />);

      const dot = screen.getByRole("button", { name: /Current phase/ }).querySelector<HTMLElement>("span");
      expect(dot?.style.backgroundColor).toBe(SEAT_COLORS[color]);
    } finally {
      cleanup();
      useGameStore.setState({ gameMode, gameState });
    }
  });

  it("shows the short phase name when compact, in its text and its accessible name", () => {
    render(<MobilePhaseChip compact />);

    // The visible label stays inside the accessible name (WCAG 2.5.3), so a
    // speech-input user can say what the chip shows.
    const chip = screen.getByRole("button", { name: /Current phase: Main 1\./ });
    expect(chip).toHaveTextContent("Main 1");
    expect(chip).not.toHaveTextContent("Main Phase 1");
  });

  // The sheet is no engine prompt, so an answer under way elsewhere leaves it
  // its Escape.
  it("closes its sheet on Escape while an answer is in flight", () => {
    const waitingFor = buildPriorityWaitingFor();
    useGameStore.setState({ waitingFor });
    render(<MobilePhaseChip />);
    fireEvent.click(screen.getByRole("button", { name: /Current phase/ }));
    act(() => useUiStore.setState({ answeredPrompt: waitingFor }));

    try {
      fireEvent.keyDown(window, { key: "Escape" });

      expect(screen.queryByRole("button", { name: /Cleanup step/ })).toBeNull();
    } finally {
      cleanup();
      useGameStore.setState({ waitingFor: null });
      useUiStore.setState({ answeredPrompt: null });
    }
  });

  it("opens a sheet listing every turn step, including ones absent from the desktop strips", () => {
    render(<MobilePhaseChip />);
    fireEvent.click(screen.getByRole("button", { name: /Current phase/ }));

    expect(screen.getByText("Turn phases")).toBeInTheDocument();
    // Untap grants no priority (CR 502.4): the sheet names it as information,
    // not as a step that can hold a stop. Cleanup can have a priority window.
    expect(screen.getByText(/Untap step/)).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: /Untap step/ })).toBeNull();
    expect(screen.getByRole("button", { name: /Cleanup step/ })).toBeInTheDocument();
  });

  it("cycles a step's stop scope from the sheet and shows the scope as text", () => {
    render(<MobilePhaseChip />);
    fireEvent.click(screen.getByRole("button", { name: /Current phase/ }));

    const row = screen.getByRole("button", { name: /First main phase/ });
    expect(row).toHaveAttribute("aria-pressed", "false");
    expect(row).toHaveTextContent("Off");

    // off → AllTurns
    fireEvent.click(row);
    expect(usePreferencesStore.getState().phaseStops).toEqual([
      { phase: "PreCombatMain", scope: "AllTurns" },
    ]);
    expect(row).toHaveAttribute("aria-pressed", "true");
    expect(row).toHaveTextContent("All turns");

    // AllTurns → OwnTurn → OpponentsTurns → off
    fireEvent.click(row);
    expect(row).toHaveTextContent("My turns");
    fireEvent.click(row);
    expect(row).toHaveTextContent("Opponents' turns");
    fireEvent.click(row);
    expect(usePreferencesStore.getState().phaseStops).toEqual([]);
    expect(row).toHaveTextContent("Off");
  });

  it("marks the chip with the current phase's stop, colored by scope", () => {
    // Factory default phase is PreCombatMain — arm a stop on it.
    usePreferencesStore.setState({
      phaseStops: [{ phase: "PreCombatMain", scope: "OwnTurn" }],
    });
    const { container } = render(<MobilePhaseChip />);

    expect(container.querySelector(".bg-emerald-400")).not.toBeNull();
  });

  it("does not mark the chip for stops on other phases", () => {
    usePreferencesStore.setState({
      phaseStops: [{ phase: "End", scope: "AllTurns" }],
    });
    const { container } = render(<MobilePhaseChip />);

    expect(container.querySelector(".bg-amber-400")).toBeNull();
  });

  it("keeps Enter and Space on the phase chip away from the table's shortcuts", () => {
    const outer = vi.fn();
    render(
      <div onKeyDown={outer}>
        <MobilePhaseChip />
      </div>,
    );
    const chip = screen.getByRole("button", { name: /Current phase/ });
    fireEvent.keyDown(chip, { key: "Enter" });
    fireEvent.keyDown(chip, { key: " " });
    expect(outer).not.toHaveBeenCalled();
    fireEvent.keyDown(chip, { key: "Escape" });
    expect(outer).toHaveBeenCalledTimes(1);
  });
});
