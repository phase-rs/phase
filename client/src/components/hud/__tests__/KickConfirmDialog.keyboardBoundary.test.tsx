import { act, cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent } from "../../../adapter/types.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import {
  ARMED_AUTO_PASS,
  PASS_PRIORITY,
  SET_AUTO_PASS,
  renderWithShortcuts,
  setShortcutGameState,
  snapshotShortcutEnvironment,
} from "../../../test/helpers/shortcutBoundaryHarness.tsx";
import { KickConfirmDialog } from "../KickConfirmDialog.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

// Store fixture and mocked dispatch: the real global shortcut hook beside the
// real host kick confirmation under Priority, where Space would pass priority.
describe("KickConfirmDialog global activation boundary", () => {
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

  // FocusScope moves focus to Cancel on the next animation frame; every row
  // lets that frame pass so the initial focus cannot land after the row's own.
  async function mountKick(autoPass = false) {
    const gameState = gameStateFactory
      .withPlayers(0, 1)
      .priority(0)
      .build({ auto_pass: autoPass ? ARMED_AUTO_PASS : {} });
    setShortcutGameState(gameState, storeDispatch);
    const handlers = { onConfirm: vi.fn(), onCancel: vi.fn() };
    renderWithShortcuts(
      <KickConfirmDialog isOpen playerLabel="Opp" {...handlers} />
    );
    await act(() => new Promise<number>(requestAnimationFrame));
    return handlers;
  }

  it("exposes the confirmation as a modal alert dialog that starts on Cancel", async () => {
    await mountKick();
    await waitFor(() => expect(screen.getByRole("button", { name: "Cancel" })).toHaveFocus());
    const dialog = screen.getByRole("alertdialog", { name: "Kick Opp?" });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog).toHaveAccessibleDescription("They will forfeit the game and cannot rejoin.");
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Kick" }));
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
  });

  it.each([
    { button: "Cancel", key: "{Enter}", handler: "onCancel" },
    { button: "Cancel", key: " ", handler: "onCancel" },
    { button: "Kick", key: "{Enter}", handler: "onConfirm" },
    { button: "Kick", key: " ", handler: "onConfirm" },
  ] as const)("activates the focused $button button on $key", async ({ button, key, handler }) => {
    const user = userEvent.setup();
    const handlers = await mountKick();

    const control = screen.getByRole("button", { name: button });
    control.focus();
    expect(control).toHaveFocus();

    await user.keyboard(key);

    expect(handlers[handler]).toHaveBeenCalledTimes(1);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it("cancels on Escape inside the dialog instead of cancelling auto-pass", async () => {
    const user = userEvent.setup();
    const { onCancel } = await mountKick(true);
    screen.getByRole("button", { name: "Cancel" }).focus();

    await user.keyboard("{Escape}");

    expect(onCancel).toHaveBeenCalledTimes(1);
    expect(dispatchActionMock).not.toHaveBeenCalled();
  });

  // The hook is live: a key that does not start inside the dialog still
  // reaches the game's shortcuts.
  it.each([
    { key: "Enter", action: SET_AUTO_PASS },
    { key: " ", action: PASS_PRIORITY },
  ])("keeps the global $key shortcut for keys outside the dialog", async ({ key, action }) => {
    await mountKick();

    fireEvent.keyDown(screen.getByRole("button", { name: "Outside shortcuts" }), { key });

    expect(dispatchActionMock.mock.calls).toEqual([[action]]);
    expect(screen.getByRole("button", { name: "Kick" })).toBeInTheDocument();
  });
});
