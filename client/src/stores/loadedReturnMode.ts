import type { GameState, PlayerId, StandingPriorityMode } from "../adapter/types";
import { usePreferencesStore } from "./preferencesStore";

/** The player's priority preference as a load began. */
export interface PriorityModeAtLoad {
  readonly mode: StandingPriorityMode;
  /** Picks made so far: a mode changed and changed back is still a newer pick. */
  readonly picks: number;
}

export function priorityModeAtLoadStart(): PriorityModeAtLoad {
  const { priorityPassingMode, priorityPassingModePicks } = usePreferencesStore.getState();
  return { mode: priorityPassingMode, picks: priorityPassingModePicks };
}

/**
 * A loaded game can hold a live Auto-pass over a base mode the profile has
 * changed since. The engine gives that mode back when the Auto-pass ends, so it
 * is the saved preference from the load on: the chip, the pass controller and
 * the preference sync then agree with the engine on the board that ends it.
 * Only loading a game calls this. A recovery, a rewind and a match's next game
 * keep the preference as the player has left it.
 *
 * `heldAtStart` is the preference when the load began: a mode picked while the
 * game was loading is newer than the saved one and stands. `shown` is the board
 * the load ended on, when it is not the saved one.
 */
export function adoptLoadedReturnMode(
  loaded: GameState,
  seat: PlayerId,
  heldAtStart: PriorityModeAtLoad,
  shown: GameState = loaded,
): void {
  const { priorityPassingMode, priorityPassingModePicks, setPriorityPassingMode } = usePreferencesStore.getState();
  if (priorityPassingMode !== heldAtStart.mode || priorityPassingModePicks !== heldAtStart.picks) return;
  if (shown.waiting_for.type === "GameOver") return;
  if (loaded.priority_passing_modes?.[seat] !== "AutoPass") return;
  // Only a standing mode is saved: a remote board's value is not taken on trust.
  const returns = loaded.priority_passing_returns?.[seat];
  const mode = returns === "FullControl" || returns === "SkipLowUseWindows" ? returns : "Standard";
  if (mode !== priorityPassingMode) setPriorityPassingMode(mode);
}
