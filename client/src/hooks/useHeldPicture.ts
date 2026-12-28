import { type SyntheticEvent, useCallback, useState } from "react";
import type { ObjectId } from "../adapter/types.ts";
import { cardImageReady } from "../components/card/cardImageDecode.ts";
import { useAnimationStore } from "../stores/animationStore.ts";
import { useGameStore } from "../stores/gameStore.ts";
import { gameSessionKey, heldPictureFor } from "../stores/pileLossStore.ts";

/**
 * The picture a pile was showing when its front card left. The tile that takes
 * the front card's place mounts a new `<img>`, which paints nothing until it
 * has decoded; the held picture covers it until then. Read once, at mount: a
 * tile that is already on screen has its own picture. It belongs to the game
 * and the commit it was taken in, so an undo, a new game or an abandoned
 * snapshot drops it at once.
 */
export function useHeldPicture(objectId: ObjectId | undefined) {
  const [held, setHeld] = useState(() => {
    const entry = objectId === undefined ? undefined : heldPictureFor(objectId);
    return entry?.picture ? { ...entry, objectId } : null;
  });
  const sameGame = useGameStore((s) => held !== null && gameSessionKey(s) === held.session);
  const abandoned = useAnimationStore((s) => held !== null && s.abandonedSnapshotSeq >= held.snapshotSeq);
  const drop = useCallback(() => setHeld(null), []);
  const onLoad = useCallback((event: SyntheticEvent<HTMLImageElement>) => {
    const image = event.currentTarget;
    const { src, currentSrc } = image;
    void cardImageReady(image).then((ready) => {
      // Another source has taken over meanwhile, and loads on its own.
      if (!ready && (!image.isConnected || image.src !== src || image.currentSrc !== currentSrc)) return;
      // Also where it can't be decoded: no error event comes then, and the tile tries the next source.
      setHeld(null);
    });
  }, []);
  const picture = held && held.objectId === objectId && sameGame && !abandoned ? held.picture : null;
  return { picture, onLoad: picture ? onLoad : undefined, drop };
}
