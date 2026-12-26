/**
 * What a board tile's card says it paints. A turn and a meld landing wait for
 * the tile itself to carry the face they expect. A picture of another face
 * stays hidden until it has decoded, so the name tile under it shows meanwhile.
 */
import { useEffect, useLayoutEffect, useState, type SyntheticEvent } from "react";

import type { GameObject, GameState } from "../../adapter/types.ts";
import { skipsDrawMotion } from "../../animation/cardFlightTiming.ts";
import { faceKey } from "../../animation/cardTurn.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";
import { decodeCardImage, imageKey } from "./DecodedCardImage.tsx";

export interface TileFace {
  /** The permanent occurrence the tile stands for. */
  occurrence: string;
  /** The face it is asked to show; see `faceKey`. */
  face: string;
  /** The game session; what tiles showed in another one is forgotten. */
  session: number;
}

export function tileFaceOf(object: GameObject): TileFace {
  return {
    occurrence: `${object.id}:${object.incarnation ?? 0}`,
    face: faceKey(object),
    session: useGameStore.getState().gameSessionGeneration,
  };
}

/** The face and picture (`null` for text) each occurrence last showed, for one
 *  game session. Kept outside the components, since a tile is rebuilt when its
 *  card changes rows. */
const shown = new Map<string, { face: string; src: string | null }>();
let shownSession: number | undefined;
/** The board those permanents were last checked against. */
let checkedObjects: GameState["objects"] | undefined;

/** Drops the permanents that left, so tokens and blinks do not pile up. Once per
 *  board, however many of its tiles paint. */
function forgetDeparted(): void {
  const objects = useGameStore.getState().gameState?.objects;
  if (!objects || objects === checkedObjects) return;
  checkedObjects = objects;
  for (const occurrence of shown.keys()) {
    const [id, incarnation] = occurrence.split(":").map(Number);
    const object = objects[id];
    if (object?.zone !== "Battlefield" || (object.incarnation ?? 0) !== incarnation) shown.delete(occurrence);
  }
}

function remember({ session, occurrence, face }: TileFace, src: string | null): void {
  if (session !== shownSession) {
    shown.clear();
    shownSession = session;
    checkedObjects = undefined;
  }
  forgetDeparted();
  shown.set(occurrence, { face, src });
}

/** What the mounted picture has done since it was last asked for. */
interface Loaded {
  src: string | null;
  srcSet?: string;
  /** The candidate the image last loaded; see `imageKey`. */
  key?: string;
  decoded?: boolean;
  failed?: boolean;
}

/**
 * `tile` is undefined away from a board tile, where this does nothing.
 * `withoutPicture` says the tile shows a settled card back or text instead.
 *
 * `useCardImage` never hands a changed request the last one's URL, so a decoded
 * picture still asked for is the current face's, also where two faces share it.
 */
export function useTileFace(
  tile: TileFace | undefined,
  src: string | null,
  srcSet: string | undefined,
  withoutPicture: boolean,
  onDecodeFailure?: (src: string) => void,
) {
  const animated = usePreferencesStore((s) => tile !== undefined && s.animationSpeedMultiplier > 0);
  const [state, setState] = useState<Loaded>({ src, srcSet });
  // A changed picture has painted nothing yet, even one shown before.
  const changed = state.src !== src || state.srcSet !== srcSet;
  const loaded: Loaded = changed ? { src, srcSet } : state;

  // Reset on commit, not while rendering: a second pass here would run
  // `useCardImage` again, past the render where it hands back no URL, and keep
  // one image element for two faces with no load event between them.
  const onBoard = tile !== undefined;
  useLayoutEffect(() => {
    if (!onBoard) return;
    setState((previous) => (previous.src === src && previous.srcSet === srcSet ? previous : { src, srcSet }));
  }, [onBoard, src, srcSet]);

  const last = tile && tile.session === shownSession ? shown.get(tile.occurrence) : undefined;
  // Held back only when it is another face, so a new printing of one face never
  // blinks and a rebuilt tile shows its picture at once. Not under reduced
  // motion or at speed zero, where nothing turns.
  const hidePicture = loaded.failed === true || (last !== undefined && last.face !== tile?.face
    && last.src !== src && !loaded.decoded && animated && !skipsDrawMotion());

  const painted = tile && (withoutPicture || loaded.failed || loaded.decoded) ? tile.face : undefined;
  const session = tile?.session;
  const occurrence = tile?.occurrence;
  const picture = withoutPicture || loaded.failed ? null : src;
  useEffect(() => {
    if (session !== undefined && occurrence !== undefined && painted !== undefined) {
      remember({ session, occurrence, face: painted }, picture);
    }
  }, [session, occurrence, painted, picture]);

  const onLoad = tile && src
    ? (event: SyntheticEvent<HTMLImageElement>) => {
        const image = event.currentTarget;
        const { promise, key } = decodeCardImage(image);
        // Another candidate, or a retry, has painted nothing until it decodes.
        setState((previous) => (previous.key === key && previous.decoded ? previous : { src, srcSet, key }));
        void promise.then((decoded) => {
          // A replaced or removed picture rejects too, and reports nothing.
          if (!image.isConnected || imageKey(image) !== key) return;
          setState({ src, srcSet, key, decoded, failed: !decoded });
          if (!decoded) onDecodeFailure?.(src);
        });
      }
    : undefined;

  return {
    hidePicture,
    /** For the card's `data-painted-face`. */
    painted,
    onLoad,
  };
}
