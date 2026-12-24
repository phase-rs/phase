import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { selectPriorityMode } from "../../../stores/effectivePriorityPassingMode";
import { useGameStore } from "../../../stores/gameStore";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { buildGameState } from "../../../test/factories/gameStateFactory";
import { PreferencesModal } from "../PreferencesModal";

vi.mock("../../../services/backup", () => ({
  downloadBackup: vi.fn(),
  importBackupFromFile: vi.fn(),
}));

vi.mock("../visual-packs/VisualPackManager.tsx", () => ({
  VisualPackManager: () => null,
}));

function resetAll() {
  render(<PreferencesModal onClose={vi.fn()} initialTab="gameplay" />);
  fireEvent.click(screen.getAllByRole("button", { name: "Reset all preferences" })[0]);
  fireEvent.click(screen.getByRole("button", { name: "Reset" }));
}

describe("Reset All and Auto-pass", () => {
  beforeEach(() => {
    usePreferencesStore.getState().resetAllPreferences();
    useGameStore.getState().reset();
  });

  afterEach(() => {
    cleanup();
    usePreferencesStore.getState().resetAllPreferences();
    useGameStore.getState().reset();
  });

  it("asks the engine to end a live Auto-pass, since Auto-pass is not a saved preference", () => {
    useGameStore.setState({
      gameState: buildGameState({ priority_passing_modes: { 0: "AutoPass" } }),
    });

    resetAll();

    expect(useGameStore.getState().priorityModeRequest).toMatchObject({
      mode: "Standard",
      sent: false,
    });
    expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
  });

  it("still ends a live Auto-pass when the reset preferences cannot be stored", () => {
    useGameStore.setState({
      gameState: buildGameState({ priority_passing_modes: { 0: "AutoPass" } }),
    });
    const full = vi.spyOn(localStorage, "setItem").mockImplementation(() => {
      throw new DOMException("full", "QuotaExceededError");
    });
    const warned = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      resetAll();
    } finally {
      full.mockRestore();
      warned.mockRestore();
    }

    expect(useGameStore.getState().priorityModeRequest).toMatchObject({ mode: "Standard", sent: false });
  });

  it("replaces a pick of Auto-pass that has not been sent yet", () => {
    useGameStore.setState({ gameState: buildGameState() });
    selectPriorityMode("AutoPass");
    expect(useGameStore.getState().priorityModeRequest?.mode).toBe("AutoPass");

    resetAll();

    expect(useGameStore.getState().priorityModeRequest).toMatchObject({ mode: "Standard" });
  });

  it("still asks the engine for Normal when no Auto-pass is shown, since the board may lag one", () => {
    useGameStore.setState({ gameState: buildGameState() });

    resetAll();

    expect(useGameStore.getState().priorityModeRequest).toMatchObject({ mode: "Standard", sent: false });
  });
});
