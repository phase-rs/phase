import type { GameState, WaitingFor } from "../adapter/types";
import { getPlayerId } from "../hooks/usePlayerId";

/**
 * Determines whether the current priority window should be auto-passed.
 *
 * The engine computes `autoPassRecommended` which classifies whether the player
 * has meaningful actions (spells, abilities, lands) beyond PassPriority, and
 * also honors the player's phase stops (the engine is the single authority for
 * phase-stop gating). This function only gates on frontend-specific UI
 * preferences: full control mode and the local authorized submitter.
 *
 * Rules (in order):
 * 1. Full control mode disables auto-pass
 * 2. Only auto-pass Priority prompts for the local authorized submitter
 * 3. Defer to engine's auto-pass recommendation
 */
export function shouldAutoPass(
  state: GameState,
  waitingFor: WaitingFor,
  fullControl: boolean,
  autoPassRecommended: boolean,
): boolean {
  if (fullControl) return false;
  if (waitingFor.type !== "Priority") return false;
  // CR 723.5: under turn-control effects, the semantic priority seat
  // (`waitingFor.data.player`) and the authorized submitter diverge. A
  // shared-team window can also stay parked on the same representative after
  // that seat passes. Only the engine's still-pending actors may send a pass:
  // its bindings when it publishes them, else its `priority_player`.
  const actor = getPlayerId();
  const bindings = state.derived?.priority_decision_bindings;
  if (bindings?.length
    ? !bindings.some((binding) => binding.authorized_actor === actor)
    : state.priority_player !== actor) return false;

  // Don't auto-pass an invalid/empty game state (e.g. no cards loaded yet)
  if (state.players.length === 0 || Object.keys(state.objects).length === 0) return false;

  return autoPassRecommended;
}
