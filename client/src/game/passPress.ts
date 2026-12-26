import type { InteractionSubmission, PriorityPassingMode } from "../adapter/types.ts";
import { getPlayerId, waitingPlayer } from "../hooks/usePlayerId.ts";
import { currentPass, currentPassTurn } from "../viewmodel/passAdmission.ts";
import { useGameStore, type GameStore } from "../stores/gameStore.ts";
import { dispatchAction } from "./dispatch.ts";
import { type DrawnPassWindow, passPresses, usePassPress } from "./passPressState.ts";

/**
 * Two presses that begin closer together than this are one double click (or one bouncing key). Its second half never
 * passes another window, however fast the next one came.
 */
export const DOUBLE_PRESS_MS = 250;

/** Names the board a pass was sent from. An undo starts a new one: the old pass may never be answered. */
export function passBoardLine({ gameSessionGeneration, rewindCount }: Pick<GameStore, "gameSessionGeneration" | "rewindCount">): string {
  return `${gameSessionGeneration}:${rewindCount}`;
}

type PassWindow = Pick<GameStore, "gameSessionGeneration" | "lastCommittedSeq" | "gameState" | "waitingFor" | "legalActions" | "adapter" | "viewerInteraction">;

/** Names the priority window on screen: the engine's own pass offer, or the committed board it stands on. */
export function passWindowKey(store: PassWindow): string {
  const actor = getPlayerId();
  const pass = currentPass(store, actor);
  return passOfferKey(store, actor, pass, store.lastCommittedSeq);
}

/** Fewer stops has its own offer. A raw request uses the current decision and saved mode. */
export function passTurnWindowKey(store: PassWindow, mode: PriorityPassingMode): string | null {
  if (mode !== "SkipLowUseWindows") return JSON.stringify([mode, passWindowKey(store)]);
  const pass = currentPassTurn(store);
  return pass ? passOfferKey(store, getPlayerId(), pass) : null;
}

function passOfferKey({ gameSessionGeneration, gameState, waitingFor }: PassWindow, actor: number, pass: InteractionSubmission | undefined, fallback?: number): string {
  const choice = pass?.response.type === "choose" ? pass.response.data.choiceId : null;
  // A takeback confirmation can update the send lock without changing the displayed offer.
  return JSON.stringify([
    gameSessionGeneration, gameState?.turn_number, gameState?.active_player, gameState?.turn_decision_controller,
    actor, waitingFor?.type, waitingPlayer(waitingFor), pass?.interactionId ?? null, pass ? choice : fallback,
  ]);
}

/** Record when the button first drew its current offer. */
export function drawPassWindow(shown: DrawnPassWindow | null | undefined, key: string | null, canPress?: () => boolean): DrawnPassWindow | null {
  if (key === null) return null;
  return shown?.key === key ? shown : { key, at: performance.now(), canPress };
}

export function pressAnswersWindow(shown: DrawnPassWindow | null, key: string | null, began: number): boolean {
  return shown !== null && shown.key === key && began >= shown.at && (shown.canPress?.() ?? true);
}

/** The main button reports what it draws: a window's key, `null` for none, `undefined` once it is gone. */
export function showPassWindow(key: string | null | undefined, canPress?: () => boolean): void {
  passPresses.shown = key === undefined ? undefined : drawPassWindow(passPresses.shown, key, canPress);
}

/** When the press behind an event began, on `performance.now()`'s clock. */
export function pressTime(event: { timeStamp: number }): number {
  const now = performance.now();
  // A blocked page hands the event over late: its own time is the honest one. Beyond ten seconds it is no late event but
  // another clock, and a press on that clock would never count again.
  return event.timeStamp > 0 && event.timeStamp <= now && now - event.timeStamp < 10_000 ? event.timeStamp : now;
}

/**
 * One press, one pass, by click, tap or key. A press counts only if it began after the window it answers was drawn, while
 * no pass of the player's is on its way, and not as the second half of a double click.
 */
export function passOnce(began: number): void {
  const store = useGameStore.getState(), { shown, last } = passPresses, game = store.gameSessionGeneration, line = passBoardLine(store);
  if (usePassPress.getState().sending === line) return;
  if (shown !== undefined && !pressAnswersWindow(shown, passWindowKey(store), began)) return;
  if (last.game === game && began - last.at < DOUBLE_PRESS_MS) return;
  passPresses.last = { at: began, game };
  const send = ++passPresses.sends;
  usePassPress.setState({ sending: line, unanswered: line });
  // Every way a dispatch ends settles it: applied, dropped, abandoned with its game, or refused (reported there).
  const settled = () => { if (send === passPresses.sends) usePassPress.setState({ sending: null }); };
  void Promise.resolve(dispatchAction({ type: "PassPriority" })).then(settled, settled);
}
