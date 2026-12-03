import { act, cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent } from "../../../adapter/types.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import {
  PASS_PRIORITY,
  SET_AUTO_PASS,
  renderWithShortcuts,
  setShortcutGameState,
  pressActivationKeysAfterBackdropClick,
  snapshotShortcutEnvironment,
} from "../../../test/helpers/shortcutBoundaryHarness.tsx";
import { DisconnectChoiceDialog } from "../DisconnectChoiceDialog.tsx";

type DisconnectHandlers = Pick<
  Parameters<typeof DisconnectChoiceDialog>[0],
  "onPauseAndWait" | "onContinueWithout" | "onDismiss"
>;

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

  function disconnect(isOpen: boolean, handlers: DisconnectHandlers) {
    return (
      <DisconnectChoiceDialog
        isOpen={isOpen}
        playerLabel="Opp"
        gracePeriodMs={30_000}
        {...handlers}
      />
    );
  }

  // FocusScope moves focus to "Pause and wait" on the next animation frame;
  // every row lets that frame pass so the initial focus cannot land after the
  // row's own.
  async function mountDisconnect(isOpen = true) {
    setShortcutGameState(gameStateFactory.withPlayers(0, 1).priority(0).build(), storeDispatch);
    const handlers = { onPauseAndWait: vi.fn(), onContinueWithout: vi.fn(), onDismiss: vi.fn() };
    const { rerender } = renderWithShortcuts(disconnect(isOpen, handlers));
    await act(() => new Promise<number>(requestAnimationFrame));
    return { handlers, rerender };
  }

  it("exposes the prompt as a modal dialog that starts on Pause and wait", async () => {
    await mountDisconnect();
    const dialog = screen.getByRole("dialog", { name: "Opp disconnected" });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Pause and wait" }));
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Continue without them" }));
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Pause and wait" })).toHaveFocus());
  });

  it("wraps Tab and Shift+Tab inside the dialog", async () => {
    const user = userEvent.setup();
    await mountDisconnect();
    const pause = screen.getByRole("button", { name: "Pause and wait" });
    const continueWithout = screen.getByRole("button", { name: "Continue without them" });
    await waitFor(() => expect(pause).toHaveFocus());

    await user.tab();
    expect(continueWithout).toHaveFocus();
    await user.tab();
    expect(pause).toHaveFocus();
    await user.tab({ shift: true });
    expect(continueWithout).toHaveFocus();
  });

  // Escape takes the expiry path: dismiss and keep waiting, never concede.
  it("dismisses on Escape without choosing either button", async () => {
    const user = userEvent.setup();
    const { handlers } = await mountDisconnect();
    await waitFor(() => expect(screen.getByRole("button", { name: "Pause and wait" })).toHaveFocus());

    await user.keyboard("{Escape}");

    expect(handlers.onDismiss).toHaveBeenCalledTimes(1);
    expect(handlers.onPauseAndWait).not.toHaveBeenCalled();
    expect(handlers.onContinueWithout).not.toHaveBeenCalled();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it("returns focus to the control that held it before the prompt opened", async () => {
    const { handlers, rerender } = await mountDisconnect(false);
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    rerender(disconnect(true, handlers));
    await waitFor(() => expect(screen.getByRole("button", { name: "Pause and wait" })).toHaveFocus());

    rerender(disconnect(false, handlers));
    await waitFor(() => expect(outside).toHaveFocus());
  });

  it.each([
    { button: "Pause and wait", key: "{Enter}", handler: "onPauseAndWait" },
    { button: "Pause and wait", key: " ", handler: "onPauseAndWait" },
    { button: "Continue without them", key: "{Enter}", handler: "onContinueWithout" },
    { button: "Continue without them", key: " ", handler: "onContinueWithout" },
  ] as const)("activates the focused $button button on $key", async ({ button, key, handler }) => {
    const user = userEvent.setup();
    const { handlers } = await mountDisconnect();

    const control = screen.getByRole("button", { name: button });
    control.focus();
    expect(control).toHaveFocus();

    await user.keyboard(key);

    expect(handlers[handler]).toHaveBeenCalledTimes(1);
    expect(handlers.onDismiss).toHaveBeenCalledTimes(1);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  // The hook is live: a key that does not start inside the dialog still
  // reaches the game's shortcuts.
  it.each([
    { key: "Enter", action: SET_AUTO_PASS },
    { key: " ", action: PASS_PRIORITY },
  ])("keeps the global $key shortcut for keys outside the dialog", async ({ key, action }) => {
    await mountDisconnect();

    fireEvent.keyDown(screen.getByRole("button", { name: "Outside shortcuts" }), { key });

    expect(dispatchActionMock.mock.calls).toEqual([[action]]);
    expect(screen.getByRole("button", { name: "Pause and wait" })).toBeInTheDocument();
  });

  // A stray click on the backdrop must not leave focus on the page, where the
  // next Enter or Space would reach the game's shortcuts behind the dialog.
  it("dismisses on a backdrop click and keeps the next Enter and Space from the game", async () => {
    const user = userEvent.setup();
    const { handlers } = await mountDisconnect();

    await pressActivationKeysAfterBackdropClick(user, screen.getByRole("dialog"));

    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
    expect(handlers.onDismiss).toHaveBeenCalledTimes(1);
    expect(handlers.onPauseAndWait).not.toHaveBeenCalled();
    expect(handlers.onContinueWithout).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Close Opp disconnected" })).toHaveFocus();
  });
});
