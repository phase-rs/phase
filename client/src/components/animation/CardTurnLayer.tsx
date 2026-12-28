import { useLayoutEffect, useRef, useState } from "react";

import type { ObjectId } from "../../adapter/types.ts";
import { subscribeDrawMotion } from "../../animation/cardFlightTiming.ts";
import {
  animateTileParts,
  cloneTileCopy,
  copyTileFace,
  applyOverhang,
  dropOverhangHits,
  measureOverhang,
  type Overhang,
  dropPileParts,
  faceKey,
  findTurnTile,
  fitMarkers,
  giveDepth,
  liftTileParts,
  mirrorTilePaint,
  occurrenceKey,
  RING_ATTRIBUTE,
  ringTile,
  TURN_PICTURE_WAIT_MS,
  tileMembers,
  tilePaintsFace,
  tilePictureRequest,
  transformsInView,
  turningObjects,
  turnTiming,
  TURNING_ATTRIBUTE,
  type TilePictureRequest,
  type TurningObject,
} from "../../animation/cardTurn.ts";
import { endTileHolder, holdsTile, ownTile, releaseTile, tilesCoveredBefore, type TileOwner } from "../../animation/tileOwner.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { TilePictureProbe } from "./TilePictureProbe.tsx";

const CLOSE_EASING = "cubic-bezier(0.5,0,1,0.6)";
const OPEN_EASING = "cubic-bezier(0,0.5,0.4,1)";

interface Turn extends TurningObject, TileOwner {
  /** The old side, taken before React repainted. Cards of one pile share it until placed. */
  copy: HTMLElement;
  /** The face being turned to. */
  face: string;
  timing: { closeMs: number; openMs: number };
  /** Every occurrence turning in this update. A pile turns only if all of it does. */
  batch: ReadonlySet<string>;
  /** Paints the tile's glow and outline while its parts move. */
  ring?: HTMLElement;
  /** The marks sticking out of the old face, which is what is seen until the turn is edge-on, and of the new. */
  oldHits: Overhang | null;
  newHits?: Overhang | null;
  /** The picture wait is over and the tile's parts are moving. */
  moving: boolean;
  frame?: number;
  animations: Animation[];
}

/** A transform's new face, loading ahead of the update that shows it. */
interface Probe {
  key: string;
  request: TilePictureRequest;
  /** The tile picture's box, so a responsive source is chosen as the tile will. */
  width: number;
  height: number;
  /** The update it was offered for; the probe goes when that update does. */
  snapshotSeq: number;
}

/** Runs `done` when the last of `animations` ends; at once where there are none. */
function whenEnded(animations: Animation[], done: () => void) {
  const last = animations[animations.length - 1];
  if (last) last.onfinish = done;
  else done();
}

/**
 * Turns over the board tiles of cards that transformed or were turned face up.
 * The old side is copied when the update reaches the store, before React
 * repaints; the turn starts once the tile says it paints the new face.
 */
export function CardTurnLayer() {
  const events = useGameStore((s) => s.events);
  const gameState = useGameStore((s) => s.gameState);
  const [probes, setProbes] = useState<Probe[]>([]);
  const place = useRef<() => void>(() => {});
  const verify = useRef<() => void>(() => {});

  useLayoutEffect(() => {
    const turns = new Map<ObjectId, Turn>();
    /** The newest update whose presentation was skipped before it committed. */
    let skippedSeq = -1;

    const load = (probe: Probe) => setProbes((current) =>
      current.some(({ key }) => key === probe.key) ? current : [...current, probe]);
    const retireProbes = (retired: (snapshotSeq: number) => boolean) => setProbes((current) => {
      const kept = current.filter(({ snapshotSeq }) => !retired(snapshotSeq));
      return kept.length === current.length ? current : kept;
    });

    /** Lays the copy on a tile no other turn owns. */
    const cover = (turn: Turn, tile: HTMLElement): boolean => {
      if (!ownTile(turn, tile)) return false;
      if (tileMembers(tile).length === 1) dropPileParts(turn.copy);
      fitMarkers(turn.copy, tile);
      tile.append(turn.copy);
      tile.setAttribute(TURNING_ATTRIBUTE, "");
      // Only a waiting turn is covered, so the old face's marks are the ones seen.
      applyOverhang(tile, turn.oldHits);
      return true;
    };
    const uncover = (turn: Turn) => {
      turn.copy.remove();
      if (turn.tile && holdsTile(turn)) turn.tile.removeAttribute(TURNING_ATTRIBUTE);
    };
    const disown = (turn: Turn) => {
      uncover(turn);
      if (turn.tile && holdsTile(turn)) {
        dropOverhangHits(turn.tile);
      }
      releaseTile(turn);
    };

    /** Ends a turn, finished or not: the tile shows the current card. */
    const release = (turn: Turn) => {
      if (turns.get(turn.id) !== turn) return;
      turns.delete(turn.id);
      if (turn.frame !== undefined) cancelAnimationFrame(turn.frame);
      for (const animation of turn.animations) animation.cancel();
      turn.ring?.remove();
      if (turn.tile && holdsTile(turn)) {
        turn.tile.removeAttribute(RING_ATTRIBUTE);
      }
      disown(turn);
    };
    const releaseAll = () => {
      for (const turn of [...turns.values()]) release(turn);
    };

    /**
     * Whether a placed turn may go on. Its card must still be on a tile it
     * owns, with every card under that tile turning. Before the parts move,
     * the tile may be rebuilt in another row and the copy follows it.
     */
    const check = (turn: Turn): boolean => {
      const tile = findTurnTile(turn);
      if (tile && tileMembers(tile).every((member) => turn.batch.has(member))) {
        if (tile === turn.tile) return true;
        if (!turn.moving) {
          disown(turn);
          if (cover(turn, tile)) return true;
        }
      }
      release(turn);
      return false;
    };
    verify.current = () => {
      for (const turn of [...turns.values()]) {
        if (turn.tile) check(turn);
      }
    };

    const open = (turn: Turn, tile: HTMLElement, closing: Animation[]) => {
      uncover(turn);
      const opening = animateTileParts(tile, "rotate", ["y -90deg", "y 0deg"], {
        duration: turn.timing.openMs, easing: OPEN_EASING,
      });
      for (const animation of closing) animation.cancel();
      applyOverhang(tile, turn.newHits ?? null);
      turn.animations.push(...opening);
      whenEnded(opening, () => release(turn));
    };
    const close = (turn: Turn, tile: HTMLElement) => {
      const { closeMs, openMs } = turn.timing;
      turn.moving = true;
      // Measured before any part turns. The old face's click area stays until the new face comes round.
      turn.newHits = measureOverhang(tile);
      // Before the parts are animated, so the ring is one of them.
      turn.ring = ringTile(tile);
      const closing = animateTileParts(tile, "rotate", ["y 0deg", "y 90deg"], {
        duration: closeMs, easing: CLOSE_EASING, fill: "forwards",
      });
      turn.animations.push(
        ...giveDepth(tile, closeMs + openMs),
        ...liftTileParts(tile, closeMs + openMs),
        ...closing,
      );
      whenEnded(closing, () => open(turn, tile, closing));
    };

    /** Holds the old side until the tile says it paints the new face, then
     *  keeps checking the turn until it ends. */
    const watch = (turn: Turn) => {
      const deadline = performance.now() + TURN_PICTURE_WAIT_MS;
      const frame = () => {
        if (!check(turn)) return;
        const tile = turn.tile!;
        if (!turn.moving) fitMarkers(turn.copy, tile);
        if (!turn.moving && (tilePaintsFace(tile, turn.face) || performance.now() >= deadline)) {
          close(turn, tile);
        }
        if (turns.get(turn.id) === turn && turn.ring) mirrorTilePaint(tile, turn.ring);
        if (turns.get(turn.id) === turn) turn.frame = requestAnimationFrame(frame);
      };
      turn.frame = requestAnimationFrame(frame);
    };

    place.current = () => {
      const captured = [...turns.values()].filter((turn) => !turn.tile);
      const placed = new Map<HTMLElement, Turn>();
      for (const turn of captured) {
        const tile = findTurnTile(turn);
        // A pile with unchanged cards never turns; a pile turning whole turns once.
        if (!tile || placed.has(tile) || !tileMembers(tile).every((member) => turn.batch.has(member))) release(turn);
        else placed.set(tile, turn);
      }
      // A pile that split: each tile needs the old side to itself, taken before
      // the first tile changes it.
      const used = new Set<HTMLElement>();
      for (const turn of placed.values()) {
        if (used.has(turn.copy)) turn.copy = cloneTileCopy(turn.copy);
        used.add(turn.copy);
      }
      for (const [tile, turn] of placed) {
        // An attached card stands still in its host's turn, so it has its own here.
        if (cover(turn, tile)) watch(turn);
        else release(turn);
      }
    };

    const unsubscribeGame = useGameStore.subscribe((next, previous) => {
      if (next.gameSessionGeneration !== previous.gameSessionGeneration
        || next.rewindCount !== previous.rewindCount
        || (next.pendingUndoId !== previous.pendingUndoId && next.pendingUndoId !== null)) {
        releaseAll();
        retireProbes(() => true);
        return;
      }
      if (next.lastCommittedSeq !== previous.lastCommittedSeq) {
        retireProbes((snapshotSeq) => snapshotSeq <= next.lastCommittedSeq);
      }
      const published = next.events !== previous.events && next.eventsPresented;
      // A second turn of any card under a turning tile just shows the cards, and
      // no turn starts from a tile under a copy. Found first: the check below
      // would end that turn and let a new one start.
      const covered = tilesCoveredBefore(next);
      const again = new Set<ObjectId>();
      for (const event of published ? next.events : []) {
        if (event.type !== "Transformed" && event.type !== "TurnedFaceUp") continue;
        const id = event.data.object_id;
        for (const turn of [...turns.values()]) {
          if (turn.id !== id && !(turn.tile && tileMembers(turn.tile).some((m) => m.startsWith(`${id}:`)))) continue;
          again.add(turn.id);
          release(turn);
        }
        for (const tile of covered) {
          if (tileMembers(tile).some((member) => member.startsWith(`${id}:`))) endTileHolder(tile);
        }
      }
      if (next.gameState !== previous.gameState) {
        for (const turn of [...turns.values()]) {
          const object = next.gameState?.objects[turn.id];
          // A takeback can restore the old face before it reports the rewind.
          if (object?.zone !== "Battlefield" || (object.incarnation ?? 0) !== turn.incarnation
            || faceKey(object) !== turn.face) release(turn);
        }
      }
      if (!published || !previous.gameState || !next.gameState || next.pendingUndoId !== null) return;
      if (next.lastCommittedSeq <= skippedSeq) return;
      const timing = turnTiming();
      if (!timing) return;
      const turning = turningObjects(previous.gameState, next.gameState, next.events);
      const batch = new Set(turning.map(occurrenceKey));
      // One copy to a tile, however many cards of its pile turn.
      const copies = new Map<HTMLElement, HTMLElement>();
      for (const object of turning) {
        const tile = findTurnTile(object);
        // A tile another presentation has hidden has nothing to copy.
        if (again.has(object.id) || !tile || covered.has(tile) || tile.classList.contains("invisible")) continue;
        const copy = copies.get(tile) ?? copyTileFace(tile);
        copies.set(tile, copy);
        // Read before React repaints the tile with the new face.
        const oldHits = measureOverhang(tile);
        const turn: Turn = {
          ...object, copy, face: faceKey(next.gameState.objects[object.id]),
          timing, batch, tile: null, moving: false, animations: [], oldHits, end: () => release(turn),
        };
        turns.set(object.id, turn);
      }
    });

    // Start loading a transform's new face when its step starts. Only for a card
    // face up before and after: nothing hidden is requested ahead of the update.
    const unsubscribeSteps = useAnimationStore.subscribe((next, previous) => {
      if (next.presentationCancellationGeneration !== previous.presentationCancellationGeneration) {
        skippedSeq = Math.max(skippedSeq, next.presentationSnapshotSeq);
        releaseAll();
        retireProbes(() => true);
        return;
      }
      if (!next.activeStep && next.queue.length === 0) {
        retireProbes(() => true);
        return;
      }
      if (next.abandonedSnapshotSeq !== previous.abandonedSnapshotSeq) {
        retireProbes((snapshotSeq) => snapshotSeq <= next.abandonedSnapshotSeq);
      }
      const step = next.activeStep;
      if (step === previous.activeStep || !step || !turnTiming()) return;
      const { gameState: before, pendingUndoId, lastCommittedSeq } = useGameStore.getState();
      // Nothing for an update being undone, or one already shown or given up.
      if (pendingUndoId !== null || step.snapshotSeq <= lastCommittedSeq
        || step.snapshotSeq <= next.abandonedSnapshotSeq) return;
      for (const { event } of step.effects) {
        if (event.type !== "Transformed") continue;
        const id = event.data.object_id;
        const old = before?.objects[id];
        const now = next.animationNewState?.objects[id];
        if (old?.zone !== "Battlefield" || now?.zone !== "Battlefield" || !transformsInView(old, now)) continue;
        const incarnation = now.incarnation ?? 0;
        if ((old.incarnation ?? 0) !== incarnation) continue;
        const tile = findTurnTile({ id, incarnation });
        if (!tile) continue;
        const picture = tile.querySelector<HTMLElement>("[data-painted-face] img");
        const request = tilePictureRequest(now, usePreferencesStore.getState().battlefieldCardDisplay);
        load({
          key: JSON.stringify([id, request]),
          request,
          width: picture?.offsetWidth || tile.offsetWidth,
          height: picture?.offsetHeight || tile.offsetHeight,
          snapshotSeq: step.snapshotSeq,
        });
      }
    });

    const stopIfStill = () => {
      if (turnTiming()) return;
      releaseAll();
      retireProbes(() => true);
    };
    const unsubscribePreferences = usePreferencesStore.subscribe(stopIfStill);
    const unsubscribeMotion = subscribeDrawMotion(stopIfStill);
    document.addEventListener("visibilitychange", stopIfStill);

    return () => {
      unsubscribeGame();
      unsubscribeSteps();
      unsubscribePreferences();
      unsubscribeMotion();
      document.removeEventListener("visibilitychange", stopIfStill);
      releaseAll();
    };
  }, []);

  // Both run in the commit that repainted the tiles, before the browser shows it:
  // a regrouped pile must not paint under another card's copy.
  useLayoutEffect(() => place.current(), [events]);
  useLayoutEffect(() => verify.current(), [gameState]);

  return (
    <>
      {probes.map(({ key, request, width, height }) => (
        <TilePictureProbe key={key} request={request} width={width} height={height} />
      ))}
    </>
  );
}
