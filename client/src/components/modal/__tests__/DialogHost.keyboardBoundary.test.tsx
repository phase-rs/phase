import { act, cleanup, fireEvent, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent } from "../../../adapter/types.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import {
  ARMED_AUTO_PASS,
  CANCEL_AUTO_PASS,
  PASS_PRIORITY,
  SET_AUTO_PASS,
  renderWithShortcuts,
  setShortcutGameState,
  snapshotShortcutEnvironment,
} from "../../../test/helpers/shortcutBoundaryHarness.tsx";
import { DialogHost } from "../DialogHost.tsx";
import { DialogShell } from "../DialogShell.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

const PEEK = "Move dialog out of the way";
const RESTORE = "Restore dialog";

// Store fixture and mocked dispatch: the real global shortcut hook beside a
// UI-driven dialog in the real DialogHost under Priority, where Space would
// pass priority. The host renders its restore tab outside the peeked dialog.
describe("DialogHost restore tab global activation boundary", () => {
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

  function mountPeekedDialog(autoPass = false) {
    const gameState = gameStateFactory
      .withPlayers(0, 1)
      .priority(0)
      .build({ auto_pass: autoPass ? ARMED_AUTO_PASS : {} });
    setShortcutGameState(gameState, storeDispatch);
    act(() => useUiStore.setState({ enchantmentsDialogPlayer: 1 }));
    renderWithShortcuts(
      <DialogHost>
        <DialogShell title="Enchantments">
          <p>Dialog body</p>
        </DialogShell>
      </DialogHost>
    );
    fireEvent.click(screen.getByRole("button", { name: PEEK }));
    const restore = screen.getByRole("button", { name: RESTORE });
    expect(screen.getByRole("dialog", { name: "Enchantments" })).not.toContainElement(restore);
    return restore;
  }

  it.each(["{Enter}", " "])("restores the dialog from the focused restore tab on %s", async (key) => {
    const user = userEvent.setup();
    const restore = mountPeekedDialog();
    restore.focus();
    expect(restore).toHaveFocus();

    await user.keyboard(key);

    expect(screen.queryByRole("button", { name: RESTORE })).not.toBeInTheDocument();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it("leaves Escape on the restore tab to the global auto-pass cancel", () => {
    const restore = mountPeekedDialog(true);

    fireEvent.keyDown(restore, { key: "Escape" });

    expect(dispatchActionMock.mock.calls).toEqual([[CANCEL_AUTO_PASS]]);
  });

  // While the dialog is peeked aside, a key pressed with focus outside it
  // still reaches the game's shortcuts.
  it.each([
    { key: "Enter", action: SET_AUTO_PASS },
    { key: " ", action: PASS_PRIORITY },
  ])("keeps the global $key shortcut for focus outside the dialog", ({ key, action }) => {
    mountPeekedDialog();
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    fireEvent.keyDown(outside, { key });

    expect(dispatchActionMock.mock.calls).toEqual([[action]]);
    expect(screen.getByRole("button", { name: RESTORE })).toBeInTheDocument();
  });
});
