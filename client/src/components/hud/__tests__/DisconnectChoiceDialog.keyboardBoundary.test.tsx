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
import { DisconnectChoiceDialog } from "../DisconnectChoiceDialog.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

// Store fixture and mocked dispatch: the real global shortcut hook beside the
// real host disconnect prompt under Priority, where Space would pass priority.
describe("DisconnectChoiceDialog global activation boundary", () => {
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

  function mountDisconnect() {
    setShortcutGameState(gameStateFactory.withPlayers(0, 1).priority(0).build(), storeDispatch);
    const handlers = { onPauseAndWait: vi.fn(), onContinueWithout: vi.fn(), onDismiss: vi.fn() };
    renderWithShortcuts(
      <DisconnectChoiceDialog isOpen playerLabel="Opp" gracePeriodMs={30_000} {...handlers} />
    );
    return handlers;
  }

  it("exposes the prompt as a modal dialog named by its title", () => {
    mountDisconnect();
    const dialog = screen.getByRole("dialog", { name: "Opp disconnected" });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Pause and wait" }));
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Continue without them" }));
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
  });

  it.each([
    { button: "Pause and wait", key: "{Enter}", handler: "onPauseAndWait" },
    { button: "Pause and wait", key: " ", handler: "onPauseAndWait" },
    { button: "Continue without them", key: "{Enter}", handler: "onContinueWithout" },
    { button: "Continue without them", key: " ", handler: "onContinueWithout" },
  ] as const)("activates the focused $button button on $key", async ({ button, key, handler }) => {
    const user = userEvent.setup();
    const handlers = mountDisconnect();

    const control = screen.getByRole("button", { name: button });
    control.focus();
    expect(control).toHaveFocus();

    await user.keyboard(key);

    expect(handlers[handler]).toHaveBeenCalledTimes(1);
    expect(handlers.onDismiss).toHaveBeenCalledTimes(1);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  // The dialog never takes focus, so a key pressed with focus outside it still
  // reaches the game's shortcuts.
  it.each([
    { key: "Enter", action: SET_AUTO_PASS },
    { key: " ", action: PASS_PRIORITY },
  ])("keeps the global $key shortcut for focus outside the dialog", ({ key, action }) => {
    mountDisconnect();
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    fireEvent.keyDown(outside, { key });

    expect(dispatchActionMock.mock.calls).toEqual([[action]]);
    expect(screen.getByRole("button", { name: "Pause and wait" })).toBeInTheDocument();
  });
});
