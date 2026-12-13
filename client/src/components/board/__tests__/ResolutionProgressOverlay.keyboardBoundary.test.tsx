import { act, cleanup, fireEvent, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { GameAction, GameEvent } from "../../../adapter/types.ts";
import { useGameStore } from "../../../stores/gameStore.ts";
import { holdsFullControl, usePreferencesStore } from "../../../stores/preferencesStore.ts";
import { gameStateFactory } from "../../../test/factories/gameStateFactory.ts";
import {
  PASS_PRIORITY,
  SET_AUTO_PASS,
  renderWithShortcuts,
  setShortcutGameState,
  snapshotShortcutEnvironment,
} from "../../../test/helpers/shortcutBoundaryHarness.tsx";
import { ResolutionProgressOverlay } from "../ResolutionProgressOverlay.tsx";

const dispatchActionMock = vi.hoisted(() => vi.fn<(action: GameAction) => Promise<void>>());
vi.mock("../../../game/dispatch.ts", () => ({ dispatchAction: dispatchActionMock }));

// Store fixture and mocked dispatch: the real global shortcut hook beside the
// real restored-automation notice under Priority. The notice is a live status
// region over a live board, not a dialog.
describe("ResolutionProgressOverlay global activation boundary", () => {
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

  function mountNotice() {
    setShortcutGameState(gameStateFactory.withPlayers(0, 1).priority(0).build(), storeDispatch);
    act(() => {
      useGameStore.setState({
        restoredStackAutomation: {
          outcome: "noop",
          automatedResolutionCount: 0,
          omittedEventCount: 0,
          logEntries: [],
        },
      });
    });
    renderWithShortcuts(<ResolutionProgressOverlay />);
  }

  it.each(["{Enter}", " "])("dismisses the notice from the focused button on %s", async (key) => {
    const user = userEvent.setup();
    mountNotice();
    screen.getByRole("button", { name: "Dismiss" }).focus();

    await user.keyboard(key);

    expect(useGameStore.getState().restoredStackAutomation).toBeNull();
    expect(dispatchActionMock).not.toHaveBeenCalled();
    expect(storeDispatch).not.toHaveBeenCalled();
  });

  it.each([
    { key: "Enter", action: SET_AUTO_PASS },
    { key: " ", action: PASS_PRIORITY },
  ])("keeps the global $key shortcut for focus outside the notice", ({ key, action }) => {
    mountNotice();
    const outside = screen.getByRole("button", { name: "Outside shortcuts" });
    outside.focus();

    fireEvent.keyDown(outside, { key });

    expect(dispatchActionMock.mock.calls).toEqual([[action]]);
    expect(screen.getByRole("button", { name: "Dismiss" })).toBeInTheDocument();
  });

  // Only Enter and Space stay on the button; the game's other shortcuts still
  // work with focus on it.
  it("lets the F full-control shortcut through from the focused button", () => {
    mountNotice();
    const dismiss = screen.getByRole("button", { name: "Dismiss" });
    dismiss.focus();
    const before = holdsFullControl(usePreferencesStore.getState().priorityPassingMode);

    fireEvent.keyDown(dismiss, { key: "f" });

    expect(holdsFullControl(usePreferencesStore.getState().priorityPassingMode)).toBe(!before);
  });
});
