import { useLayoutEffect, useRef, useState } from "react";

import type { ObjectId } from "../../adapter/types.ts";
import { subscribeDrawMotion } from "../../animation/cardFlightTiming.ts";
import {
  animateTileParts,
  copyTileFace,
  dropPileParts,
  faceKey,
  findTurnTile,
  giveDepth,
  liftTileParts,
  TURN_PICTURE_WAIT_MS,
  tileMembers,
  tilePaints,
  tilePictureRequest,
  transformsInView,
  turningObjects,
  turnTiming,
  TURNING_ATTRIBUTE,
  type TilePictureRequest,
  type TurningObject,
} from "../../animation/cardTurn.ts";
import { useAnimationStore } from "../../stores/animationStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { TilePictureProbe } from "./TilePictureProbe.tsx";

const CLOSE_EASING = "cubic-bezier(0.5,0,1,0.6)";
const OPEN_EASING = "cubic-bezier(0,0.5,0.4,1)";

interface Turn extends TurningObject {
  /** The old side, taken before React repainted. */
  copy: HTMLElement;
  /** The new face's picture request. */
  key: string;
  /** The face being turned to. */
  face: string;
  timing: { closeMs: number; openMs: number };
  /** Every object turning in this update. A pile turns only if all of it does. */
  batch: ReadonlySet<ObjectId>;
  /** The tile the copy lies on, once the update has repainted. */
  tile: HTMLElement | null;
  frame?: number;
  animations: Animation[];
}

interface Probe {
  key: string;
  request: TilePictureRequest;
}

function probeFor(id: ObjectId): Probe | null {
  const object = useAnimationStore.getState().animationNewState?.objects[id]
    ?? useGameStore.getState().gameState?.objects[id];
  if (!object) return null;
  const request = tilePictureRequest(object, usePreferencesStore.getState().battlefieldCardDisplay);
  return { key: JSON.stringify([id, request]), request };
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
 * repaints; the turn starts once the new face's picture can be painted.
 */
export function CardTurnLayer() {
  const events = useGameStore((s) => s.events);
  const [probes, setProbes] = useState<Probe[]>([]);
  const pictures = useRef(new Map<string, string | null>());
  const place = useRef<() => void>(() => {});

  useLayoutEffect(() => {
    const turns = new Map<ObjectId, Turn>();
    const loaded = pictures.current;

    const load = (probe: Probe) => setProbes((current) =>
      current.some(({ key }) => key === probe.key) ? current : [...current, probe]);
    const unloadUnused = () => setProbes((current) => {
      const used = new Set([...turns.values()].map(({ key }) => key));
      const kept = current.filter(({ key }) => used.has(key));
      for (const { key } of current) if (!used.has(key)) loaded.delete(key);
      return kept.length === current.length ? current : kept;
    });

    const cover = (turn: Turn, tile: HTMLElement) => {
      turn.tile = tile;
      if (tileMembers(tile).length === 1) dropPileParts(turn.copy);
      tile.append(turn.copy);
      tile.setAttribute(TURNING_ATTRIBUTE, "");
    };
    const uncover = (turn: Turn) => {
      turn.copy.remove();
      turn.tile?.removeAttribute(TURNING_ATTRIBUTE);
    };

    /** Ends a turn, finished or not: the tile shows the current card. */
    const release = (turn: Turn) => {
      if (turns.get(turn.id) !== turn) return;
      turns.delete(turn.id);
      if (turn.frame !== undefined) cancelAnimationFrame(turn.frame);
      for (const animation of turn.animations) animation.cancel();
      uncover(turn);
      unloadUnused();
    };
    const releaseAll = () => {
      for (const turn of [...turns.values()]) release(turn);
      unloadUnused();
    };

    const open = (turn: Turn, tile: HTMLElement, closing: Animation[]) => {
      uncover(turn);
      const opening = animateTileParts(tile, "rotate", ["y -90deg", "y 0deg"], {
        duration: turn.timing.openMs, easing: OPEN_EASING,
      });
      for (const animation of closing) animation.cancel();
      turn.animations.push(...opening);
      whenEnded(opening, () => release(turn));
    };
    const close = (turn: Turn, tile: HTMLElement) => {
      const { closeMs, openMs } = turn.timing;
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

    /** Holds the old side until the tile paints the new picture. */
    const waitForPicture = (turn: Turn) => {
      const deadline = performance.now() + TURN_PICTURE_WAIT_MS;
      const check = () => {
        // The tile may be rebuilt in another row while we wait.
        const tile = findTurnTile(turn);
        if (!tile || !tileMembers(tile).every((id) => turn.batch.has(id))) {
          release(turn);
          return;
        }
        if (tile !== turn.tile) {
          uncover(turn);
          cover(turn, tile);
        }
        const src = loaded.get(turn.key);
        if ((src !== undefined && tilePaints(tile, src)) || performance.now() >= deadline) {
          turn.frame = undefined;
          close(turn, tile);
          return;
        }
        turn.frame = requestAnimationFrame(check);
      };
      turn.frame = requestAnimationFrame(check);
    };

    place.current = () => {
      const captured = [...turns.values()].filter((turn) => !turn.tile);
      const placed = new Map<HTMLElement, Turn>();
      for (const turn of captured) {
        const tile = findTurnTile(turn);
        // A pile with unchanged cards never turns; a pile turning whole turns once.
        if (!tile || placed.has(tile) || !tileMembers(tile).every((id) => turn.batch.has(id))) release(turn);
        else placed.set(tile, turn);
      }
      for (const [tile, turn] of placed) {
        // An attachment turns with its host, not a second time inside it.
        if ([...placed.keys()].some((host) => host !== tile && host.contains(tile))) release(turn);
        else {
          cover(turn, tile);
          waitForPicture(turn);
        }
      }
      unloadUnused();
    };

    const unsubscribeGame = useGameStore.subscribe((next, previous) => {
      if (next.gameSessionGeneration !== previous.gameSessionGeneration
        || next.rewindCount !== previous.rewindCount) {
        releaseAll();
        return;
      }
      const published = next.events !== previous.events && next.eventsPresented;
      // A second turn of a card still turning just shows the card. Found first:
      // the check below would end that turn and let a new one start.
      const again = new Set<ObjectId>();
      for (const event of published ? next.events : []) {
        if (event.type !== "Transformed" && event.type !== "TurnedFaceUp") continue;
        const turn = turns.get(event.data.object_id);
        if (!turn) continue;
        again.add(turn.id);
        release(turn);
      }
      if (next.gameState !== previous.gameState) {
        for (const turn of [...turns.values()]) {
          const object = next.gameState?.objects[turn.id];
          // A takeback can restore the old face before it reports the rewind.
          if (object?.zone !== "Battlefield" || (object.incarnation ?? 0) !== turn.incarnation
            || faceKey(object) !== turn.face) release(turn);
        }
      }
      if (!published || !previous.gameState || !next.gameState) return;
      const timing = turnTiming();
      if (!timing) return;
      const turning = turningObjects(previous.gameState, next.gameState, next.events);
      const batch = new Set(turning.map(({ id }) => id));
      for (const object of turning) {
        const tile = findTurnTile(object);
        // A tile another presentation has hidden has nothing to copy.
        if (again.has(object.id) || !tile || tile.classList.contains("invisible")) continue;
        const shown = next.gameState.objects[object.id];
        const request = tilePictureRequest(
          shown,
          usePreferencesStore.getState().battlefieldCardDisplay,
        );
        const key = JSON.stringify([object.id, request]);
        turns.set(object.id, {
          ...object, copy: copyTileFace(tile), key, face: faceKey(shown), timing, batch, tile: null, animations: [],
        });
        load({ key, request });
      }
    });

    // Start loading a transform's new face when its step starts. Only for a card
    // face up before and after: nothing hidden is requested ahead of the update.
    const unsubscribeSteps = useAnimationStore.subscribe((next, previous) => {
      if (next.activeStep === previous.activeStep || !next.activeStep || !turnTiming()) return;
      const before = useGameStore.getState().gameState;
      for (const { event } of next.activeStep.effects) {
        if (event.type !== "Transformed") continue;
        const id = event.data.object_id;
        const old = before?.objects[id];
        const now = next.animationNewState?.objects[id];
        if (old?.zone !== "Battlefield" || now?.zone !== "Battlefield" || !transformsInView(old, now)) continue;
        const probe = probeFor(id);
        if (probe) load(probe);
      }
    });

    const stopIfStill = () => {
      if (!turnTiming()) releaseAll();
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

  // Runs in the commit that repainted the tiles, before the browser shows it.
  useLayoutEffect(() => place.current(), [events]);

  return (
    <>
      {probes.map(({ key, request }) => (
        <TilePictureProbe
          key={key}
          request={request}
          onPicture={(src) => pictures.current.set(key, src)}
        />
      ))}
    </>
  );
}
