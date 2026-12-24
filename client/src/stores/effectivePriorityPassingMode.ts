import type { PriorityPassingMode, StandingPriorityMode } from "../adapter/types";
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
 * The viewer's expiry boundary on the board shown: how many times the engine has
 * given its standing Auto-pass a boundary (its owner's turn began, or the opening
 * mulligans or begin-game abilities ended). The engine publishes it; no turn
 * number or seat is compared here.
 */
export function currentAutoPassBoundary(): number {
  const seat = getPlayerId();
  return useGameStore.getState().gameState?.players.find((player) => player.id === seat)?.auto_pass_boundary ?? 0;
}

/**
 * Whether an Auto-pass pick that names `boundary` has crossed one: the board shows
 * a later boundary than the one it was made on, so the mode it would start was due
 * to end already. A pick made on an opponent's turn crosses nothing until its
 * owner's own turn begins. The engine takes the same number when it accepts the
 * pick, so the answer cannot differ from the authority's for the board shown; this
 * only spares a pick that is already known to be stale the trip. A pick that names
 * none has nothing to cross.
 */
export function autoPassBoundaryCrossed(boundary: number | undefined): boolean {
  return boundary !== undefined && boundary !== currentAutoPassBoundary();
}

/**
 * The base mode the player picked most recently in this game, when the engine
 * still shows a live Auto-pass: an explicit exit it has not taken. The preference
 * sync makes it good. Absent when the newest pick was Auto-pass (the engine's
 * Auto-pass is then the player's), when the player picked nothing in this game (an
 * Auto-pass restored with a saved game stays), and in any other game.
 */
export function unmetAutoPassExit(): StandingPriorityMode | null {
  const { priorityPick, gameState, gameId } = useGameStore.getState();
  if (!priorityPick || priorityPick.mode === "AutoPass" || !gameState) return null;
  if (gameState.priority_passing_modes?.[getPlayerId()] !== "AutoPass") return null;
  if (priorityPick.gameId !== gameId || priorityPick.gameNumber !== (gameState.game_number ?? 1)) return null;
  return priorityPick.mode;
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
  const { priorityModeRequest, gameSessionGeneration, gameState, gameId } = useGameStore.getState();
  // Whatever it sends, the pick is the player's newest word on the mode: an
  // Auto-pass picked again over one the engine still shows is the player's own.
  // It is stored together with the request it carries, in one write: the preference
  // sync reads both, and a pick it saw without its request would make good an exit
  // that this very call is about to send.
  const priorityPick = gameState ? { mode, gameId, gameNumber: gameState.game_number ?? 1 } : null;
  if (mode === "AutoPass" && effectivePriorityPassingMode() === "AutoPass") {
    if (priorityPick) useGameStore.setState({ priorityPick });
    return;
  }
  // Re-picking the saved mode is asked of the engine too: the preference sync skips a
  // write it believes is already there, but the last board can lag an Auto-pass the
  // engine has accepted, and an explicit pick must end it. The re-send is idempotent.
  const alreadySaved = mode !== "AutoPass" && usePreferencesStore.getState().priorityPassingMode === mode;
  const request = mode === "AutoPass"
    || alreadySaved
    || gameState?.priority_passing_modes?.[getPlayerId()] === "AutoPass"
    || Boolean(priorityModeRequest && priorityModeRequest.generation === gameSessionGeneration);
  if (mode !== "AutoPass") usePreferencesStore.getState().setPriorityPassingMode(mode);
  useGameStore.setState({
    ...(priorityPick ? { priorityPick } : {}),
    ...(request
      ? {
        priorityModeRequest: {
          mode,
          generation: gameSessionGeneration,
          sent: false,
          // The base mode the pick is made on top of, so a base pick made just
          // before it (still unsent) is what the engine returns to.
          ...(mode === "AutoPass" ? { base: usePreferencesStore.getState().priorityPassingMode } : {}),
          // The expiry boundary of the board the pick is made on: the engine takes
          // the pick only while it is still the viewer's latest.
          ...(mode === "AutoPass" ? { boundary: currentAutoPassBoundary() } : {}),
        },
      }
      : {}),
  });
}
