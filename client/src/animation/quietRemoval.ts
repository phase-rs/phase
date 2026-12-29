import type { AnimationEvent } from "./types.ts";

export const QUIET_REMOVAL_BOX_MS = 400;
export const QUIET_REMOVAL_LEAD_MS = 140;
export const QUIET_REMOVAL_FLIGHT_MS = QUIET_REMOVAL_LEAD_MS + 420;
export const QUIET_REMOVAL_DRAIN_MS = 170;
export const QUIET_REMOVAL_LIFT_MS = 280;
export const QUIET_REMOVAL_LIFT_PX = 10;
export const QUIET_REMOVAL_GROW = 0.05;
const QUIET_REMOVAL_STAGGER_MS = 90;
/** The last card of a large batch starts within this, so a wipe of any size is
 *  over in about 1.5 s; nine cards or fewer keep the full gap. Unpaced, like the gap. */
const QUIET_REMOVAL_SPREAD_MAX_MS = 800;

export type QuietRemovalLook = "graveyard" | "exile";
type Move = Extract<AnimationEvent, { type: "ZoneChanged" }>;

export interface QuietRemovalTiming {
  look: QuietRemovalLook;
  /** Unpaced delay; the whole effect, including its first cue, waits its turn. */
  staggerMs: number;
}

const quietByStep = new WeakMap<readonly AnimationEvent[], ReadonlyMap<AnimationEvent, QuietRemovalTiming>>();

type Report = Extract<AnimationEvent, { type: "CreatureDestroyed" | "PermanentSacrificed" }>;
interface DeparturePair {
  move: Move;
  report: Report;
  reportIndex: number;
}

/** Match each explicit report to its object's last move in the engine batch.
 * A replacement may emit another visible event before reporting completion. */
export function pairBattlefieldDepartures(events: readonly AnimationEvent[]): ReadonlyMap<AnimationEvent, DeparturePair> {
  const lastMove = new Map<number, Move>();
  const pairs = new Map<AnimationEvent, DeparturePair>();
  for (const [reportIndex, event] of events.entries()) {
    if (event.type === "ZoneChanged") {
      lastMove.set(event.data.object_id, event);
    } else if (event.type === "CreatureDestroyed" || event.type === "PermanentSacrificed") {
      const move = lastMove.get(event.data.object_id);
      if (move?.data.from === "Battlefield" && move.data.to !== "Battlefield") {
        const pair = { move, report: event, reportIndex };
        pairs.set(move, pair);
        pairs.set(event, pair);
      }
      lastMove.delete(event.data.object_id);
    }
  }
  return pairs;
}

/** Departures of a card that had left and come back earlier in the same batch.
 * The board still draws only the card that left first. */
export function repeatDepartures(events: readonly AnimationEvent[]): ReadonlySet<AnimationEvent> {
  const left = new Set<number>();
  const returned = new Set<number>();
  const repeats = new Set<AnimationEvent>();
  for (const event of events) {
    const move = event.type === "ZoneChanged" ? event.data : undefined;
    if (move?.to === "Battlefield") {
      if (left.has(move.object_id)) returned.add(move.object_id);
    } else if (move?.from === "Battlefield") {
      if (returned.has(move.object_id)) repeats.add(event);
      left.add(move.object_id);
    } else if ((event.type === "CreatureDestroyed" || event.type === "PermanentSacrificed")
      && returned.has(event.data.object_id)) {
      repeats.add(event);
    }
  }
  return repeats;
}

export function classifyQuietRemovals(
  events: readonly AnimationEvent[],
  batchPairs?: ReadonlyMap<AnimationEvent, DeparturePair>,
): ReadonlyMap<AnimationEvent, QuietRemovalTiming> {
  const cached = batchPairs === undefined ? quietByStep.get(events) : undefined;
  if (cached) return cached;
  const pairs = batchPairs ?? pairBattlefieldDepartures(events);
  const batches: Record<QuietRemovalLook, AnimationEvent[]> = { graveyard: [], exile: [] };
  for (const event of events) {
    if (event.type !== "ZoneChanged" || pairs.has(event)) continue;
    const { from, to } = event.data;
    if (from === "Battlefield" && to === "Graveyard") batches.graveyard.push(event);
    else if (to === "Exile" && (from === "Battlefield" || from === "Graveyard" || from === "Hand" || from === "Library")) {
      batches.exile.push(event);
    }
  }
  const quiet = new Map<AnimationEvent, QuietRemovalTiming>();
  for (const look of ["graveyard", "exile"] as const) {
    const batch = batches[look];
    const intervals = Math.max(1, batch.length - 1);
    const capped = QUIET_REMOVAL_STAGGER_MS * intervals > QUIET_REMOVAL_SPREAD_MAX_MS;
    for (const [index, event] of batch.entries()) {
      // Scale the whole spread rather than multiply a rounded gap, so the last card starts exactly at the cap.
      const staggerMs = capped ? (index * QUIET_REMOVAL_SPREAD_MAX_MS) / intervals : index * QUIET_REMOVAL_STAGGER_MS;
      quiet.set(event, { look, staggerMs });
    }
  }
  if (batchPairs === undefined) quietByStep.set(events, quiet);
  return quiet;
}

/** Unnormalized previews can classify their local step; a normalized null
 * is authoritative even when the matching report is in another step. */
export function quietRemovalFor(
  event: AnimationEvent,
  stepEvents: readonly AnimationEvent[],
  timing: QuietRemovalTiming | null | undefined,
): QuietRemovalTiming | undefined {
  if (event.type !== "ZoneChanged") return undefined;
  return timing === undefined ? classifyQuietRemovals(stepEvents).get(event) : timing ?? undefined;
}
