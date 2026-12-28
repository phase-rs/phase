import type { TilePictureRequest } from "../../animation/cardTurn.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { DecodedCardImage } from "../card/DecodedCardImage.tsx";

/**
 * Warms the cache with the picture a board tile is about to ask for. Nothing
 * waits on it: the tile itself says when it has painted.
 */
export function TilePictureProbe({
  request,
  width,
  height,
}: {
  request: TilePictureRequest;
  /** The box the tile will paint in. */
  width: number;
  height: number;
}) {
  const { src, rungs, advanceFailedSource } = useCardImage(request.cardName, {
    ...request.options,
    ownerPrinting: request.options.ownerPrinting,
  });

  if (!src) return null;
  // Only the full-card tile offers two widths; its size is `small`.
  const responsive = request.options.size === "small" ? getCardImageSrcSetProps(src, rungs) : undefined;
  return (
    <span aria-hidden className="pointer-events-none invisible fixed left-0 top-0 h-px w-px overflow-hidden">
      <DecodedCardImage
        {...responsive}
        src={src}
        alt=""
        fallback={null}
        style={{ width, height, maxWidth: "none" }}
        onFailure={() => advanceFailedSource?.(src)}
      />
    </span>
  );
}
