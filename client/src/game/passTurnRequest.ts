import type { AutoPassRequest, InteractionSubmission } from "../adapter/types";
import { getPlayerId } from "../hooks/usePlayerId";
import { effectivePriorityPassingMode } from "../stores/effectivePriorityPassingMode";
import { useGameStore } from "../stores/gameStore";
import { currentPassTurn } from "../viewmodel/passAdmission";
import { holdAutomaticPass } from "./automaticPassHold";
import { dispatchAction, dispatchPassTurnInteraction } from "./dispatch";

/**
 * The raw Pass turn request: pass to the end of the current turn, with no
 * `first_pass` key, exactly as Standard, Full Control and Auto-pass always sent
 * it. A separate file from `autoPass.ts`, which holds the auto-submit predicate
 * and no request shapes.
 */
const END_OF_TURN_REQUEST: AutoPassRequest = { type: "UntilTurnBoundary", until: "EndOfCurrentTurn" };

/**
 * Send the Pass turn for the local player's saved mode.
 *
 * On "Fewer stops" (`SkipLowUseWindows`) the press answers the decision on
 * screen, so it sends the engine-issued Pass turn submission captured at the
 * press, unchanged; the engine materializes it as the reaction-aware request
 * (`first_pass: "UnlessResponse"`). The engine admits it only for that decision
 * and keeps its reaction-aware meaning whatever mode write reaches it first;
 * with no published offer nothing is sent. The automatic pass is held until the
 * submission settles: it would otherwise queue ahead of the press and take the
 * decision away. A refused press resolves once its refusal is reported, since
 * the Pass turn button and shortcut dispatch it without awaiting. Every other
 * mode sends the raw request.
 */
export async function dispatchPassTurn(rendered?: {
  bound: boolean;
  submission: InteractionSubmission | undefined;
}): Promise<void> {
  const bound = effectivePriorityPassingMode() === "SkipLowUseWindows";
  if (rendered && rendered.bound !== bound) return;
  if (!bound) {
    await dispatchAction({ type: "SetAutoPass", data: { mode: END_OF_TURN_REQUEST } });
    return;
  }
  const actor = getPlayerId();
  // The panel supplies the offer it rendered. Dispatch revalidates that exact
  // submission against the live decision before any frame can be sent.
  const submission = rendered ? rendered.submission : currentPassTurn(useGameStore.getState());
  if (!submission) return;
  const release = holdAutomaticPass();
  try {
    // The queued dispatch reports non-stale refusals before rethrowing; the
    // press is fire-and-forget. A refused press stays refused: nothing is resent.
    await dispatchPassTurnInteraction(submission, actor).catch(() => undefined);
  } finally {
    release();
  }
}
