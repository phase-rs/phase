import { act, cleanup, fireEvent, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent } from "../../../adapter/types.ts";
import { notifyEngineLost, notifyEngineSlow } from "../../../game/engineRecovery.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import {
  PASS_PRIORITY,
  SET_AUTO_PASS,
  renderWithShortcuts,
  setShortcutGameState,
  snapshotShortcutEnvironment,
} from "../../../test/helpers/shortcutBoundaryHarness.tsx";
import { EngineLostModal } from "../EngineLostModal.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

// Store fixture and mocked dispatch: the real global shortcut hook beside the
// real engine-recovery modal under Priority, where Space would pass priority.
describe("EngineLostModal global activation boundary", () => {
  const storeDispatch = vi.fn<(action: GameAction) => Promise<GameEvent[]>>();
  let restoreEnvironment: () => void;

  beforeEach(() => {
    restoreEnvironment = snapshotShortcutEnvironment();
    dispatchActionMock.mockReset().mockResolvedValue(undefined);
    storeDispatch.mockReset().mockResolvedValue([]);
  });

  afterEach(() => {
    cleanup();
    restoreEnvironment();
    vi.clearAllMocks();
  });

  function mountModal(notify: () => void) {
    setShortcutGameState(gameStateFactory.withPlayers(0, 1).priority(0).build(), storeDispatch);
    renderWithShortcuts(
      <MemoryRouter initialEntries={["/game/test-game"]}>
        <EngineLostModal />
        <Routes>
          <Route path="/game/:id" element={<div>Game route</div>} />
          <Route path="/" element={<div>Main menu route</div>} />
        </Routes>
      </MemoryRouter>
    );
    act(notify);
  }

  it.each([
    { name: "Engine took too long", notify: () => notifyEngineSlow("submitAction-slow") },
    { name: "Engine connection lost", notify: () => notifyEngineLost("submitAction") },
  ])("exposes the $name prompt as a modal dialog named by its title", ({ name, notify }) => {
    mountModal(notify);
    const dialog = screen.getByRole("dialog", { name });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Reload" }));
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
  });

  // "Continue waiting" takes focus when the slow-request prompt opens.
  it.each(["{Enter}", " "])("continues waiting from the autofocused button on %s", async (key) => {
    const user = userEvent.setup();
    mountModal(() => notifyEngineSlow("submitAction-slow"));
    expect(screen.getByRole("button", { name: "Continue waiting" })).toHaveFocus();

    await user.keyboard(key);

    expect(screen.queryByRole("button", { name: "Continue waiting" })).not.toBeInTheDocument();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it.each(["{Enter}", " "])("leaves for the main menu from the focused button on %s", async (key) => {
    const user = userEvent.setup();
    mountModal(() => notifyEngineLost("submitAction"));
    const mainMenu = screen.getByRole("button", { name: "Main Menu" });
    mainMenu.focus();

    await user.keyboard(key);

    expect(screen.getByText("Main menu route")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Main Menu" })).not.toBeInTheDocument();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  // Focus moved off the modal still reaches the game's shortcuts.
  it.each([
    { key: "Enter", action: SET_AUTO_PASS },
    { key: " ", action: PASS_PRIORITY },
  ])("keeps the global $key shortcut for focus outside the modal", ({ key, action }) => {
    mountModal(() => notifyEngineSlow("submitAction-slow"));
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    fireEvent.keyDown(outside, { key });

    expect(dispatchActionMock.mock.calls).toEqual([[action]]);
    expect(screen.getByRole("button", { name: "Continue waiting" })).toBeInTheDocument();
  });
});
