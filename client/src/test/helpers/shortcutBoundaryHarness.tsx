import { fireEvent, render, renderHook } from "@testing-library/react";
import type { UserEvent } from "@testing-library/user-event";
import { act, type ReactNode } from "react";

import type { GameAction, GameState } from "../../adapter/types";
import { useKeyboardShortcuts } from "../../hooks/useKeyboardShortcuts";
import { type GameStore, useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
import { passTurnEnvelopes } from "../factories/passTurnEnvelopes";
import { setGameStoreForTest } from "./gameStoreHelpers";

/** The actions the global shortcuts send for Enter, Space and an armed Escape. */
export const SET_AUTO_PASS: GameAction = {
  type: "SetAutoPass",
  data: { mode: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" } },
};
export const PASS_PRIORITY: GameAction = { type: "PassPriority" };
export const CANCEL_AUTO_PASS: GameAction = { type: "CancelAutoPass" };

/** The local seat's armed auto-pass session, as Enter would set it. */
export const ARMED_AUTO_PASS: GameState["auto_pass"] = {
  0: { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" },
};

/**
 * Renders `ui` beside the real global game shortcuts and a button, named
 * "Outside shortcuts", that sits outside every dialog boundary for reach
 * controls. The returned `rerender` keeps that button mounted, so focus left
 * on it survives an overlay opening or closing.
 */
export function renderWithShortcuts(ui: ReactNode) {
  renderHook(() => useKeyboardShortcuts());
  const withOutside = (node: ReactNode) => (
    <>
      <button type="button">Outside shortcuts</button>
      {node}
    </>
  );
  const result = render(withOutside(ui));
  return { ...result, rerender: (next: ReactNode) => result.rerender(withOutside(next)) };
}

/**
 * Clicks the backdrop behind `dialog`, then presses Enter and Space wherever
 * that click left focus, as a player would after a stray click. The backdrop is
 * the dialog's preceding sibling; on surfaces with no dismissal it has no role
 * to query by. The keys are plain keydowns, so they test whether the game's
 * shortcuts see them without also activating whatever control holds focus.
 */
export async function pressActivationKeysAfterBackdropClick(
  user: UserEvent,
  dialog: HTMLElement,
): Promise<void> {
  const backdrop = dialog.previousElementSibling;
  if (!(backdrop instanceof HTMLElement)) throw new Error("dialog has no backdrop before it");
  await user.click(backdrop);
  const focused = document.activeElement ?? document.body;
  fireEvent.keyDown(focused, { key: "Enter" });
  fireEvent.keyDown(focused, { key: " " });
}

/**
 * Snapshots the stores and persisted keys a shortcut-boundary test mutates.
 * Returns a function that restores them; call it after `cleanup()` so no
 * mounted component reacts to the restore.
 */
export function snapshotShortcutEnvironment(): () => void {
  const game = useGameStore.getState();
  const multiplayer = useMultiplayerStore.getState();
  const preferences = usePreferencesStore.getState();
  const ui = useUiStore.getState();
  const storage = ["phase-preferences", "phase-multiplayer"].map(
    (key) => [key, localStorage.getItem(key)] as const,
  );
  return () => {
    useGameStore.setState(game, true);
    useMultiplayerStore.setState(multiplayer, true);
    usePreferencesStore.setState(preferences, true);
    useUiStore.setState(ui, true);
    for (const [key, value] of storage) {
      if (value === null) localStorage.removeItem(key);
      else localStorage.setItem(key, value);
    }
  };
}

/**
 * Seats the local player as seat 0 of an AI game in `gameState`, with the help
 * sheet and flex-layout edit mode closed so every shortcut is live.
 */
export function setShortcutGameState(
  gameState: GameState,
  dispatch: GameStore["dispatch"],
): void {
  // The engine publishes who can cancel a request; the local seat's own armed
  // request is one it can cancel.
  const viewerInteraction = gameState.auto_pass?.[0] ? passTurnEnvelopes.plainOwnRequest.viewerInteraction : null;
  setGameStoreForTest({ gameState, gameMode: "ai", dispatch, viewerInteraction });
  act(() => {
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, playerNames: new Map() });
    useUiStore.setState({ helpSheetOpen: false, flexEditMode: false });
  });
}
