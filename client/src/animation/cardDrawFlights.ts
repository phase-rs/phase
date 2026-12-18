import type { GameState, ObjectId, PlayerId } from "../adapter/types.ts";
import { CARD_DRAW_FLIGHT_STAGGER_MS, CARD_DRAW_MAX_STAGGER_MS } from "./cardFlightTiming.ts";
import type { AnimationEvent } from "./types.ts";

type DrawMove = Extract<AnimationEvent, { type: "ZoneChanged" }> & {
  data: { from: "Library"; to: "Hand" };
};

export function isCardDrawMove(event: AnimationEvent): event is DrawMove {
  return event.type === "ZoneChanged" && event.data.from === "Library" && event.data.to === "Hand";
}

export interface CardDrawSlot {
  ownerId: PlayerId;
  slotIndex: number;
  drawCount: number;
}

export interface CardDrawFlight extends CardDrawSlot {
  /** Already scaled by category pacing, but not by the Director's pace. */
  delayMs: number;
  pace: number;
}

/** Each hand starts its own stagger at zero, even when seats share a library. */
export function planCardDrawSlots(
  events: Iterable<AnimationEvent>,
  ownerOf: (id: ObjectId) => PlayerId | undefined,
): Map<AnimationEvent, CardDrawSlot> {
  const slots = new Map<AnimationEvent, CardDrawSlot>();
  const counts = new Map<PlayerId, number>();
  for (const event of events) {
    const ownerId = isCardDrawMove(event) ? ownerOf(event.data.object_id) : undefined;
    if (ownerId === undefined) continue;
    const slotIndex = counts.get(ownerId) ?? 0;
    counts.set(ownerId, slotIndex + 1);
    slots.set(event, { ownerId, slotIndex, drawCount: 0 });
  }
  for (const slot of slots.values()) slot.drawCount = counts.get(slot.ownerId) ?? 0;
  return slots;
}

export function drawOwner(post: GameState | null | undefined, pre: GameState | null | undefined, id: ObjectId) {
  return post?.objects[id]?.owner ?? pre?.objects[id]?.owner;
}

export function cardDrawFlight(slot: CardDrawSlot, pace: number): CardDrawFlight {
  const gap = Math.min(CARD_DRAW_FLIGHT_STAGGER_MS, CARD_DRAW_MAX_STAGGER_MS / Math.max(1, slot.drawCount - 1));
  return { ...slot, pace, delayMs: slot.slotIndex * gap * pace };
}

/** Before commit, the hidden library projection is expected. Once another
 * projection commits, its disclosure supersedes the captured flight face. */
export function drawFaceWithdrawn(
  board: { gameState: GameState | null; engineCommitEpoch: number; lastCommittedSeq: number },
  flight: { objectId: ObjectId; snapshotSeq: number; projectionEpoch: number },
): boolean {
  const { gameState, engineCommitEpoch, lastCommittedSeq } = board;
  const { objectId, snapshotSeq, projectionEpoch } = flight;
  return (engineCommitEpoch !== projectionEpoch || (snapshotSeq > 0 && lastCommittedSeq >= snapshotSeq))
    && gameState?.objects[objectId]?.display_visible_to_viewer !== true;
}
