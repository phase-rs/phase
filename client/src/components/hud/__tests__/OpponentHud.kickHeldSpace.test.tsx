import { act, cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent } from "../../../adapter/types.ts";
import { useMultiplayerStore } from "../../../stores/multiplayerStore.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import {
  renderWithShortcuts,
  setShortcutGameState,
  snapshotShortcutEnvironment,
} from "../../../test/helpers/shortcutBoundaryHarness.tsx";
import { OpponentHud } from "../OpponentHud.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

// The Kick control is a span with its own keydown handler, nested in an
// opponent's tab: a Space held on the tab and Tabbed onto it must not reach it.
describe("OpponentHud Kick under a held Space", () => {
  const storeDispatch = vi.fn<(action: GameAction) => Promise<GameEvent[]>>();
  let restoreEnvironment: () => void;

  beforeEach(() => {
    restoreEnvironment = snapshotShortcutEnvironment();
    dispatchActionMock.mockReset().mockResolvedValue(undefined);
    storeDispatch.mockReset().mockResolvedValue([]);
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false });
    useUiStore.setState({ focusedOpponent: 1 });
    setShortcutGameState(gameStateFactory.withPlayers(0, 1, 2).priority(0).build(), storeDispatch);
  });

  afterEach(() => {
    cleanup();
    restoreEnvironment();
    vi.clearAllMocks();
  });

  it("leaves it closed when Enter is held on Cancel and focus returns to a mouse-clicked Kick", async () => {
    const user = userEvent.setup();
    renderWithShortcuts(<OpponentHud onKickPlayer={vi.fn()} />);
    const kick = screen.getByRole("button", { name: "Kick player 2" });
    await user.click(kick);
    await act(() => new Promise<number>(requestAnimationFrame));
    const cancel = screen.getByRole("button", { name: "Cancel" });
    expect(cancel).toHaveFocus();

    await user.keyboard("{Enter>}");
    await waitFor(() => expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument());
    await waitFor(() => expect(kick).toHaveFocus());
    fireEvent.keyDown(kick, { key: "Enter", code: "Enter", repeat: true });
    await user.keyboard("{/Enter}");
    await act(() => new Promise<number>(requestAnimationFrame));

    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it("leaves the confirmation closed until a fresh Space", async () => {
    const user = userEvent.setup();
    renderWithShortcuts(<OpponentHud onKickPlayer={vi.fn()} />);
    const kick = screen.getByRole("button", { name: "Kick player 2" });
    const tab = kick.closest("button") as HTMLElement;
    for (let i = 0; i < 10 && document.activeElement !== tab; i++) await user.tab();
    expect(tab).toHaveFocus();

    fireEvent.keyDown(tab, { key: " ", code: "Space" });
    for (let i = 0; i < 10 && document.activeElement !== kick; i++) await user.tab();
    expect(kick).toHaveFocus();
    fireEvent.keyDown(kick, { key: " ", code: "Space", repeat: true });
    fireEvent.keyUp(kick, { key: " ", code: "Space" });
    expect(screen.queryByRole("alertdialog")).not.toBeInTheDocument();

    fireEvent.keyDown(kick, { key: " ", code: "Space" });
    await act(() => new Promise<number>(requestAnimationFrame));
    expect(screen.getByRole("alertdialog")).toBeInTheDocument();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });
});
