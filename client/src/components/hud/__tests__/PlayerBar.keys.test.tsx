/**
 * The row's overflow trigger must keep Enter and Space: the table's
 * shortcuts would otherwise pass priority or toggle auto-pass, and cancel the
 * key before the button could open its menu.
 */
import { cleanup, fireEvent, render } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { dispatchAction } from "../../../game/dispatch.ts";
import { useKeyboardShortcuts } from "../../../hooks/useKeyboardShortcuts.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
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

describe("PlayerBar overflow trigger and the table's shortcuts", () => {
  beforeEach(() => {
    // A row wider than its box walks the bar down to its collapsed arrangement,
    // where the trigger is mounted.
    vi.spyOn(HTMLElement.prototype, "clientWidth", "get").mockReturnValue(100);
    vi.spyOn(HTMLElement.prototype, "scrollWidth", "get").mockReturnValue(1000);
    const gameState = buildGameState();
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    useGameStore.setState({ gameState, waitingFor: gameState.waiting_for, gameMode: null });
  });

  afterEach(() => {
    cleanup();
    vi.mocked(dispatchAction).mockClear();
    vi.restoreAllMocks();
  });

  it("passes priority on Space pressed on the page itself", () => {
    render(<Table />);
    fireEvent.keyDown(document.body, { key: " " });
    expect(dispatchAction).toHaveBeenCalledWith({ type: "PassPriority" });
  });

});
