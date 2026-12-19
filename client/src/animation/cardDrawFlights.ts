import type { GameEvent, GameState, ObjectId, PlayerId } from "../adapter/types.ts";
import { CARD_DRAW_FLIGHT_STAGGER_MS, CARD_DRAW_MAX_STAGGER_MS } from "./cardFlightTiming.ts";
import type { AnimationEvent, StepEffect } from "./types.ts";

type DrawMove = Extract<AnimationEvent, { type: "ZoneChanged" }> & {
  data: { from: "Library"; to: "Hand" };
};

export function isCardDrawMove(event: AnimationEvent): event is DrawMove {
  return event.type === "ZoneChanged" && event.data.from === "Library" && event.data.to === "Hand";
}

/** CR 121.5: a library-to-hand move is a draw only when the engine reports the
 *  draw: the normalizer pairs the move with its CardDrawn, or a pregame deal
 *  with its CardsDrawn count. A tutor's search move is an ordinary zone change. */
export function isDrawEffect(
  effect: StepEffect,
): effect is StepEffect & { event: DrawMove; drawSound: true } {
  return isCardDrawMove(effect.event) && effect.drawSound === true;
}

/** A reported draw count that no library-to-hand move accounts for. */
export interface UncountedDraw {
  /** Index of the `CardsDrawn` event in the batch. */
  index: number;
  owner: PlayerId;
  remaining: number;
}

/** CR 400.2 + CR 121.2: a viewer who may not see a hand is sent no library-to-hand move for a draw,
 *  only the count (`CardsDrawn`), and no id of the card. The cards that count adds to that hand are
 *  the ids the hand gained across the batch that no visible move to a hand explains; each draw gets
 *  one, placed just before its count so the batch pairs and flies it like a reported move.
 *  A batch without both snapshots, or whose hand gained fewer ids than the counts say, keeps what
 *  it can place: no id is ever guessed. */
export function withCountedDrawMoves(
  events: GameEvent[],
  uncounted: readonly UncountedDraw[],
  pre: GameState | null | undefined,
  post: GameState | null | undefined,
): GameEvent[] {
  if (uncounted.length === 0 || !pre || !post) return events;
  const movedToHand = new Set<ObjectId>();
  for (const event of events) {
    if (event.type === "ZoneChanged" && event.data.to === "Hand") movedToHand.add(event.data.object_id);
  }
  const wanted = new Map<PlayerId, number>();
  for (const { owner, remaining } of uncounted) wanted.set(owner, (wanted.get(owner) ?? 0) + remaining);
  const queues = new Map<PlayerId, ObjectId[]>();
  for (const [owner, count] of wanted) {
    const before = new Set(pre.players[owner]?.hand);
    const gained = (post.players[owner]?.hand ?? []).filter(
      (id) => !before.has(id) && !movedToHand.has(id) && post.objects[id] !== undefined,
    );
    // Draws append to the hand: when something else also gained an id unseen, the latest are the draws.
    queues.set(owner, gained.slice(-count));
  }
  const inserts = new Map<number, GameEvent[]>();
  for (const { index, owner, remaining } of uncounted) {
    const ids = queues.get(owner)?.splice(0, remaining) ?? [];
    if (ids.length === 0) continue;
    inserts.set(index, ids.map((object_id): GameEvent => ({
      type: "ZoneChanged",
      data: { object_id, from: "Library", to: "Hand" },
    })));
  }
  if (inserts.size === 0) return events;
  return events.flatMap((event, index) => [...(inserts.get(index) ?? []), event]);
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

/** Each hand starts its own stagger at zero, even when seats share a library.
 *  Only moves the engine reported as drawn count (CR 121.5). */
export function planCardDrawSlots(
  effects: Iterable<StepEffect>,
  ownerOf: (id: ObjectId) => PlayerId | undefined,
): Map<AnimationEvent, CardDrawSlot> {
  const slots = new Map<AnimationEvent, CardDrawSlot>();
  const counts = new Map<PlayerId, number>();
  for (const effect of effects) {
    const event = effect.event;
    if (!isDrawEffect(effect) || !isCardDrawMove(event)) continue;
    const ownerId = ownerOf(event.data.object_id);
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
