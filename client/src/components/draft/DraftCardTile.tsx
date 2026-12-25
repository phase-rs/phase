import type { SourcePrinting } from "../../hooks/useCardImage";
import type { CardPrinting } from "../../adapter/types";
import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { useDraftCardFace } from "./DraftCardFace";

/** One card's art at its container's width, or its name until the art is there. */
export function DraftCardTile({ name, sourcePrinting, printing }: {
  name: string;
  sourcePrinting?: SourcePrinting;
  /** The exact opened printing, when the copy records one. */
  printing?: CardPrinting;
}) {
  const { src, isLoading, rungs, advanceFailedSource, ownerFace } = useDraftCardFace(name, sourcePrinting, printing);
  return isLoading || !src ? (
    <div className="flex aspect-[488/680] animate-pulse items-center justify-center bg-white/5 px-2 text-center text-xs text-white/40">
      {name}
    </div>
  ) : (
    <CardFoilImage
      key={src}
      ownerFace={ownerFace}
      src={src}
      {...getCardImageSrcSetProps(src, rungs)}
      alt={name}
      draggable={false}
      onError={() => advanceFailedSource?.(src)}
      className="aspect-[488/680] w-full object-cover"
    />
  );
}
