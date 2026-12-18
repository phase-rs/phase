import type { GameEvent, GameState, ObjectId, PlayerId } from "../adapter/types.ts";
import { CARD_DRAW_FLIGHT_STAGGER_MS, CARD_DRAW_MAX_STAGGER_MS } from "./cardFlightTiming.ts";
import { resolvePileSeat } from "../viewmodel/gameStateView.ts";
import type { AnimationEvent, AnonymousDrawEvent } from "./types.ts";

type DrawMove = Extract<AnimationEvent, { type: "ZoneChanged" }> & {
  data: { from: "Library"; to: "Hand" };
};

export function isCardDrawMove(event: AnimationEvent): event is DrawMove {
  return event.type === "ZoneChanged" && event.data.from === "Library" && event.data.to === "Hand";
}

export function isDrawPresentation(event: AnimationEvent): boolean {
  return event.type === "AnonymousDraw" || isCardDrawMove(event);
}

/** Presentation key for a seat's fan slot, never an engine object id. PlayerId
 * is u8 and a JS array index is below 2³², so the negative ranges are disjoint. */
export function anonymousDrawKey(seat: PlayerId, handIndex: number): number {
  return -(seat * 0x100000000 + handIndex + 1);
}

const PRIVATE_TRANSFER_EFFECTS: Readonly<Record<string, true>> = {
  ChangeZone: true,
  ChooseFromZone: true,
  Dig: true,
  Explore: true,
  RevealUntil: true,
  SearchLibrary: true,
};

/** Infer only a plain transfer. Public contrary evidence takes precedence over
 * coincidentally balanced counts; private and replay/restore data are not used. */
export function inferAnonymousDraws(
  events: readonly GameEvent[],
  pre: GameState,
  post: GameState,
  viewer: PlayerId,
): AnonymousDrawEvent[] {
  if (!events.length || pre.game_number !== post.game_number || post.turn_number < pre.turn_number) return [];
  const before = pre.waiting_for;
  if (before.type === "MulliganDecision" || before.type === "SearchChoice"
      || before.type === "SearchPartitionChoice" || before.type === "DigChoice"
      || before.type === "DigBottomOrder" || before.type === "RevealUntilKeptChoice"
      || (before.type === "EffectZoneChoice" && before.data.zone === "Library" && before.data.destination === "Hand")) return [];

  const discards = new Map<ObjectId, PlayerId>();
  for (const event of events) {
    if (event.type === "Discarded") discards.set(event.data.object_id, event.data.player_id);
  }
  const publicDrawers = new Set<PlayerId>();
  const publicDepartures = new Map<PlayerId, Set<ObjectId>>();
  const blockedHands = new Set<PlayerId>([viewer]);
  const blockedPiles = new Set<PlayerId>();
  for (const event of events) {
    switch (event.type) {
      case "GameStarted":
      case "MulliganStarted":
        return [];
      case "CardDrawn":
      case "CardsDrawn":
      case "CardsRevealed":
        blockedHands.add(event.type === "CardsRevealed" ? event.data.player : event.data.player_id);
        break;
      case "EffectResolved":
        if (Object.hasOwn(PRIVATE_TRANSFER_EFFECTS, event.data.kind)) return [];
        break;
      case "PlayerPerformedAction":
        if (event.data.action === "SearchedLibrary" || event.data.action === "ShuffledLibrary") {
          blockedPiles.add(resolvePileSeat(pre, "library", event.data.player_id));
        } else if (event.data.action === "Draw") {
          publicDrawers.add(event.data.player_id);
        }
        break;
      case "Milled":
        blockedPiles.add(resolvePileSeat(pre, "library", event.data.player_id));
        break;
      case "ZoneChanged": {
        const { object_id, from, to, record } = event.data;
        if (from === to || !(from === "Library" || to === "Library" || from === "Hand" || to === "Hand")) break;
        if (record?.owner === undefined) return [];
        if ((from === "Library" || to === "Library") && !(from === "Library" && to === "Hand")) {
          blockedPiles.add(record.library_pile_seat ?? resolvePileSeat(pre, "library", record.owner));
        }
        if (from === "Hand") {
          if (to === "Graveyard" && discards.get(object_id) === record.owner) {
            let departures = publicDepartures.get(record.owner);
            if (!departures) publicDepartures.set(record.owner, departures = new Set());
            departures.add(object_id);
          } else {
            blockedHands.add(record.owner);
          }
        }
        if (to === "Hand") blockedHands.add(record.arrival?.owner ?? record.owner);
        break;
      }
    }
  }

  // A shared library reports one count, not one count per recipient. Match it
  // against all hand gains, including the viewer and seats with real events.
  type Gain = { seat: PlayerId; start: number; end: number; retained?: ReadonlySet<ObjectId> };
  const gains = new Map<PlayerId, { count: number; hands: Gain[] }>();
  for (const player of post.players) {
    const seat = player.id;
    const prior = pre.players[seat];
    if (!prior) continue;
    const departures = publicDepartures.get(seat);
    const end = player.hand.length;
    const survivors = prior.hand.length - (departures?.size ?? 0);
    if (!departures && end <= survivors) continue;
    const pile = resolvePileSeat(pre, "library", seat);
    if (pile !== resolvePileSeat(post, "library", seat)) return [];

    // Compensate only for public discards of cards already in this hand. A
    // different departure, such as a card drawn and then discarded, cannot
    // authorize an extra landing. Never match a card against library ids.
    let retained: ReadonlySet<ObjectId> | undefined;
    if (departures) {
      const oldHand = new Set(prior.hand);
      const nextHand = new Set(player.hand);
      if ([...departures].some((id) => !oldHand.has(id) || nextHand.has(id))
          || prior.hand.some((id) => !departures.has(id) && !nextHand.has(id))) {
        blockedPiles.add(pile);
        continue;
      }
      if (!publicDrawers.has(seat)) blockedHands.add(seat);
      retained = oldHand;
    }
    if (end <= survivors) continue;
    let gain = gains.get(pile);
    if (!gain) gains.set(pile, gain = { count: 0, hands: [] });
    gain.count += end - survivors;
    gain.hands.push({ seat, start: retained ? 0 : survivors, end, retained });
  }
  const draws: AnonymousDrawEvent[] = [];
  for (const [pile, gain] of gains) {
    const oldSize = pre.players[pile]?.library.length;
    const newSize = post.players[pile]?.library.length;
    if (oldSize === undefined || newSize === undefined || oldSize - newSize !== gain.count || blockedPiles.has(pile)) continue;
    for (const { seat, start, end, retained } of gain.hands) {
      if (blockedHands.has(seat)) continue;
      for (let handIndex = start; handIndex < end; handIndex++) {
        if (retained?.has(post.players[seat].hand[handIndex])) continue;
        draws.push({ type: "AnonymousDraw", data: { player_id: seat, handIndex } });
      }
    }
  }
  return draws;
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
    const ownerId = event.type === "AnonymousDraw" ? event.data.player_id
      : isCardDrawMove(event) ? ownerOf(event.data.object_id)
      : undefined;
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
