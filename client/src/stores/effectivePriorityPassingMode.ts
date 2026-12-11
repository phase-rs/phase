import type { PriorityPassingMode } from "../adapter/types";
import { getPlayerId, usePlayerId } from "../hooks/usePlayerId";
import { useGameStore } from "./gameStore";
import { usePreferencesStore } from "./preferencesStore";

/**
 * The single reader and writer of the priority mode the UI shows.
 *
 * CR 117.1: Full Control is a standing refusal to give up any priority window,
 * so the mode has to be engine state, not a frontend flag. The saved preference
 * is only the standing base mode (Normal, Fewer stops, Full Control); it is sent
 * once per engine session and whenever it changes. Auto-pass is never saved: the
 * player picks it as a one-shot request, and from then on it lives in the engine,
 * which ends it when that player's next turn begins. So the mode shown is the
 * pick still on its way, else a live engine Auto-pass, else the preference.
 */
export function effectivePriorityPassingMode(): PriorityPassingMode {
  const { priorityModeRequest, gameSessionGeneration, gameState } = useGameStore.getState();
  if (priorityModeRequest && priorityModeRequest.generation === gameSessionGeneration) {
    return priorityModeRequest.mode;
  }
  if (gameState?.priority_passing_modes?.[getPlayerId()] === "AutoPass") return "AutoPass";
  return usePreferencesStore.getState().priorityPassingMode;
}

/**
 * Whether an Auto-pass pick has outlived the turn it was made on. The pick lasts
 * until its owner's next turn begins, so when the board has moved to another turn
 * that is the owner's own (the last pass before it was in flight) the boundary it
 * was made for has already been crossed, and it must not be installed after that
 * turn's expiry. A move to an opponent's turn crosses no boundary: the pick is
 * installed and lasts through that turn. A pick whose turn is unknown, or that is
 * not Auto-pass, never has.
 */
export function autoPassPickOutlivedItsTurn(): boolean {
  const { priorityModeRequest, gameState } = useGameStore.getState();
  return priorityModeRequest?.mode === "AutoPass"
    && priorityModeRequest.turn !== undefined
    && gameState !== null
    && gameState.turn_number !== priorityModeRequest.turn
    && gameState.active_player === getPlayerId();
}

/** React form of {@link effectivePriorityPassingMode}. */
export function useEffectivePriorityPassingMode(): PriorityPassingMode {
  const playerId = usePlayerId();
  const requested = useGameStore((s) =>
    s.priorityModeRequest && s.priorityModeRequest.generation === s.gameSessionGeneration
      ? s.priorityModeRequest.mode
      : null,
  );
  const engineAutoPass = useGameStore(
    (s) => s.gameState?.priority_passing_modes?.[playerId] === "AutoPass",
  );
  const preference = usePreferencesStore((s) => s.priorityPassingMode);
  return requested ?? (engineAutoPass ? "AutoPass" : preference);
}

/**
 * Take the player's pick. A base mode is saved. The engine is asked directly
 * when the pick is Auto-pass, when it is the mode already saved, or when an Auto-pass
 * is live or still on its way: the preference sync leaves those to this request, so
 * picking a base mode (even the one already saved) turns Auto-pass off, including one
 * the engine accepted that the last board does not show yet. Picking Auto-pass while it
 * is already the shown mode sends nothing: a repeat could otherwise land after
 * the engine ended it at this player's turn start and arm it again.
 */
export function selectPriorityMode(mode: PriorityPassingMode): void {
  if (mode === "AutoPass" && effectivePriorityPassingMode() === "AutoPass") return;
  const { priorityModeRequest, gameSessionGeneration, gameState } = useGameStore.getState();
  // Re-picking the saved mode is asked of the engine too: the preference sync skips a
  // write it believes is already there, but the last board can lag an Auto-pass the
  // engine has accepted, and an explicit pick must end it. The re-send is idempotent.
  const alreadySaved = mode !== "AutoPass" && usePreferencesStore.getState().priorityPassingMode === mode;
  const request = mode === "AutoPass"
    || alreadySaved
    || gameState?.priority_passing_modes?.[getPlayerId()] === "AutoPass"
    || Boolean(priorityModeRequest && priorityModeRequest.generation === gameSessionGeneration);
  if (mode !== "AutoPass") usePreferencesStore.getState().setPriorityPassingMode(mode);
  if (request) {
    useGameStore.setState({
      priorityModeRequest: {
        mode,
        generation: gameSessionGeneration,
        sent: false,
        turn: gameState?.turn_number,
        // The base mode the pick is made on top of, so a base pick made just
        // before it (still unsent) is what the engine returns to.
        ...(mode === "AutoPass" ? { base: usePreferencesStore.getState().priorityPassingMode } : {}),
      },
    });
  }
}
