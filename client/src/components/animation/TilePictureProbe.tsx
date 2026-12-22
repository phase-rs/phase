import { useEffect } from "react";

import type { TilePictureRequest } from "../../animation/cardTurn.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { DecodedCardImage } from "../card/DecodedCardImage.tsx";

/**
 * Loads and decodes the picture a board tile is about to ask for. Reports its
 * URL once it can be painted, or `null` when the tile will show text instead.
 */
export function TilePictureProbe({
  request,
  onPicture,
}: {
  request: TilePictureRequest;
  onPicture: (src: string | null) => void;
}) {
  const { src, isLoading, advanceFailedSource } = useCardImage(request.cardName, request.options);

  useEffect(() => {
    if (!src && !isLoading) onPicture(null);
  }, [src, isLoading, onPicture]);

  if (!src) return null;
  return (
    <span aria-hidden className="pointer-events-none invisible fixed left-0 top-0 h-px w-px overflow-hidden">
      <DecodedCardImage
        src={src}
        alt=""
        fallback={null}
        onReady={() => onPicture(src)}
        onFailure={() => advanceFailedSource?.(src)}
      />
    </span>
  );
}
