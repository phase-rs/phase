import { act, cleanup, fireEvent, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent } from "../../../adapter/types.ts";
import { useUiStore } from "../../../stores/uiStore.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import {
  ARMED_AUTO_PASS,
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

  // The drawer opens from the hand with focus outside it, here on the outside
  // button. FocusScope moves focus in on the next animation frame; every row
  // lets that frame pass.
  async function mountDrawer(autoPass = false) {
    setShortcutGameState(
      gameStateFactory
        .withPlayers({ id: 0, hand: [CARD.id] }, 1)
        .withObjects(CARD)
        .priority(0)
        .build({ auto_pass: autoPass ? ARMED_AUTO_PASS : {} }),
      storeDispatch,
    );
    renderWithShortcuts(<MobileHandDrawer />);
    screen.getByRole("button", { name: "Outside shortcuts" }).focus();
    act(() => useUiStore.setState({ mobileHandOpen: true }));
    await act(() => new Promise<number>(requestAnimationFrame));
  }

  it("exposes the drawer as a modal dialog named by its title", async () => {
    await mountDrawer();
    const dialog = screen.getByRole("dialog", { name: "Hand (1)" });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Close" }));
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Grizzly Bears" }));
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
  });

  it("sizes Close for coarse pointers without a tablet viewport requirement", async () => {
    await mountDrawer();
    const close = screen.getByRole("button", { name: "Close" });
    expect(close.classList.contains("pointer-coarse:min-h-11")).toBe(true);
    expect(close.classList.contains("pointer-coarse:min-w-11")).toBe(true);
  });

  it("moves focus to Close when the drawer opens", async () => {
    await mountDrawer();
    expect(screen.getByRole("button", { name: "Close" })).toHaveFocus();
  });

  it.each(["{Enter}", " "])("closes the drawer from the focused close button on %s", async (key) => {
    const user = userEvent.setup();
    await mountDrawer();
    expect(screen.getByRole("button", { name: "Close" })).toHaveFocus();

    await user.keyboard(key);

    expect(useUiStore.getState().mobileHandOpen).toBe(false);
    expect(screen.getByRole("button", { name: "Outside shortcuts" })).toHaveFocus();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it.each(["{Enter}", " "])("inspects the focused hand card on %s", async (key) => {
    const user = userEvent.setup();
    await mountDrawer();
    screen.getByRole("button", { name: "Grizzly Bears" }).focus();

    await user.keyboard(key);

    expect(useUiStore.getState().inspectedObjectId).toBe(CARD.id);
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it("wraps Tab and Shift+Tab inside the drawer", async () => {
    const user = userEvent.setup();
    await mountDrawer();
    const first = screen.getByRole("button", { name: "Close" });
    const last = screen.getByRole("button", { name: "Grizzly Bears" });

    await user.tab({ shift: true });
    expect(last).toHaveFocus();

    await user.tab();
    expect(first).toHaveFocus();
  });

  it("closes on Escape instead of cancelling auto-pass", async () => {
    const user = userEvent.setup();
    await mountDrawer(true);

    await user.keyboard("{Escape}");

    expect(useUiStore.getState().mobileHandOpen).toBe(false);
    expect(screen.getByRole("button", { name: "Outside shortcuts" })).toHaveFocus();
    expect(dispatchActionMock).not.toHaveBeenCalled();
  });

  // The sticky card preview renders outside the drawer; Escape from its
  // controls still closes the drawer.
  it("closes on Escape with focus outside the drawer", async () => {
    const user = userEvent.setup();
    await mountDrawer();
    screen.getByRole("button", { name: "Outside shortcuts" }).focus();

    await user.keyboard("{Escape}");

    expect(useUiStore.getState().mobileHandOpen).toBe(false);
  });

  it.each([
    { key: "Enter", action: SET_AUTO_PASS },
    { key: " ", action: PASS_PRIORITY },
  ])("keeps the global $key shortcut for focus outside the drawer", async ({ key, action }) => {
    await mountDrawer();
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    fireEvent.keyDown(outside, { key });

    expect(dispatchActionMock.mock.calls).toEqual([[action]]);
  });
});
