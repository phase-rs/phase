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

function remember({ session, occurrence, face }: TileFace, src: string | null): void {
  if (session !== shownSession) {
    shown.clear();
    shownSession = session;
  }
  shown.set(occurrence, { face, src });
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
  const animated = usePreferencesStore((s) => s.animationSpeedMultiplier > 0);
  const [state, setState] = useState<Loaded>({ src });
  // A changed picture has painted nothing yet, even one shown before.
  if (state.src !== src) setState({ src });
  const loaded: Loaded = state.src === src ? state : { src };

  const last = tile && tile.session === shownSession ? shown.get(tile.occurrence) : undefined;
  // Reduced motion and speed zero keep the plain loading look.
  const holding = last !== undefined && animated && !skipsDrawMotion();
  // A rebuilt tile shows the picture it showed before at once, as before.
  const unseen = holding && loaded.painted === undefined && last?.src !== src;
  // Text under a picture still on its way; the picture itself is held back only
  // when it is another face, so a new printing of one face never blinks.
  const showText = loaded.failed === true || unseen;
  const hidePicture = loaded.failed === true || (unseen && last?.face !== tile?.face);

  const settled = tile && (withoutPicture || loaded.failed) ? tile : undefined;
  const session = settled?.session;
  const occurrence = settled?.occurrence;
  const face = settled?.face;
  useEffect(() => {
    if (session !== undefined && occurrence !== undefined && face !== undefined) {
      remember({ session, occurrence, face }, null);
    }
  }, [session, occurrence, face]);

  const onLoad = tile && src
    ? (event: SyntheticEvent<HTMLImageElement>) => {
        const image = event.currentTarget;
        const { promise, key } = decodeCardImage(image);
        void promise.then((decoded) => {
          // A replaced or removed picture rejects too, and reports nothing.
          if (!image.isConnected || imageKey(image) !== key) return;
          if (decoded) {
            remember(tile, src);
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
    showText,
    hidePicture,
    /** For the card's `data-painted-face`. */
    painted: settled?.face ?? (tile ? loaded.painted : undefined),
    onLoad,
  };
}
