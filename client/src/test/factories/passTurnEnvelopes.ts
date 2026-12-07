import armedNotHeld from "../../test-fixtures/pass-turn-envelopes/armed-not-held.json";
import delegatedControlled from "../../test-fixtures/pass-turn-envelopes/delegated-controlled.json";
import delegatedController from "../../test-fixtures/pass-turn-envelopes/delegated-controller.json";
import heldOwnSeat from "../../test-fixtures/pass-turn-envelopes/held-own-seat.json";
import loopCancelled from "../../test-fixtures/pass-turn-envelopes/loop-cancelled.json";
import loopHandedBack from "../../test-fixtures/pass-turn-envelopes/loop-handed-back.json";
import plainOwnRequest from "../../test-fixtures/pass-turn-envelopes/plain-own-request.json";
import shortenedDiverged from "../../test-fixtures/pass-turn-envelopes/shortened-diverged.json";
import shortenedWindow from "../../test-fixtures/pass-turn-envelopes/shortened-window.json";

import type { GameState, ViewerInteraction, WaitingFor } from "../../adapter/types.ts";

/**
 * A viewer's fragment of the engine's real envelope for a Pass turn: its
 * `ViewerInteraction` and the `auto_pass` map of its filtered state, exactly as
 * the engine emitted them. The files are written and compared byte for byte by
 * `crates/engine/tests/integration/pass_turn_envelopes.rs` (regenerate with
 * `PHASE_UPDATE_PASS_TURN_FIXTURES=1`), so a test that mounts one cannot drift
 * from what the engine publishes.
 */
export interface PassTurnEnvelope {
  scenario: string;
  /** The seat that read this envelope. */
  viewer: number;
  autoPass: GameState["auto_pass"] | null;
  viewerInteraction: ViewerInteraction;
}

const envelope = (json: unknown): PassTurnEnvelope => json as PassTurnEnvelope;

export const passTurnEnvelopes = {
  /** Armed reaction-aware request held for an opposing Bolt; the viewer holds priority. */
  heldOwnSeat: envelope(heldOwnSeat),
  /** A plain end-of-turn request stopped at an opposing object: live, cancellable, no reason. */
  plainOwnRequest: envelope(plainOwnRequest),
  /** The controller's view of a request it installed for the seat it controls, held. */
  delegatedController: envelope(delegatedController),
  /** The controlled seat's view of that request: cannot submit, nothing to cancel. */
  delegatedControlled: envelope(delegatedControlled),
  /** An armed request whose window passed to the opponent. */
  armedNotHeld: envelope(armedNotHeld),
} as const;

/** An envelope with the window and the pass offer a pass control reads. */
export interface PassWindowEnvelope extends PassTurnEnvelope {
  waitingFor: WaitingFor;
  passDestination: NonNullable<GameState["derived"]>["pass_destination"];
  autoPassRefusal: NonNullable<NonNullable<GameState["derived"]>["auto_pass_refusal"]> | null;
}

const windowEnvelope = (json: unknown): PassWindowEnvelope => json as PassWindowEnvelope;

export const passWindowEnvelopes = {
  /** Worldgorger Dragon and Animate Dead: the window the loop guard hands back. */
  loopHandedBack: windowEnvelope(loopHandedBack),
  /** The same window after Stop passing: still the player's. */
  loopCancelled: windowEnvelope(loopCancelled),
  /** A shortened Chain of Smog shortcut: Pass turn is refused to the obliged seat. */
  shortenedWindow: windowEnvelope(shortenedWindow),
  /** The same seat after casting Lightning Bolt instead. */
  shortenedDiverged: windowEnvelope(shortenedDiverged),
} as const;

/** The `auto_pass` entries a viewer's filtered state carries for an envelope. */
export function envelopeAutoPass(env: PassTurnEnvelope): NonNullable<GameState["auto_pass"]> {
  return env.autoPass ?? {};
}
