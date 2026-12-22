/**
 * What a board tile's card says it paints. A turn and a meld landing wait for
 * the tile itself to carry the face they expect, and a tile that has shown a
 * face shows text, never a dark box, while a later one loads.
 */
import { useEffect, useState, type SyntheticEvent } from "react";

import type { GameObject } from "../../adapter/types.ts";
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
}

export function tileFaceOf(object: GameObject): TileFace {
  return { occurrence: `${object.id}:${object.incarnation ?? 0}`, face: faceKey(object) };
}

/** The picture each occurrence last showed (`null` for text), for one game
 *  session. Kept outside the components, since a tile is rebuilt when its card
 *  changes rows. */
const shown = new Map<string, string | null>();
let shownSession: number | undefined;

function remember(session: number, occurrence: string, src: string | null): void {
  if (session !== shownSession) {
    shown.clear();
    shownSession = session;
  }
  shown.set(occurrence, src);
}

interface Loaded {
  src: string | null;
  /** The face whose picture decoded. */
  painted?: string;
  failed?: boolean;
}

/**
 * `tile` is undefined away from a board tile, where this does nothing.
 * `withoutPicture` says the tile shows a settled card back or text instead.
 */
export function useTileFace(
  tile: TileFace | undefined,
  src: string | null,
  withoutPicture: boolean,
  onDecodeFailure?: (src: string) => void,
) {
  const session = useGameStore((s) => s.gameSessionGeneration);
  const animated = usePreferencesStore((s) => s.animationSpeedMultiplier > 0);
  const [state, setState] = useState<Loaded>({ src });
  // A changed picture has painted nothing yet, even one shown before.
  if (state.src !== src) setState({ src });
  const loaded: Loaded = state.src === src ? state : { src };

  const last = tile && session === shownSession ? shown.get(tile.occurrence) : undefined;
  // Reduced motion and speed zero keep the plain loading look.
  const holding = last !== undefined && animated && !skipsDrawMotion();
  // A rebuilt tile shows the picture it showed before at once, as before.
  const hidePicture = loaded.failed === true
    || (holding && loaded.painted === undefined && last !== src);

  const settledFace = tile && (withoutPicture || loaded.failed) ? tile.face : undefined;
  const occurrence = tile?.occurrence;
  useEffect(() => {
    if (occurrence !== undefined && settledFace !== undefined) remember(session, occurrence, null);
  }, [session, occurrence, settledFace]);

  const onLoad = tile && src
    ? (event: SyntheticEvent<HTMLImageElement>) => {
        const image = event.currentTarget;
        const { promise, key } = decodeCardImage(image);
        void promise.then((decoded) => {
          // A replaced or removed picture rejects too, and reports nothing.
          if (!image.isConnected || imageKey(image) !== key) return;
          if (decoded) {
            remember(session, tile.occurrence, src);
            setState({ src, painted: tile.face });
          } else {
            setState({ src, failed: true });
            onDecodeFailure?.(src);
          }
        });
      }
    : undefined;

  return {
    /** Keep the frame and text up instead of the loading box. */
    holding,
    hidePicture,
    /** For the card's `data-painted-face`. */
    painted: settledFace ?? (tile ? loaded.painted : undefined),
    onLoad,
  };
}
