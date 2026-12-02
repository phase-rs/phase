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
import { TakebackRequestDialog } from "../TakebackRequestDialog.tsx";

type TakebackHandlers = Pick<
  Parameters<typeof TakebackRequestDialog>[0],
  "onApprove" | "onDecline" | "onCancel"
>;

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

  function takeback(isOpen: boolean, isOwnRequest: boolean, handlers: TakebackHandlers) {
    return (
      <TakebackRequestDialog
        isOpen={isOpen}
        requesterName="Opp"
        isOwnRequest={isOwnRequest}
        {...handlers}
      />
    );
  }

  // FocusScope moves focus into the dialog on the next animation frame; every
  // row lets that frame pass so the initial focus cannot land after the row's own.
  async function mountTakeback(isOwnRequest: boolean, isOpen = true) {
    setShortcutGameState(gameStateFactory.withPlayers(0, 1).priority(0).build(), storeDispatch);
    const handlers = { onApprove: vi.fn(), onDecline: vi.fn(), onCancel: vi.fn() };
    const { rerender } = renderWithShortcuts(takeback(isOpen, isOwnRequest, handlers));
    await act(() => new Promise<number>(requestAnimationFrame));
    return { handlers, rerender };
  }

  it.each([
    { isOwnRequest: false, name: "Opp requests a takeback", buttons: ["Decline", "Approve"] },
    { isOwnRequest: true, name: "Takeback requested", buttons: ["Cancel request"] },
  ])("exposes the $name prompt as a modal dialog that starts on its first button", async ({ isOwnRequest, name, buttons }) => {
    await mountTakeback(isOwnRequest);
    const dialog = screen.getByRole("dialog", { name });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    for (const button of buttons) {
      expect(dialog).toContainElement(screen.getByRole("button", { name: button }));
    }
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
    await waitFor(() => expect(screen.getByRole("button", { name: buttons[0] })).toHaveFocus());
  });

  it("wraps Tab and Shift+Tab inside the responder's dialog", async () => {
    const user = userEvent.setup();
    await mountTakeback(false);
    const decline = screen.getByRole("button", { name: "Decline" });
    const approve = screen.getByRole("button", { name: "Approve" });
    await waitFor(() => expect(decline).toHaveFocus());

    await user.tab();
    expect(approve).toHaveFocus();
    await user.tab();
    expect(decline).toHaveFocus();
    await user.tab({ shift: true });
    expect(approve).toHaveFocus();
  });

  it("keeps Tab on the requester's only button", async () => {
    const user = userEvent.setup();
    await mountTakeback(true);
    const cancel = screen.getByRole("button", { name: "Cancel request" });
    await waitFor(() => expect(cancel).toHaveFocus());

    await user.tab();
    expect(cancel).toHaveFocus();
  });

  it.each([
    { isOwnRequest: false, start: "Decline", handler: "onDecline" },
    { isOwnRequest: true, start: "Cancel request", handler: "onCancel" },
  ] as const)("answers Escape with $handler and leaves the game shortcuts alone", async ({ isOwnRequest, start, handler }) => {
    const user = userEvent.setup();
    const { handlers } = await mountTakeback(isOwnRequest);
    await waitFor(() => expect(screen.getByRole("button", { name: start })).toHaveFocus());

    await user.keyboard("{Escape}");

    expect(handlers[handler]).toHaveBeenCalledTimes(1);
    expect(handlers.onApprove).not.toHaveBeenCalled();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it("returns focus to the control that held it before the prompt opened", async () => {
    const { handlers, rerender } = await mountTakeback(false, false);
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    rerender(takeback(true, false, handlers));
    await waitFor(() => expect(screen.getByRole("button", { name: "Decline" })).toHaveFocus());

    rerender(takeback(false, false, handlers));
    await waitFor(() => expect(outside).toHaveFocus());
  });

  it.each([
    { isOwnRequest: false, button: "Approve", key: "{Enter}", handler: "onApprove" },
    { isOwnRequest: false, button: "Approve", key: " ", handler: "onApprove" },
    { isOwnRequest: false, button: "Decline", key: " ", handler: "onDecline" },
    { isOwnRequest: true, button: "Cancel request", key: "{Enter}", handler: "onCancel" },
    { isOwnRequest: true, button: "Cancel request", key: " ", handler: "onCancel" },
  ] as const)("activates the focused $button button on $key", async ({ isOwnRequest, button, key, handler }) => {
    const user = userEvent.setup();
    const { handlers } = await mountTakeback(isOwnRequest);

    const control = screen.getByRole("button", { name: button });
    control.focus();
    expect(control).toHaveFocus();

    await user.keyboard(key);

    expect(handlers[handler]).toHaveBeenCalledTimes(1);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  // The hook is live: a key that does not start inside the dialog still
  // reaches the game's shortcuts.
  it.each([
    { key: "Enter", action: SET_AUTO_PASS },
    { key: " ", action: PASS_PRIORITY },
  ])("keeps the global $key shortcut for keys outside the dialog", async ({ key, action }) => {
    await mountTakeback(false);

    fireEvent.keyDown(screen.getByRole("button", { name: "Outside shortcuts" }), { key });

    expect(dispatchActionMock.mock.calls).toEqual([[action]]);
    expect(screen.getByRole("button", { name: "Approve" })).toBeInTheDocument();
  });

  // A stray click on the backdrop must not leave focus on the page, where the
  // next Enter or Space would reach the game's shortcuts behind the dialog.
  it("declines on a backdrop click and keeps the next Enter and Space from the game", async () => {
    const user = userEvent.setup();
    const { handlers } = await mountTakeback(false);

    await pressActivationKeysAfterBackdropClick(user, screen.getByRole("dialog"));

    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
    expect(handlers.onDecline).toHaveBeenCalledTimes(1);
    expect(handlers.onApprove).not.toHaveBeenCalled();
    expect(screen.getByRole("button", { name: "Close Opp requests a takeback" })).toHaveFocus();
  });
});
