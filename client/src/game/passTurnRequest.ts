import type { AutoPassRequest, PriorityPassingMode } from "../adapter/types";
import { effectivePriorityPassingMode } from "../stores/effectivePriorityPassingMode";

/**
 * The one request the secondary Pass button and the Enter shortcut send: pass
 * to the end of the current turn.
 *
 * Only a seat on "Fewer stops" (`SkipLowUseWindows`) asks the engine to hold the
 * first window when it holds a response (`first_pass: "UnlessResponse"`). Every
 * other mode builds the request exactly as before, with no `first_pass` key, so
 * Standard, Full Control and Auto-pass are unchanged. The mode comes from the
 * one saved priority-mode preference (`effectivePriorityPassingMode`), never a
 * second flag. The engine re-reads the seat's own mode, so this is a hint.
 *
 * A separate file from `autoPass.ts`, which holds the auto-submit predicate and
 * no request shapes.
 */
export function buildPassTurnRequest(mode: PriorityPassingMode): AutoPassRequest {
  if (mode === "SkipLowUseWindows") {
    return { type: "UntilTurnBoundary", until: "EndOfCurrentTurn", first_pass: "UnlessResponse" };
  }
  return { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" };
}

/** The Pass-turn request for the local player's saved mode. */
export function currentPassTurnRequest(): AutoPassRequest {
  return buildPassTurnRequest(effectivePriorityPassingMode());
}
