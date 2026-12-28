import { create } from "zustand";
import { useShallow } from "zustand/react/shallow";
import type { ObjectId } from "../adapter/types.ts";
import { releaseFlightVeilOnCommit } from "../animation/presenters/flightVeilHold.ts";
import { useGameStore } from "./gameStore.ts";

/** A tile that replaces a pile's card at the commit mounts with it, so the
 *  picture is needed for a moment after the commit and never later. */
const HELD_PICTURE_GRACE_MS = 500;

/** What one engine batch has shown leaving the piles on screen, until its
 *  snapshot commits or can no longer commit. */
interface BatchLoss {
  /** Every pile member seen leaving, whichever presentation showed it. */
  gone: Set<ObjectId>;
  /** Those a pile's one sliding card stood for. */
  slid: Set<ObjectId>;
  /** Those already off their pile's number. */
  counted: Set<ObjectId>;
  /** Ends the wait for the commit. */
  stopWaiting?(): void;
}
const batches = new Map<number, BatchLoss>();

interface PileLossState {
  /** Cards off their pile's number while their snapshot is still to commit.
   *  Only what is shown follows this; what can be clicked follows the state. */
  departedIds: ReadonlySet<ObjectId>;
}

export const usePileLossStore = create<PileLossState>()(() => ({ departedIds: new Set() }));

const publish = () => usePileLossStore.setState({
  departedIds: new Set([...batches.values()].flatMap(({ counted }) => [...counted])),
});

/** `ids` without the cards already seen leaving; the same array while none has. */
export function useShownMembers(ids: readonly ObjectId[]): readonly ObjectId[] {
  return usePileLossStore(useShallow(({ departedIds }) =>
    departedIds.size === 0 ? ids : ids.filter((id) => !departedIds.has(id))));
}

/** `count`, a number for the cards `ids`, without the cards already seen leaving. */
export function useShownCount(ids: readonly ObjectId[], count = ids.length): number {
  return count - (ids.length - useShownMembers(ids).length);
}

/** The game a picture or a loss belongs to: a new game and an undo change it. */
export const gameSessionKey = ({ gameSessionGeneration, rewindCount, pendingUndoId }: ReturnType<typeof useGameStore.getState>) =>
  `${gameSessionGeneration}:${rewindCount}:${pendingUndoId ?? ""}`;

/** The picture a pile was showing, for the tile that replaces the pile's. */
export interface HeldPicture {
  /** `null` where the pile had none. */
  picture: HTMLCanvasElement | null;
  snapshotSeq: number;
  session: string;
}
const pictures = new Map<ObjectId, HeldPicture>();

export function heldPictureFor(id: ObjectId): HeldPicture | undefined {
  const held = pictures.get(id);
  return held && held.session === gameSessionKey(useGameStore.getState()) ? held : undefined;
}

function dropPictures(snapshotSeq: number) {
  for (const [id, held] of pictures) if (held.snapshotSeq === snapshotSeq) pictures.delete(id);
}

/** Holds what a pile shows for each member that stays. */
export function holdPilePicture(snapshotSeq: number, survivors: readonly ObjectId[], picture: HTMLCanvasElement | null): void {
  if (!batches.has(snapshotSeq)) return;
  const session = gameSessionKey(useGameStore.getState());
  // A tile that has painted nothing of its own yet still shows an earlier loss's picture.
  for (const id of survivors) pictures.set(id, { picture: picture ?? heldPictureFor(id)?.picture ?? null, snapshotSeq, session });
}

/** Whether a presentation still waiting for its commit has shown `id` leave its pile. */
export function goneFromPile(id: ObjectId): boolean {
  for (const { gone } of batches.values()) if (gone.has(id)) return true;
  return false;
}

/** Whether this batch's sliding card has already stood for `id`. */
export const slidFromPile = (snapshotSeq: number, id: ObjectId) => batches.get(snapshotSeq)?.slid.has(id) === true;

function retire(snapshotSeq: number) {
  const counted = batches.get(snapshotSeq)?.counted;
  batches.delete(snapshotSeq);
  if (counted && counted.size > 0) publish();
}

/** Takes back what a batch has shown, when its snapshot was refused: nothing
 *  else would ever end the wait for its commit. */
export function refusePileLoss(snapshotSeq: number): void {
  const batch = batches.get(snapshotSeq);
  if (!batch) return;
  batch.stopWaiting?.();
  retire(snapshotSeq);
  dropPictures(snapshotSeq);
}

/** Records `ids` as seen leaving. A skip does not take that back: the commit
 *  follows, and the count must not go up again in between. */
export function recordPileLoss(snapshotSeq: number, ids: readonly ObjectId[], slid: boolean): void {
  let batch = batches.get(snapshotSeq);
  if (!batch) {
    batches.set(snapshotSeq, batch = { gone: new Set(), slid: new Set(), counted: new Set() });
    const session = gameSessionKey(useGameStore.getState());
    batch.stopWaiting = releaseFlightVeilOnCommit(snapshotSeq, () => {
      retire(snapshotSeq);
      const game = useGameStore.getState();
      const committed = game.lastCommittedSeq >= snapshotSeq && gameSessionKey(game) === session;
      if (committed) setTimeout(dropPictures, HELD_PICTURE_GRACE_MS, snapshotSeq);
      else dropPictures(snapshotSeq);
    });
  }
  for (const id of ids) {
    batch.gone.add(id);
    if (slid) batch.slid.add(id);
  }
}

/** Takes `ids` off their pile's number now, each until the batch that lost it is settled. */
export function countPileLoss(snapshotSeq: number, ids: readonly ObjectId[]): void {
  if (!batches.has(snapshotSeq)) return;
  for (const { gone, counted } of batches.values()) for (const id of ids) if (gone.has(id)) counted.add(id);
  publish();
}
