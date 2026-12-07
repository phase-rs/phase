import type { AutoPassRequest, PriorityPassingMode } from "../adapter/types";
import { getPlayerId } from "../hooks/usePlayerId";
import { effectivePriorityPassingMode } from "../stores/effectivePriorityPassingMode";
import { useGameStore } from "../stores/gameStore";
import { holdAutomaticPass } from "./automaticPassHold";
import {
  captureDispatchBoundary,
  dispatchAction,
  dispatchActionWhile,
  dispatchActionWithOutcome,
  reachedEngine,
  reportActionError,
} from "./dispatch";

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

/** The decision on screen: the window (and the engine's own count of it, which a
 *  mana ability also advances), the turn position and what is on the stack. */
function decisionKey(): string {
  const { waitingFor, gameState } = useGameStore.getState();
  return JSON.stringify([
    waitingFor,
    gameState?.derived?.priority_window_identity,
    gameState?.turn_number,
    gameState?.phase,
    gameState?.stack.map((entry) => entry.id),
  ]);
}

/**
 * Send the Pass turn for the local player's saved mode.
 *
 * On "Fewer stops" the mode goes to the engine first. The engine decides from
 * its own copy, and a press that outran the preference sync would otherwise be
 * installed as a plain pass. Re-sending an unchanged mode changes nothing.
 *
 * The press was made on one decision, so the request is dropped rather than sent
 * if the engine did not take the mode, or if the game or the decision changed
 * while the mode was on its way. The automatic pass is held meanwhile: it would
 * otherwise queue ahead of the request and take the decision away.
 */
export async function dispatchPassTurn(): Promise<void> {
  const mode = effectivePriorityPassingMode();
  const request = { type: "SetAutoPass", data: { mode: buildPassTurnRequest(mode) } } as const;
  if (mode !== "SkipLowUseWindows") {
    await dispatchAction(request);
    return;
  }
  const actor = getPlayerId();
  const sameGame = captureDispatchBoundary();
  const decision = decisionKey();
  const write = { type: "SetPriorityPassingMode", data: { mode } } as const;
  const release = holdAutomaticPass();
  try {
    const outcome = await dispatchActionWithOutcome(write, actor);
    if (outcome.status === "refused") reportActionError(outcome.error, write);
    if (!reachedEngine(outcome)) return;
    await dispatchActionWhile(request, actor, () => sameGame() && decisionKey() === decision);
  } finally {
    release();
  }
}
