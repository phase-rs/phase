import { act, cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent, WaitingFor } from "../../../adapter/types.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import {
  SET_AUTO_PASS,
  renderWithShortcuts,
  setShortcutGameState,
  pressActivationKeysAfterBackdropClick,
  snapshotShortcutEnvironment,
} from "../../../test/helpers/shortcutBoundaryHarness.tsx";
import { UnhandledWaitingForModal } from "../UnhandledWaitingForModal.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));
const copyTextMock = vi.hoisted(() => vi.fn<(text: string) => Promise<boolean>>());
vi.mock("../../../services/copyText.ts", () => ({ copyText: copyTextMock }));

// An engine-only WaitingFor variant the frontend has no UI for.
const ORPHAN = { type: "OrphanEngineChoice", data: { player: 0 } } as unknown as WaitingFor;

// Store fixture, mocked dispatch and mocked clipboard: the real global shortcut
// hook beside the real fail-loud safety net, which takes focus on mount.
describe("UnhandledWaitingForModal global activation boundary", () => {
  const storeDispatch = vi.fn<(action: GameAction) => Promise<GameEvent[]>>();
  let restoreEnvironment: () => void;

  beforeEach(() => {
    restoreEnvironment = snapshotShortcutEnvironment();
    dispatchActionMock.mockReset().mockResolvedValue(undefined);
    storeDispatch.mockReset().mockResolvedValue([]);
    copyTextMock.mockReset().mockResolvedValue(true);
  });

  afterEach(() => {
    cleanup();
    restoreEnvironment();
    vi.clearAllMocks();
  });

  const priority = () => gameStateFactory.withPlayers(0, 1).priority(0).build();
  const orphan = () => gameStateFactory.withPlayers(0, 1).waitingFor(ORPHAN).build();

  // FocusScope moves focus to "Copy diagnostic" on the next animation frame;
  // every row lets that frame pass so the initial focus cannot land after the
  // row's own.
  async function mountUnhandled(gameState = orphan()) {
    setShortcutGameState(gameState, storeDispatch);
    const onExit = vi.fn();
    renderWithShortcuts(
      <UnhandledWaitingForModal onExit={onExit} exitLabel="Return to menu" />
    );
    await act(() => new Promise<number>(requestAnimationFrame));
    return onExit;
  }

  it("exposes the safety net as a modal dialog that starts on Copy diagnostic", async () => {
    await mountUnhandled();
    const dialog = screen.getByRole("dialog", { name: "Action required, but UI is missing" });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Return to menu" }));
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Copy diagnostic" })).toHaveFocus());
  });

  it("copies the diagnostic, never exits, on a stray Enter right after it opens", async () => {
    const user = userEvent.setup();
    const onExit = await mountUnhandled();
    await waitFor(() => expect(screen.getByRole("button", { name: "Copy diagnostic" })).toHaveFocus());

    await user.keyboard("{Enter}");

    expect(copyTextMock).toHaveBeenCalledTimes(1);
    expect(onExit).not.toHaveBeenCalled();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it.each(["{Enter}", " "])("activates the focused exit button on %s", async (key) => {
    const user = userEvent.setup();
    const onExit = await mountUnhandled();
    const exit = screen.getByRole("button", { name: "Return to menu" });
    exit.focus();
    expect(exit).toHaveFocus();

    await user.keyboard(key);

    expect(onExit).toHaveBeenCalledTimes(1);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it("wraps Tab and Shift+Tab inside the dialog", async () => {
    const user = userEvent.setup();
    await mountUnhandled();
    const copy = screen.getByRole("button", { name: "Copy diagnostic" });
    const exit = screen.getByRole("button", { name: "Return to menu" });
    await waitFor(() => expect(copy).toHaveFocus());

    await user.tab({ shift: true });
    expect(exit).toHaveFocus();
    await user.tab();
    expect(copy).toHaveFocus();
  });

  // The game cannot continue past this state, so Escape has no dismissal.
  it("ignores Escape: the dialog stays open and nothing exits or dispatches", async () => {
    const user = userEvent.setup();
    const onExit = await mountUnhandled();
    await waitFor(() => expect(screen.getByRole("button", { name: "Copy diagnostic" })).toHaveFocus());

    await user.keyboard("{Escape}");

    expect(onExit).not.toHaveBeenCalled();
    expect(screen.getByRole("dialog", { name: "Action required, but UI is missing" })).toBeInTheDocument();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it("returns focus to the control that held it once the orphan state clears", async () => {
    await mountUnhandled(priority());
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    setShortcutGameState(orphan(), storeDispatch);
    await waitFor(() => expect(screen.getByRole("button", { name: "Copy diagnostic" })).toHaveFocus());

    setShortcutGameState(priority(), storeDispatch);
    await waitFor(() => expect(outside).toHaveFocus());
    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
  });

  // The hook is live: a key that does not start inside the dialog still
  // reaches the game's shortcuts.
  it("keeps Enter's auto-pass toggle for keys outside the dialog", async () => {
    await mountUnhandled();

    fireEvent.keyDown(screen.getByRole("button", { name: "Outside shortcuts" }), { key: "Enter" });

    expect(dispatchActionMock.mock.calls).toEqual([[SET_AUTO_PASS]]);
  });

  // A stray click on the backdrop must not leave focus on the page, where the
  // next Enter or Space would reach the game's shortcuts behind the dialog.
  it("ignores a backdrop click and keeps the next Enter and Space from the game", async () => {
    const user = userEvent.setup();
    const onExit = await mountUnhandled();
    const copy = screen.getByRole("button", { name: "Copy diagnostic" });
    await waitFor(() => expect(copy).toHaveFocus());

    await pressActivationKeysAfterBackdropClick(user, screen.getByRole("dialog"));

    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
    expect(onExit).not.toHaveBeenCalled();
    expect(copy).toHaveFocus();
  });
});
