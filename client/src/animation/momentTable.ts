import type { GameEvent, GameState, PlayerId } from "../adapter/types.ts";

export const MOMENT_KINDS = ["monarch", "initiative"] as const;
export type Moment = (typeof MOMENT_KINDS)[number];
export type MomentEvent = Extract<GameEvent, { type: "MonarchChanged" | "InitiativeTaken" }>;

interface MomentSpec {
  event: MomentEvent["type"];
  holder(state: GameState): PlayerId | null;
}

export const MOMENTS: Record<Moment, MomentSpec> = {
  monarch: { event: "MonarchChanged", holder: (state) => state.monarch ?? null },
  initiative: { event: "InitiativeTaken", holder: (state) => state.initiative ?? null },
};

export function isMomentEvent(event: GameEvent): event is MomentEvent {
  return event.type === MOMENTS.monarch.event || event.type === MOMENTS.initiative.event;
}

/** Whether the events explain the transition rather than a board replacement. */
export function readMoments(before: GameState, events: readonly GameEvent[], after: GameState): boolean {
  if (after.next_timestamp < before.next_timestamp || after.turn_number < before.turn_number) return false;
  let monarch = MOMENTS.monarch.holder(before);
  let initiative = MOMENTS.initiative.holder(before);
  for (const event of events) {
    if (!isMomentEvent(event)) continue;
    if (event.type === MOMENTS.monarch.event) monarch = event.data.player_id;
    else initiative = event.data.player_id;
  }
  return monarch === MOMENTS.monarch.holder(after) && initiative === MOMENTS.initiative.holder(after);
}
