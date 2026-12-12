import type { GameAction } from "../adapter/types";

/**
 * Whether a local action is an Undo step, so its pre-action checkpoint is
 * captured for the Undo ring: every action but an actor-scoped preference
 * write, which changes no game state (the engine's
 * `GameAction::is_actor_scoped_preference`, mirrored here). Whether a step
 * stays undoable is the engine's call: an irreversible action closes the Undo
 * window (`LocalGamePosition.undoWindow`) and the ring drops its checkpoints.
 */
export function isUndoStepAction(action: GameAction): boolean {
  switch (action.type) {
    case "CancelAutoPass":
    case "SetPhaseStops":
    case "SetPriorityPassingMode":
    case "SetPriorityYield":
    case "SetMayTriggerAutoChoice":
    case "SetReplacementAutoChoice":
    case "SetTriggerOrderTemplate":
    case "ReorderHand":
      return false;
    case "UnAction":
      return action.data.action.type !== "SetEnabled";
    default:
      return true;
  }
}
