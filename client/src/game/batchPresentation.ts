import type { GameEvent } from "../adapter/types";
import { flashCompletedScry, flashInGameRolls } from "./diceContest";
import { flashUnActionEvents } from "./unActions";

/** The engine batches already presented, by the object that carries each one. */
const presented = new WeakSet<object>();

/**
 * Present one engine batch's out-of-band effects: its dice and coin rolls
 * (DiceRollOverlay), a completed scry, and Un-card gestures. These bypass the
 * animation queue, so every route that commits a batch must show them, and a
 * batch two routes both see must show them only once.
 *
 * `batch` identifies the engine result: the local receipt it was delivered by,
 * or the event list of a batch that has none. The first call for a batch
 * claims it. A hidden tab claims it without showing anything, since a roll
 * replayed when the player returns would be stale.
 */
export function presentBatchOnce(batch: object, events: GameEvent[]): void {
  if (presented.has(batch)) return;
  presented.add(batch);
  if (typeof document !== "undefined" && document.hidden) return;
  flashInGameRolls(events);
  flashCompletedScry(events);
  flashUnActionEvents(events);
}
