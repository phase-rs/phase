import type { DraftCardInstance } from "../../adapter/draft-adapter";
import { CardFoilImage } from "../animation/cardVfx/CardFoilOverlay";
import { getCardImageSrcSetProps } from "../card/cardImageSrcSet.ts";
import { useDraftCardFace } from "./DraftCardFace";

/** A card copy whose art can be shown in a draft tile (physical or virtual). */
export type DraftCardTileCard = Pick<DraftCardInstance, "name">
  & Partial<Pick<DraftCardInstance, "set_code" | "collector_number" | "printing">>;

/** One card's art at its container's width, or its name until the art is there. */
export function DraftCardTile({ card }: { card: DraftCardTileCard }) {
  const sourcePrinting = card.set_code !== undefined && card.collector_number !== undefined
    ? { setCode: card.set_code, collectorNumber: card.collector_number }
    : undefined;
  const { src, isLoading, rungs, advanceFailedSource, ownerFace } = useDraftCardFace(
    card.name,
    sourcePrinting,
    card.printing,
  );
  return isLoading || !src ? (
    <div className="flex aspect-[488/680] animate-pulse items-center justify-center bg-white/5 px-2 text-center text-xs text-white/40">
      {card.name}
    </div>
  ) : (
    <CardFoilImage
      key={src}
      ownerFace={ownerFace}
      src={src}
      {...getCardImageSrcSetProps(src, rungs)}
      alt={card.name}
      draggable={false}
      onError={() => advanceFailedSource?.(src)}
      className="aspect-[488/680] w-full object-cover"
    />
  );
}
