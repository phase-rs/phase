import { cleanup, fireEvent, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent, WaitingFor } from "../../../adapter/types.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import {
  SET_AUTO_PASS,
  renderWithShortcuts,
  setShortcutGameState,
  snapshotShortcutEnvironment,
} from "../../../test/helpers/shortcutBoundaryHarness.tsx";
import { UnhandledWaitingForModal } from "../UnhandledWaitingForModal.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

// An engine-only WaitingFor variant the frontend has no UI for.
const ORPHAN = { type: "OrphanEngineChoice", data: { player: 0 } } as unknown as WaitingFor;

// Store fixture and mocked dispatch: the real global shortcut hook beside the
// real fail-loud safety net, whose exit button takes focus on mount.
describe("UnhandledWaitingForModal global activation boundary", () => {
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

  function mountUnhandled() {
    setShortcutGameState(gameStateFactory.withPlayers(0, 1).waitingFor(ORPHAN).build(), storeDispatch);
    const onExit = vi.fn();
    renderWithShortcuts(
      <UnhandledWaitingForModal onExit={onExit} exitLabel="Return to menu" />
    );
    return onExit;
  }

  it("exposes the safety net as a modal dialog named by its title", () => {
    mountUnhandled();
    const dialog = screen.getByRole("dialog", { name: "Action required, but UI is missing" });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Return to menu" }));
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
  });

  it.each(["{Enter}", " "])("activates the exit button it focuses on mount on %s", async (key) => {
    const user = userEvent.setup();
    const onExit = mountUnhandled();
    expect(screen.getByRole("button", { name: "Return to menu" })).toHaveFocus();

    await user.keyboard(key);

    expect(onExit).toHaveBeenCalledTimes(1);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it("keeps Enter's auto-pass toggle for focus outside the dialog", () => {
    mountUnhandled();
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    fireEvent.keyDown(outside, { key: "Enter" });

    expect(dispatchActionMock.mock.calls).toEqual([[SET_AUTO_PASS]]);
  });
});
