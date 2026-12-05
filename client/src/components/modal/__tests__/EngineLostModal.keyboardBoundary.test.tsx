import { act, cleanup, fireEvent, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent } from "../../../adapter/types.ts";
import { notifyEngineLost, notifyEngineSlow } from "../../../game/engineRecovery.ts";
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
import { EngineLostModal } from "../EngineLostModal.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

// Store fixture and mocked dispatch: the real global shortcut hook beside the
// real engine-recovery modal under Priority, where Space would pass priority.
describe("EngineLostModal global activation boundary", () => {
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

  // Focus starts outside the modal so the close rows can see it return there.
  // FocusScope moves focus in on the next animation frame; every row lets that
  // frame pass so the initial focus cannot land after the row's own.
  async function mountModal(notify: () => void, autoPass = false) {
    const gameState = gameStateFactory
      .withPlayers(0, 1)
      .priority(0)
      .build({ auto_pass: autoPass ? ARMED_AUTO_PASS : {} });
    setShortcutGameState(gameState, storeDispatch);
    renderWithShortcuts(
      <MemoryRouter initialEntries={["/game/test-game"]}>
        <EngineLostModal />
        <Routes>
          <Route path="/game/:id" element={<div>Game route</div>} />
          <Route path="/" element={<div>Main menu route</div>} />
        </Routes>
      </MemoryRouter>
    );
    screen.getByRole("button", { name: "Outside shortcuts" }).focus();
    act(notify);
    await act(() => new Promise<number>(requestAnimationFrame));
  }

  it.each([
    { name: "Engine took too long", notify: () => notifyEngineSlow("submitAction-slow") },
    { name: "Engine connection lost", notify: () => notifyEngineLost("submitAction") },
  ])("exposes the $name prompt as a modal dialog named by its title", async ({ name, notify }) => {
    await mountModal(notify);
    const dialog = screen.getByRole("dialog", { name });
    expect(dialog).toHaveAttribute("aria-modal", "true");
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Reload" }));
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
  });

  it.each([
    { focused: "Continue waiting", notify: () => notifyEngineSlow("submitAction-slow") },
    { focused: "Reload", notify: () => notifyEngineLost("submitAction") },
  ])("moves focus to $focused when the prompt opens", async ({ focused, notify }) => {
    await mountModal(notify);
    expect(screen.getByRole("button", { name: focused })).toHaveFocus();
  });

  // Continue waiting leaves with the slow prompt, so Reload takes focus.
  it("moves focus to Reload when a slow prompt turns into a lost one", async () => {
    await mountModal(() => notifyEngineSlow("submitAction-slow"));
    expect(screen.getByRole("button", { name: "Continue waiting" })).toHaveFocus();

    act(() => notifyEngineLost("submitAction"));
    await act(() => new Promise<number>(requestAnimationFrame));

    expect(screen.getByRole("dialog", { name: "Engine connection lost" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Reload" })).toHaveFocus();
  });

  it.each(["{Enter}", " "])("continues waiting from the initially focused button on %s", async (key) => {
    const user = userEvent.setup();
    await mountModal(() => notifyEngineSlow("submitAction-slow"));
    expect(screen.getByRole("button", { name: "Continue waiting" })).toHaveFocus();

    await user.keyboard(key);

    expect(screen.queryByRole("button", { name: "Continue waiting" })).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Outside shortcuts" })).toHaveFocus();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it("wraps Tab and Shift+Tab inside the modal", async () => {
    const user = userEvent.setup();
    await mountModal(() => notifyEngineLost("submitAction"));
    const first = screen.getByRole("button", { name: "Show details" });
    const last = screen.getByRole("button", { name: "Reload" });
    expect(last).toHaveFocus();

    await user.tab();
    expect(first).toHaveFocus();

    await user.tab({ shift: true });
    expect(last).toHaveFocus();
  });

  it("continues waiting on Escape instead of cancelling auto-pass", async () => {
    const user = userEvent.setup();
    await mountModal(() => notifyEngineSlow("submitAction-slow"), true);

    await user.keyboard("{Escape}");

    expect(screen.queryByRole("dialog")).not.toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Outside shortcuts" })).toHaveFocus();
    expect(dispatchActionMock).not.toHaveBeenCalled();
  });

  // A lost engine offers no dismissal, so Escape stays inside and does nothing.
  it("keeps the lost-engine prompt open on Escape without cancelling auto-pass", async () => {
    const user = userEvent.setup();
    await mountModal(() => notifyEngineLost("submitAction"), true);

    await user.keyboard("{Escape}");

    expect(screen.getByRole("dialog", { name: "Engine connection lost" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Reload" })).toHaveFocus();
    expect(dispatchActionMock).not.toHaveBeenCalled();
  });

  it.each(["{Enter}", " "])("leaves for the main menu from the focused button on %s", async (key) => {
    const user = userEvent.setup();
    await mountModal(() => notifyEngineLost("submitAction"));
    const mainMenu = screen.getByRole("button", { name: "Main Menu" });
    mainMenu.focus();

    await user.keyboard(key);

    expect(screen.getByText("Main menu route")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Main Menu" })).not.toBeInTheDocument();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  // Focus moved off the modal still reaches the game's shortcuts.
  it.each([
    { key: "Enter", action: SET_AUTO_PASS },
    { key: " ", action: PASS_PRIORITY },
  ])("keeps the global $key shortcut for focus outside the modal", async ({ key, action }) => {
    await mountModal(() => notifyEngineSlow("submitAction-slow"));
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    fireEvent.keyDown(outside, { key });

    expect(dispatchActionMock.mock.calls).toEqual([[action]]);
    expect(screen.getByRole("button", { name: "Continue waiting" })).toBeInTheDocument();
  });

  // A stray click on the backdrop must not leave focus on the page, where the
  // next Enter or Space would reach the game's shortcuts behind the dialog.
  it("ignores a backdrop click on the lost-engine prompt and keeps the next Enter and Space from the game", async () => {
    const user = userEvent.setup();
    await mountModal(() => notifyEngineLost("submitAction"));
    const reload = screen.getByRole("button", { name: "Reload" });
    expect(reload).toHaveFocus();

    await pressActivationKeysAfterBackdropClick(user, screen.getByRole("dialog"));

    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
    expect(screen.getByRole("dialog", { name: "Engine connection lost" })).toBeInTheDocument();
    expect(reload).toHaveFocus();
  });
});
