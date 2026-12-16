import { cleanup, fireEvent, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { AttackTarget, GameAction, GameEvent, ObjectId } from "../../../adapter/types.ts";
import { gameObjectFactory } from "../../../test/factories/gameObjectFactory.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import {
  ARMED_AUTO_PASS,
  CANCEL_AUTO_PASS,
  SET_AUTO_PASS,
  renderWithShortcuts,
  setShortcutGameState,
  snapshotShortcutEnvironment,
} from "../../../test/helpers/shortcutBoundaryHarness.tsx";
import { AttackTargetPicker } from "../AttackTargetPicker.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

const TARGETS: AttackTarget[] = [{ type: "Player", data: 1 }, { type: "Player", data: 2 }];
const ATTACKERS: ObjectId[] = [101, 102];
const PEEK = "Move dialog out of the way";
const RESTORE = "Restore dialog";

// Store fixture and mocked dispatch: the real global shortcut hook beside the
// real attack-target picker during the declare-attackers step.
describe("AttackTargetPicker global activation boundary", () => {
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

  function mountPicker(autoPass = false) {
    const attackers = ATTACKERS.map((id) =>
      gameObjectFactory.withId(id).named("Goblin").creature(1, 1).ownedBy(0).build(),
    );
    const gameState = gameStateFactory
      .withPlayers(0, 1, 2)
      .withObjects(...attackers)
      .declareAttackers({ valid_attacker_ids: ATTACKERS, valid_attack_targets: TARGETS })
      .build({ auto_pass: autoPass ? ARMED_AUTO_PASS : {} });
    setShortcutGameState(gameState, storeDispatch);
    const handlers = { onConfirm: vi.fn(), onCancel: vi.fn() };
    renderWithShortcuts(
      <AttackTargetPicker validTargets={TARGETS} selectedAttackers={ATTACKERS} {...handlers} />
    );
    return handlers;
  }

  function expectNoDispatch(handlers: ReturnType<typeof mountPicker>) {
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
    expect(handlers.onConfirm).not.toHaveBeenCalled();
    expect(handlers.onCancel).not.toHaveBeenCalled();
  }

  // The wrapper, not the card, is the dialog: the PeekTab sits outside the card.
  it("exposes the picker and its peek tab as one dialog named by its heading", () => {
    mountPicker();
    const dialog = screen.getByRole("dialog", { name: "Choose Attack Target" });
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Distribute" }));
    expect(dialog).toContainElement(screen.getByRole("button", { name: PEEK }));
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
  });

  it.each(["{Enter}", " "])("switches to distribute mode from the focused toggle on %s", async (key) => {
    const user = userEvent.setup();
    const handlers = mountPicker();
    const toggle = screen.getByRole("button", { name: "Distribute" });
    toggle.focus();
    expect(toggle).toHaveFocus();

    await user.keyboard(key);

    expect(screen.getByRole("list", { name: "Attack totals" })).toBeInTheDocument();
    expectNoDispatch(handlers);
  });

  it.each(["{Enter}", " "])("peeks the dialog from the focused peek tab on %s", async (key) => {
    const user = userEvent.setup();
    const handlers = mountPicker();
    const peek = screen.getByRole("button", { name: PEEK });
    peek.focus();
    expect(peek).toHaveFocus();

    await user.keyboard(key);

    expect(screen.getByRole("button", { name: RESTORE })).toBeInTheDocument();
    expectNoDispatch(handlers);
  });

  // The restore tab renders outside the slid-away dialog by design, so it
  // keeps its own activation keys.
  it.each(["{Enter}", " "])("restores the dialog from the focused restore tab on %s", async (key) => {
    const user = userEvent.setup();
    const handlers = mountPicker();
    fireEvent.click(screen.getByRole("button", { name: PEEK }));
    const restore = screen.getByRole("button", { name: RESTORE });
    expect(screen.getByRole("dialog", { name: "Choose Attack Target" })).not.toContainElement(restore);
    restore.focus();
    expect(restore).toHaveFocus();

    await user.keyboard(key);

    expect(screen.queryByRole("button", { name: RESTORE })).not.toBeInTheDocument();
    expectNoDispatch(handlers);
  });

  it("leaves Escape on the restore tab to the global auto-pass cancel", () => {
    mountPicker(true);
    fireEvent.click(screen.getByRole("button", { name: PEEK }));

    fireEvent.keyDown(screen.getByRole("button", { name: RESTORE }), { key: "Escape" });

    expect(dispatchActionMock.mock.calls).toEqual([[CANCEL_AUTO_PASS]]);
  });

  // The picker does not trap focus, so a key pressed with focus moved outside it
  // still reaches the game's shortcuts.
  it("keeps Enter's auto-pass toggle for focus outside the picker", () => {
    mountPicker();
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    fireEvent.keyDown(outside, { key: "Enter" });

    expect(dispatchActionMock.mock.calls).toEqual([[SET_AUTO_PASS]]);
  });
});
