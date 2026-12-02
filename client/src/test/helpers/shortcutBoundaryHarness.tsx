import { render, renderHook } from "@testing-library/react";
import { act, type ReactNode } from "react";

import type { GameAction, GameState } from "../../adapter/types";
import { useKeyboardShortcuts } from "../../hooks/useKeyboardShortcuts";
import { type GameStore, useGameStore } from "../../stores/gameStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { useUiStore } from "../../stores/uiStore";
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
  setGameStoreForTest({ gameState, gameMode: "ai", dispatch });
  act(() => {
    useMultiplayerStore.setState({ activePlayerId: 0, isSpectator: false, playerNames: new Map() });
    useUiStore.setState({ helpSheetOpen: false, flexEditMode: false });
  });
}
