import type {
  GameState,
  ObjectId,
  StackEntry as StackEntryType,
  StackEntryDisplay,
} from "../../adapter/types.ts";
import type { TargetsIllegalCue } from "../../animation/targetsIllegalCues.ts";

/** A stack card as StackDisplay grouped it, before it is given a pile slot. */
export interface LiveStackItem {
  entry: StackEntryType;
  choiceObjectId?: ObjectId;
  groupedObjectIds?: ObjectId[];
  groupCount: number;
  /** A temporary row that vanishes in place when it joins its stack group. */
  joinsGroup?: boolean;
  details: StackEntryDisplay | undefined;
}

/** A drawn card with the pile slot it occupies (0 is the bottom card). */
export interface DrawnStackItem extends LiveStackItem {
  index: number;
}

/** A remembered card held on screen after its stack entry left. */
export interface HeldStackCard extends DrawnStackItem {
  heldState: GameState;
}

export interface HeldCandidate {
  item: DrawnStackItem;
  heldState: GameState;
}

interface StackCommitSnapshot {
  gameState: GameState;
  drawn: readonly DrawnStackItem[];
}

export interface StackSessionKey {
  generation: number;
  rewindCount: number;
}

export interface HeldStackMemory {
  /** Latest committed state's drawn live entries (with their slots) and state. */
  committed: StackCommitSnapshot | null;
  /** The commit before it, for a cue that starts just after the board moved. */
  previous: StackCommitSnapshot | null;
  /** Entries kept for live slot cues: held pictures and continuing groups. */
  candidates: readonly HeldCandidate[];
  /** Cues whose entry has left the committed stack. Should the same object be on
   *  the stack again, that is a new cast, not the failure. */
  departedCues: ReadonlySet<string>;
  session: StackSessionKey;
}

export interface HeldStackDraw {
  /** Entries whose targets were all illegal, from the first grey frame on, also
   *  while the committed stack still lists them. They are pictures only: out of
   *  `live`, the count and the Next badge. */
  failedIds: ReadonlySet<ObjectId>;
  /** Live entries, bottom first, with their drawn slots. */
  live: readonly DrawnStackItem[];
  /** Entries with no live member left, as held pictures. */
  held: readonly HeldStackCard[];
  /** Failed members each live group entry shows the mark for. A failed entry
   *  with a held picture of its own is not among them. */
  failedMemberIds: ReadonlyMap<ObjectId, readonly ObjectId[]>;
  memory: HeldStackMemory;
}

const NO_FAILED_IDS: ReadonlySet<ObjectId> = new Set();
const NO_CUES: ReadonlySet<string> = new Set();

export function emptyHeldStackMemory(session: StackSessionKey): HeldStackMemory {
  return { committed: null, previous: null, candidates: [], departedCues: NO_CUES, session };
}

function memberIds(item: { entry: { id: ObjectId }; groupedObjectIds?: readonly ObjectId[] }): ObjectId[] {
  const ids = item.groupedObjectIds && item.groupedObjectIds.length > 0
    ? [...item.groupedObjectIds]
    : [];
  if (!ids.includes(item.entry.id)) ids.push(item.entry.id);
  return ids;
}

/**
 * Pile slots for the live and the held cards.
 *
 * Live cards always rise in the engine's own order (CR 405.2), so a group that
 * splits during a hold opens in place. A held card stays above the live cards it
 * was above and below everything else, new casts included. Within that, each card
 * keeps the slot it last had where it can.
 */
function assignSlots(
  live: readonly LiveStackItem[],
  held: readonly HeldCandidate[],
  previousDrawn: readonly DrawnStackItem[],
  stackOrder: readonly ObjectId[],
): { liveSlots: number[]; heldSlots: number[] } {
  if (held.length === 0) return { liveSlots: live.map((_, index) => index), heldSlots: [] };

  // The lowest slot any member of the card was last drawn in; none if it is new.
  const lastSlots = live.map((item) => {
    const ids = memberIds(item);
    const slots = previousDrawn
      .filter((previous) => memberIds(previous).some((id) => ids.includes(id)))
      .map((previous) => previous.index);
    return slots.length > 0 ? Math.min(...slots) : undefined;
  });
  const liveSlots = new Array<number>(live.length);
  const heldSlots = new Array<number>(held.length);
  const stackPlace = (item: LiveStackItem) => {
    const ids = memberIds(item);
    return stackOrder.findIndex((id) => ids.includes(id));
  };
  // How many live cards, from the bottom, a held one lies above: by the stack
  // while it is still listed there, by the slot it was drawn in after that.
  const liveBelow = (candidate: HeldCandidate) => {
    const place = stackPlace(candidate.item);
    return place >= 0
      ? live.filter((item) => stackPlace(item) < place).length
      : lastSlots.reduce<number>((below, slot, liveIndex) =>
        slot !== undefined && slot < candidate.item.index ? liveIndex + 1 : below, 0);
  };
  const waiting = held
    .map((candidate, heldIndex) => ({ heldIndex, slot: candidate.item.index, above: liveBelow(candidate) }))
    .sort((a, b) => a.above - b.above || a.slot - b.slot);
  let next = 0;
  const take = (preferred: number) => {
    const slot = Math.max(next, preferred);
    next = slot + 1;
    return slot;
  };
  for (let liveIndex = 0; liveIndex <= live.length; liveIndex += 1) {
    while (waiting.length > 0 && waiting[0].above <= liveIndex) {
      const { heldIndex, slot } = waiting.shift()!;
      heldSlots[heldIndex] = take(slot);
    }
    if (liveIndex < live.length) liveSlots[liveIndex] = take(lastSlots[liveIndex] ?? next);
  }
  return { liveSlots, heldSlots };
}

export function deriveHeldStack({
  memory,
  board,
  cues,
  gameState,
  session,
  canHold,
}: {
  memory: HeldStackMemory;
  /** The committed stack's cards, bottom first, failed ones included. */
  board: readonly LiveStackItem[];
  cues: readonly TargetsIllegalCue[];
  gameState: GameState | null;
  session: StackSessionKey;
  /** False under reduced motion or speed 0: never hold a card. */
  canHold: boolean;
}): HeldStackDraw {
  if (!gameState) {
    return {
      failedIds: NO_FAILED_IDS,
      live: board.map((item, index) => ({ ...item, index })),
      held: [],
      failedMemberIds: new Map(),
      memory: emptyHeldStackMemory(session),
    };
  }

  const sameSession = memory.session.generation === session.generation
    && memory.session.rewindCount === session.rewindCount;
  const drawnBoard = board.map((item, index) => ({ ...item, index }));
  if (!sameSession || !canHold) {
    return {
      failedIds: NO_FAILED_IDS,
      live: drawnBoard,
      held: [],
      failedMemberIds: new Map(),
      memory: {
        committed: { gameState, drawn: drawnBoard },
        previous: null,
        candidates: [],
        departedCues: NO_CUES,
        session,
      },
    };
  }

  // The cue, not the commit, ends an entry's life here: the grey starts before
  // the board that removes the entry is committed, and the card, the count, the
  // Next badge and the focus order all follow this one answer.
  const boardIds = new Set(gameState.stack.map((entry) => entry.id));
  const failedCues = cues.filter(
    (cue): cue is Extract<TargetsIllegalCue, { mode: "slot" }> => cue.mode === "slot"
      && !(boardIds.has(cue.objectId) && memory.departedCues.has(cue.key)),
  );
  const departedCues = new Set(cues
    .filter((cue) => memory.departedCues.has(cue.key) || !boardIds.has(cue.objectId))
    .map((cue) => cue.key));
  const failedIds = new Set(failedCues.map((cue) => cue.objectId));
  const liveStackIds = new Set([...boardIds].filter((id) => !failedIds.has(id)));
  const live: LiveStackItem[] = [];
  for (const item of board) {
    const ids = memberIds(item);
    const failedMembers = ids.filter((id) => failedIds.has(id)).length;
    if (failedMembers === ids.length) continue;
    live.push(failedMembers === 0 ? item : { ...item, groupCount: item.groupCount - failedMembers });
  }

  // Failed entries the committed stack still draws as cards of their own. Each
  // is its own picture, also when it was folded into a live group until now.
  const failedCards = drawnBoard.filter((item) => memberIds(item).every((id) => failedIds.has(id)));
  const candidates: HeldCandidate[] = [];
  for (const candidate of memory.candidates) {
    const ids = memberIds(candidate.item);
    if (!failedCues.some((cue) => ids.includes(cue.objectId))) continue;
    const unfolded = ids.some((id) => liveStackIds.has(id))
      && failedCards.some((card) => ids.includes(card.entry.id));
    if (!unfolded) candidates.push(candidate);
  }
  const hasCandidateFor = (objectId: ObjectId) =>
    candidates.some((candidate) => memberIds(candidate.item).includes(objectId));
  const snapshots = [memory.committed, memory.previous, { gameState, drawn: drawnBoard }];
  for (const cue of failedCues) {
    if (hasCandidateFor(cue.objectId)) continue;
    const card = failedCards.find((item) => memberIds(item).includes(cue.objectId));
    if (card) {
      const drawnBefore = memory.committed?.drawn.find((item) => memberIds(item).includes(cue.objectId));
      candidates.push({ item: { ...card, index: drawnBefore?.index ?? card.index }, heldState: gameState });
      continue;
    }
    for (const snapshot of snapshots) {
      if (!snapshot) continue;
      const found = snapshot.drawn.find((item) => memberIds(item).includes(cue.objectId));
      if (!found) continue;
      candidates.push({ item: found, heldState: snapshot.gameState });
      break;
    }
  }

  const heldCandidates: HeldCandidate[] = [];
  const groupMatches: { failed: ObjectId[]; remaining: ObjectId[] }[] = [];
  for (const candidate of candidates) {
    const rememberedIds = memberIds(candidate.item);
    const remaining = rememberedIds.filter((id) => liveStackIds.has(id));
    if (remaining.length === 0) {
      heldCandidates.push(candidate);
    } else if ((candidate.item.groupedObjectIds?.length ?? 0) > 1) {
      groupMatches.push({ failed: rememberedIds.filter((id) => failedIds.has(id)), remaining });
    }
  }

  const failedMemberIds = new Map<ObjectId, ObjectId[]>();
  if (groupMatches.length > 0) {
    const liveMembers = live.map((item) => ({ entryId: item.entry.id, ids: memberIds(item) }));
    for (const { failed, remaining } of groupMatches) {
      let matched = liveMembers.filter(({ ids }) => remaining.every((id) => ids.includes(id)));
      if (matched.length === 0) {
        matched = liveMembers.filter(({ ids }) => remaining.some((id) => ids.includes(id)));
      }
      for (const { entryId } of matched) {
        failedMemberIds.set(entryId, [...(failedMemberIds.get(entryId) ?? []), ...failed]);
      }
    }
  }

  const { liveSlots, heldSlots } = assignSlots(
    live, heldCandidates, memory.committed?.drawn ?? [], [...boardIds],
  );

  const liveOutput = live.map((item, liveIndex) => ({ ...item, index: liveSlots[liveIndex] }));
  const heldOutput = heldCandidates.map((candidate, heldIndex) => ({
    ...candidate.item,
    index: heldSlots[heldIndex],
    heldState: candidate.heldState,
  }));
  // A held card remembers the slot it was drawn in, not the one it started in.
  const placedCandidates = candidates.map((candidate) => {
    const heldIndex = heldCandidates.indexOf(candidate);
    return heldIndex < 0 ? candidate : { ...candidate, item: { ...candidate.item, index: heldSlots[heldIndex] } };
  });
  const committed: StackCommitSnapshot = { gameState, drawn: liveOutput };
  const stateChanged = memory.committed?.gameState !== gameState;
  return {
    failedIds,
    live: liveOutput,
    held: heldOutput,
    failedMemberIds,
    memory: {
      committed,
      previous: stateChanged ? memory.committed : memory.previous,
      candidates: placedCandidates,
      departedCues,
      session,
    },
  };
}
