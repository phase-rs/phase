import { cleanup, fireEvent, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent } from "../../../adapter/types.ts";
import {
  buildTargetSelectionProgress,
  buildTargetSelectionSlot,
  gameStateFactory,
} from "../../../test/factories/gameStateFactory.ts";
import {
  SET_AUTO_PASS,
  renderWithShortcuts,
  setShortcutGameState,
  snapshotShortcutEnvironment,
} from "../../../test/helpers/shortcutBoundaryHarness.tsx";
import { TargetingOverlay } from "../TargetingOverlay.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

const DESCRIPTION = "A description that overflows the caption.";
const SHOW_DESCRIPTION = `Show the full description: ${DESCRIPTION}`;

function mockDescriptionOverflow(overflowing: boolean): void {
  vi.spyOn(HTMLDivElement.prototype, "clientWidth", "get").mockReturnValue(100);
  vi.spyOn(HTMLDivElement.prototype, "scrollWidth", "get").mockReturnValue(overflowing ? 120 : 100);
}

// Store fixture and mocked dispatch: the real global shortcut hook beside the
// real click-through targeting overlay for a trigger's player target.
describe("TargetingOverlay global activation boundary", () => {
  const storeDispatch = vi.fn<(action: GameAction) => Promise<GameEvent[]>>();
  let restoreEnvironment: () => void;

  beforeEach(() => {
    restoreEnvironment = snapshotShortcutEnvironment();
    dispatchActionMock.mockReset().mockResolvedValue(undefined);
    storeDispatch.mockReset().mockResolvedValue([]);
    mockDescriptionOverflow(true);
  });

  afterEach(() => {
    cleanup();
    restoreEnvironment();
    vi.restoreAllMocks();
    vi.clearAllMocks();
  });

  function mountTargeting() {
    const gameState = gameStateFactory
      .withPlayers(0, 1)
      .triggerTargetSelection({
        player: 0,
        target_slots: [buildTargetSelectionSlot({ legal_targets: [{ Player: 1 }] })],
        selection: buildTargetSelectionProgress({ current_legal_targets: [{ Player: 1 }] }),
        description: DESCRIPTION,
      })
      // The overlay names the offer from the engine's classification.
      .build({ derived: { current_target_kind: { type: "Players" } } });
    setShortcutGameState(gameState, storeDispatch);
    renderWithShortcuts(
      <TargetingOverlay />
    );
  }

  it("exposes the overlay as a dialog named by its instruction", () => {
    mountTargeting();
    const dialog = screen.getByRole("dialog", { name: "a player" });
    expect(dialog).not.toHaveAttribute("aria-modal");
    expect(dialog).toContainElement(screen.getByRole("button", { name: SHOW_DESCRIPTION }));
    expect(dialog).toContainElement(screen.getByRole("button", { name: "Choose: Opp 2" }));
    expect(dialog).not.toContainElement(screen.getByRole("button", { name: "Outside shortcuts" }));
  });

  it.each(["{Enter}", " "])("opens the focused description disclosure on %s", async (key) => {
    const user = userEvent.setup();
    mountTargeting();

    const disclosure = screen.getByRole("button", { name: SHOW_DESCRIPTION });
    disclosure.focus();
    expect(disclosure).toHaveAttribute("aria-expanded", "false");

    await user.keyboard(key);

    expect(disclosure).toHaveAttribute("aria-expanded", "true");
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it.each(["{Enter}", " "])("commits the focused player target on %s", async (key) => {
    const user = userEvent.setup();
    mountTargeting();

    const target = screen.getByRole("button", { name: "Choose: Opp 2" });
    target.focus();
    expect(target).toHaveFocus();

    await user.keyboard(key);

    expect(storeDispatch.mock.calls).toEqual([
      [{ type: "ChooseTarget", data: { target: { Player: 1 } } }],
    ]);
    expect(dispatchActionMock).not.toHaveBeenCalled();
  });

  // The overlay never takes focus and leaves the board live, so a key pressed
  // with focus outside it still reaches the game's shortcuts.
  it("keeps Enter's auto-pass toggle for focus outside the overlay", () => {
    mountTargeting();
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    fireEvent.keyDown(outside, { key: "Enter" });

    expect(dispatchActionMock.mock.calls).toEqual([[SET_AUTO_PASS]]);
    expect(storeDispatch).not.toHaveBeenCalled();
  });
});
