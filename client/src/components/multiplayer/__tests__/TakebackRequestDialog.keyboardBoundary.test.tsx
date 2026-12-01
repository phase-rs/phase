import { cleanup, fireEvent, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent } from "../../../adapter/types.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import {
  PASS_PRIORITY,
  SET_AUTO_PASS,
  renderWithShortcuts,
  setShortcutGameState,
  snapshotShortcutEnvironment,
} from "../../../test/helpers/shortcutBoundaryHarness.tsx";
import { TakebackRequestDialog } from "../TakebackRequestDialog.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

// Store fixture and mocked dispatch: the real global shortcut hook beside the
// real takeback prompt under Priority, where Space would pass priority.
describe("TakebackRequestDialog global activation boundary", () => {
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

  function mountTakeback(isOwnRequest: boolean) {
    setShortcutGameState(gameStateFactory.withPlayers(0, 1).priority(0).build(), storeDispatch);
    const handlers = { onApprove: vi.fn(), onDecline: vi.fn(), onCancel: vi.fn() };
    renderWithShortcuts(
      <TakebackRequestDialog isOpen requesterName="Opp" isOwnRequest={isOwnRequest} {...handlers} />
    );
    return handlers;
  }

  it.each([
    { isOwnRequest: false, name: "Opp requests a takeback", buttons: ["Approve", "Decline"] },
    { isOwnRequest: true, name: "Takeback requested", buttons: ["Cancel request"] },
  ])("exposes the $name prompt as a modal dialog named by its title", ({ isOwnRequest, name, buttons }) => {
    mountTakeback(isOwnRequest);
    const dialog = screen.getByRole("dialog", { name });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    for (const button of buttons) {
      expect(dialog).toContainElement(screen.getByRole("button", { name: button }));
    }
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
  });

  it.each([
    { isOwnRequest: false, button: "Approve", key: "{Enter}", handler: "onApprove" },
    { isOwnRequest: false, button: "Approve", key: " ", handler: "onApprove" },
    { isOwnRequest: false, button: "Decline", key: " ", handler: "onDecline" },
    { isOwnRequest: true, button: "Cancel request", key: "{Enter}", handler: "onCancel" },
    { isOwnRequest: true, button: "Cancel request", key: " ", handler: "onCancel" },
  ] as const)("activates the focused $button button on $key", async ({ isOwnRequest, button, key, handler }) => {
    const user = userEvent.setup();
    const handlers = mountTakeback(isOwnRequest);

    const control = screen.getByRole("button", { name: button });
    control.focus();
    expect(control).toHaveFocus();

    await user.keyboard(key);

    expect(handlers[handler]).toHaveBeenCalledTimes(1);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  // The dialog never takes focus, so a key pressed with focus outside it still
  // reaches the game's shortcuts.
  it.each([
    { key: "Enter", action: SET_AUTO_PASS },
    { key: " ", action: PASS_PRIORITY },
  ])("keeps the global $key shortcut for focus outside the dialog", ({ key, action }) => {
    mountTakeback(false);
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    fireEvent.keyDown(outside, { key });

    expect(dispatchActionMock.mock.calls).toEqual([[action]]);
    expect(screen.getByRole("button", { name: "Approve" })).toBeInTheDocument();
  });
});
