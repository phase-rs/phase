import { act, cleanup, fireEvent, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent } from "../../../adapter/types.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import {
  PASS_PRIORITY,
  SET_AUTO_PASS,
  renderWithShortcuts,
  setShortcutGameState,
  snapshotShortcutEnvironment,
} from "../../../test/helpers/shortcutBoundaryHarness.tsx";
import { MobileHandDrawer } from "../MobileHandDrawer.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));
vi.mock("../../../hooks/useCardImage.ts", () => ({
  useCardImage: () => ({ src: "card.png", isLoading: false, isRotated: false, isFlip: false }),
}));

const CARD = gameObjectFactory.creature().inHand().named("Grizzly Bears").withId(7).ownedBy(0).controlledBy(0).build();

// Store fixture and mocked dispatch: the real global shortcut hook beside the
// real full-screen hand drawer under Priority, with one unplayable card in hand.
describe("MobileHandDrawer global activation boundary", () => {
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

  function mountDrawer() {
    setShortcutGameState(
      gameStateFactory
        .withPlayers({ id: 0, hand: [CARD.id] }, 1)
        .withObjects(CARD)
        .priority(0)
        .build(),
      storeDispatch,
    );
    act(() => useUiStore.setState({ mobileHandOpen: true }));
    renderWithShortcuts(<MobileHandDrawer />);
  }

  it("exposes the drawer as a modal dialog named by its title", () => {
    mountDrawer();
    const dialog = screen.getByRole("dialog", { name: "Hand (1)" });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Close" }));
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Grizzly Bears" }));
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
  });

  it.each(["{Enter}", " "])("closes the drawer from the focused close button on %s", async (key) => {
    const user = userEvent.setup();
    mountDrawer();
    screen.getByRole("button", { name: "Close" }).focus();

    await user.keyboard(key);

    expect(useUiStore.getState().mobileHandOpen).toBe(false);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it.each(["{Enter}", " "])("inspects the focused hand card on %s", async (key) => {
    const user = userEvent.setup();
    mountDrawer();
    screen.getByRole("button", { name: "Grizzly Bears" }).focus();

    await user.keyboard(key);

    expect(useUiStore.getState().inspectedObjectId).toBe(CARD.id);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it.each([
    { key: "Enter", action: SET_AUTO_PASS },
    { key: " ", action: PASS_PRIORITY },
  ])("keeps the global $key shortcut for focus outside the drawer", ({ key, action }) => {
    mountDrawer();
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    fireEvent.keyDown(outside, { key });

    expect(dispatchActionMock.mock.calls).toEqual([[action]]);
  });
});
