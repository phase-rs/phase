import { act, cleanup, fireEvent, screen } from "@testing-library/react";
import { useState } from "react";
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
  pressActivationKeysAfterBackdropClick,
  snapshotShortcutEnvironment,
} from "../../../test/helpers/shortcutBoundaryHarness.tsx";
import { CardDataMissingModal } from "../CardDataMissingModal.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

// Store fixture and mocked dispatch: the real global shortcut hook beside the
// real card-data notice under Priority. The game is already running behind it.
describe("CardDataMissingModal global activation boundary", () => {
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

  // The page shows the notice from an async load, with focus wherever the
  // player left it: here on the outside button. FocusScope moves focus in on
  // the next animation frame; every row lets that frame pass.
  async function mountModal(autoPass = false) {
    const gameState = gameStateFactory
      .withPlayers(0, 1)
      .priority(0)
      .build({ auto_pass: autoPass ? ARMED_AUTO_PASS : {} });
    setShortcutGameState(gameState, storeDispatch);
    const onContinue = vi.fn();
    let show: () => void = () => {};
    function Host() {
      const [open, setOpen] = useState(false);
      show = () => setOpen(true);
      return open ? <CardDataMissingModal onContinue={() => { onContinue(); setOpen(false); }} /> : null;
    }
    renderWithShortcuts(<Host />);
    screen.getByRole("button", { name: "Outside shortcuts" }).focus();
    act(() => show());
    await act(() => new Promise<number>(requestAnimationFrame));
    return onContinue;
  }

  it("exposes the notice as a modal dialog named by its title", async () => {
    await mountModal();
    const dialog = screen.getByRole("dialog", { name: "Card Data Missing" });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Continue anyway" }));
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
  });

  it("moves focus to Continue anyway when the notice opens", async () => {
    await mountModal();
    expect(screen.getByRole("button", { name: "Continue anyway" })).toHaveFocus();
  });

  it.each(["{Enter}", " "])("continues from the focused button on %s", async (key) => {
    const user = userEvent.setup();
    const onContinue = await mountModal();
    expect(screen.getByRole("button", { name: "Continue anyway" })).toHaveFocus();

    await user.keyboard(key);

    expect(onContinue).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Outside shortcuts" })).toHaveFocus();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  // The notice has one control, so Tab and Shift+Tab both stay on it.
  it("keeps Tab and Shift+Tab inside the notice", async () => {
    const user = userEvent.setup();
    await mountModal();
    const control = screen.getByRole("button", { name: "Continue anyway" });

    await user.tab();
    expect(control).toHaveFocus();

    await user.tab({ shift: true });
    expect(control).toHaveFocus();
  });

  it("continues on Escape instead of cancelling auto-pass", async () => {
    const user = userEvent.setup();
    const onContinue = await mountModal(true);

    await user.keyboard("{Escape}");

    expect(onContinue).toHaveBeenCalledTimes(1);
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Outside shortcuts" })).toHaveFocus();
    expect(dispatchActionMock).not.toHaveBeenCalled();
  });

  // A key that does not start inside the notice still reaches the game's
  // shortcuts.
  it.each([
    { key: "Enter", action: SET_AUTO_PASS },
    { key: " ", action: PASS_PRIORITY },
  ])("keeps the global $key shortcut for focus outside the modal", async ({ key, action }) => {
    await mountModal();
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    fireEvent.keyDown(outside, { key });

    expect(dispatchActionMock.mock.calls).toEqual([[action]]);
  });

  // A stray click on the backdrop must not leave focus on the page, where the
  // next Enter or Space would reach the game's shortcuts behind the dialog.
  // The parent here keeps the notice open after onContinue, so the keys that
  // follow the click still have the notice in front of the game.
  it("continues on a backdrop click and keeps the next Enter and Space from the game", async () => {
    const user = userEvent.setup();
    setShortcutGameState(gameStateFactory.withPlayers(0, 1).priority(0).build(), storeDispatch);
    const onContinue = vi.fn();
    renderWithShortcuts(<CardDataMissingModal onContinue={onContinue} />);
    await act(() => new Promise<number>(requestAnimationFrame));

    await pressActivationKeysAfterBackdropClick(user, screen.getByRole("dialog"));

    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
    expect(onContinue).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Close Card Data Missing" })).toHaveFocus();
  });
});
