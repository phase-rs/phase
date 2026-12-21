import type {
  GameState,
  ObjectId,
  StackEntry as StackEntryType,
  StackEntryDisplay,
} from "../../adapter/types.ts";
import type { TargetsIllegalCue } from "../../animation/targetsIllegalCues.ts";

/** A live stack card as StackDisplay grouped it, before it is given a pile slot. */
export interface LiveStackItem {
  entry: StackEntryType;
  choiceObjectId?: ObjectId;
  groupedObjectIds?: ObjectId[];
  groupCount: number;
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
  session: StackSessionKey;
}

export interface HeldStackDraw {
  /** Live entries with their drawn slots. */
  live: readonly DrawnStackItem[];
  /** Remembered entries that no longer have live members, as held pictures. */
  held: readonly HeldStackCard[];
  /** Remembered group member ids each live entry continues, for cue matching. */
  groupCueMemberIds: ReadonlyMap<ObjectId, readonly ObjectId[]>;
  memory: HeldStackMemory;
}

export function emptyHeldStackMemory(session: StackSessionKey): HeldStackMemory {
  return { committed: null, previous: null, candidates: [], session };
}

function memberIds(item: { entry: { id: ObjectId }; groupedObjectIds?: readonly ObjectId[] }): ObjectId[] {
  const ids = item.groupedObjectIds && item.groupedObjectIds.length > 0
    ? [...item.groupedObjectIds]
    : [];
  if (!ids.includes(item.entry.id)) ids.push(item.entry.id);
  return ids;
}

export function deriveHeldStack({
  memory,
  live,
  cues,
  gameState,
  session,
  canHold,
}: {
  memory: HeldStackMemory;
  live: readonly LiveStackItem[];
  cues: readonly TargetsIllegalCue[];
  gameState: GameState | null;
  session: StackSessionKey;
  /** False under reduced motion or speed 0: never hold a card. */
  canHold: boolean;
}): HeldStackDraw {
  if (!gameState) {
    return {
      live: live.map((item, index) => ({ ...item, index })),
      held: [],
      groupCueMemberIds: new Map(),
      memory: { committed: null, previous: null, candidates: [], session },
    };
  }

  const sameSession = memory.session.generation === session.generation
    && memory.session.rewindCount === session.rewindCount;
  const naturalLive = live.map((item, index) => ({ ...item, index }));
  if (!sameSession || !canHold) {
    return {
      live: naturalLive,
      held: [],
      groupCueMemberIds: new Map(),
      memory: {
        committed: { gameState, drawn: naturalLive },
        previous: null,
        candidates: [],
        session,
      },
    };
  }

  const liveStackIds = new Set(gameState.stack.map((entry) => entry.id));
  const failedCues = cues.filter(
    (cue): cue is Extract<TargetsIllegalCue, { mode: "slot" }> =>
      cue.mode === "slot" && !liveStackIds.has(cue.objectId),
  );

  const candidates: HeldCandidate[] = [];
  for (const candidate of memory.candidates) {
    const ids = memberIds(candidate.item);
    if (failedCues.some((cue) => ids.includes(cue.objectId))) candidates.push(candidate);
  }
  const hasCandidateFor = (objectId: ObjectId) =>
    candidates.some((candidate) => memberIds(candidate.item).includes(objectId));
  const snapshots = [memory.committed, memory.previous];
  for (const cue of failedCues) {
    if (hasCandidateFor(cue.objectId)) continue;
    for (const snapshot of snapshots) {
      if (!snapshot) continue;
      const found = snapshot.drawn.find((item) => memberIds(item).includes(cue.objectId));
      if (!found) continue;
      candidates.push({ item: found, heldState: snapshot.gameState });
      break;
    }
  }

  const heldCandidates: HeldCandidate[] = [];
  const groupMatches: { rememberedIds: ObjectId[]; remaining: ObjectId[] }[] = [];
  for (const candidate of candidates) {
    const rememberedIds = memberIds(candidate.item);
    const remaining = rememberedIds.filter((id) => liveStackIds.has(id));
    if (remaining.length === 0) {
      heldCandidates.push(candidate);
    } else if ((candidate.item.groupedObjectIds?.length ?? 0) > 1) {
      groupMatches.push({ rememberedIds, remaining });
    }
  }

  const groupCueMemberIds = new Map<ObjectId, ObjectId[]>();
  if (groupMatches.length > 0) {
    const liveMembers = live.map((item) => ({ entryId: item.entry.id, ids: memberIds(item) }));
    for (const { rememberedIds, remaining } of groupMatches) {
      let matched = liveMembers.filter(({ ids }) => remaining.every((id) => ids.includes(id)));
      if (matched.length === 0) {
        matched = liveMembers.filter(({ ids }) => remaining.some((id) => ids.includes(id)));
      }
      for (const { entryId } of matched) {
        const existing = groupCueMemberIds.get(entryId);
        if (!existing) {
          groupCueMemberIds.set(entryId, [...rememberedIds]);
        } else {
          for (const id of rememberedIds) if (!existing.includes(id)) existing.push(id);
        }
      }
    }
  }

  let liveSlots: number[];
  let heldSlots: number[];
  if (heldCandidates.length === 0) {
    liveSlots = live.map((_, index) => index);
    heldSlots = [];
  } else {
    const previousDrawn = memory.committed?.drawn ?? [];
    const usedPrevious = new Set<number>();
    const matched = new Array<number | undefined>(live.length);
    live.forEach((item, liveIndex) => {
      const previousIndex = previousDrawn.findIndex(
        (previous, index) => !usedPrevious.has(index) && previous.entry.id === item.entry.id,
      );
      if (previousIndex < 0) return;
      usedPrevious.add(previousIndex);
      matched[liveIndex] = previousDrawn[previousIndex].index;
    });
    live.forEach((item, liveIndex) => {
      if (matched[liveIndex] !== undefined) return;
      const ids = memberIds(item);
      let bestIndex = -1;
      let bestOverlap = 0;
      previousDrawn.forEach((previous, index) => {
        if (usedPrevious.has(index)) return;
        const overlap = memberIds(previous).filter((id) => ids.includes(id)).length;
        if (overlap > bestOverlap) {
          bestOverlap = overlap;
          bestIndex = index;
        }
      });
      if (bestIndex < 0) return;
      usedPrevious.add(bestIndex);
      matched[liveIndex] = previousDrawn[bestIndex].index;
    });

    const occupied = new Set<number>();
    liveSlots = new Array<number>(live.length);
    live.forEach((_, liveIndex) => {
      const slot = matched[liveIndex];
      if (slot === undefined || occupied.has(slot)) return;
      occupied.add(slot);
      liveSlots[liveIndex] = slot;
    });
    const nextFreeFrom = (slot: number) => {
      let next = slot;
      while (occupied.has(next)) next += 1;
      return next;
    };
    heldSlots = heldCandidates.map((candidate) => {
      const slot = occupied.has(candidate.item.index)
        ? nextFreeFrom(Math.max(0, ...occupied) + 1)
        : candidate.item.index;
      occupied.add(slot);
      return slot;
    });
    let nextNew = occupied.size === 0 ? 0 : Math.max(...occupied) + 1;
    live.forEach((_, liveIndex) => {
      if (liveSlots[liveIndex] !== undefined) return;
      const slot = nextFreeFrom(nextNew);
      occupied.add(slot);
      liveSlots[liveIndex] = slot;
      nextNew = slot + 1;
    });
  }

  const liveOutput = live.map((item, liveIndex) => ({ ...item, index: liveSlots[liveIndex] }));
  const heldOutput = heldCandidates.map((candidate, heldIndex) => ({
    ...candidate.item,
    index: heldSlots[heldIndex],
    heldState: candidate.heldState,
  }));
  const committed: StackCommitSnapshot = { gameState, drawn: liveOutput };
  const stateChanged = memory.committed?.gameState !== gameState;
  return {
    live: liveOutput,
    held: heldOutput,
    groupCueMemberIds,
    memory: {
      committed,
      previous: stateChanged ? memory.committed : memory.previous,
      candidates,
      session,
    },
  };
}
