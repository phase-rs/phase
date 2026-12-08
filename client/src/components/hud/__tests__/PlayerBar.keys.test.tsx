/**
 * The bar's two overflow triggers must keep Enter and Space: the table's
 * shortcuts would otherwise pass priority or toggle auto-pass, and cancel the
 * key before the button could open its menu.
 */
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { dispatchAction } from "../../../game/dispatch.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { buildGameState } from "../../../test/factories/gameStateFactory.ts";
import { PlayerHud } from "../PlayerHud.tsx";

vi.mock("../../../game/dispatch.ts", async (importOriginal) => ({
  ...(await importOriginal<Record<string, unknown>>()),
  dispatchAction: vi.fn(),
}));

function Table() {
  useKeyboardShortcuts();
  return <PlayerHud />;
}

describe("PlayerBar overflow triggers and the table's shortcuts", () => {
  beforeEach(() => {
    // A row wider than its box walks the bar down to its collapsed arrangement,
    // where both triggers are mounted.
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(100);
    vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockReturnValue(1000);
    const gameState = buildGameState();
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, gameMode: null });
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
  });

  afterEach(() => {
    cleanup();
    vi.mocked(dispatchAction).mockClear();
    vi.restoreAllMocks();
    usePreferencesStore.setState({ priorityPassingMode: "Standard" });
  });

  it("passes priority on Space pressed on the page itself", () => {
    render(<Table />);
    fireEvent.keyDown(document.body, { key: " " });
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });
  });

  it.each([
    ["phase stop", /Open phase stop settings/],
    ["more details", "Show more bar details"],
    ["priority mode", "Priority control"],
  ])("keeps Enter and Space on the %s trigger for the trigger", (_, name) => {
    render(<Table />);
    const trigger = screen.getByRole("button", { name });
    // `true`: nothing cancelled the key, so the button's own activation runs.
    expect(fireEvent.keyDown(trigger, { key: " " })).toBe(true);
    expect(fireEvent.keyDown(trigger, { key: "Enter" })).toBe(true);
    expect(dispatchAction).not.toHaveBeenCalled();
    fireEvent.click(trigger);
    expect(trigger).toHaveAttribute("aria-expanded", "true");
  });

  it.each([
    ["phase stop", /Open phase stop settings/],
    ["more details", "Show more bar details"],
    ["priority mode", "Priority control"],
  ])("keeps an armed auto-pass when Escape closes the %s menu", (_, name) => {
    const gameState = buildGameState({ auto_pass: { 0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } } });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for });
    render(<Table />);
    // With no menu open, Escape is the table's: it cancels the session.
    fireEvent.keyDown(document.body, { key: "Escape" });
    expect(dispatchAction).toHaveBeenCalledWith({ type: "CancelAutoPass" });
    vi.mocked(dispatchAction).mockClear();

    for (const from of ["trigger", "control"] as const) {
      // Read afresh: closing the details menu re-measures the bar, which
      // mounts a new trigger.
      const trigger = screen.getByRole("button", { name });
      fireEvent.click(trigger);
      const control = within(screen.getByRole("menu")).getAllByRole("button")[0];
      const focused = from === "trigger" ? trigger : control;
      focused.focus();
      fireEvent.keyDown(focused, { key: "Escape" });
      expect(screen.queryByRole("menu"), from).toBeNull();
      expect(dispatchAction, from).not.toHaveBeenCalled();
      // The keyboard keeps its place, on the trigger now in the bar.
      expect(screen.getByRole("button", { name }), from).toHaveFocus();
    }
  });
  it("changes the saved passing mode from the bar's menu without passing priority", () => {
    render(<Table />);
    expect(screen.queryByTestId("priority-control")).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Priority control" }));
    fireEvent.click(within(screen.getByRole("menu")).getByRole("button", { name: "Fewer stops" }));
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("SkipLowUseWindows");
    expect(within(screen.getByRole("menu")).getByRole("button", { name: "Fewer stops" })).toHaveAttribute("aria-pressed", "true");
    expect(dispatchAction).not.toHaveBeenCalled();
  });
  it.each(["flag", "mode"] as const)("withholds the mode menu from a spectator identified by %s", (source) => {
    if (source === "flag") useMultiplayerStore.setState({ isSpectator: true });
    else useGameStore.setState({ gameMode: "spectate" });
    render(<Table />);
    expect(screen.getByText("20")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Priority control" })).toBeNull();
  });
});
