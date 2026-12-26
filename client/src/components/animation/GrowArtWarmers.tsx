import { useEffect } from "react";
import { useShallow } from "zustand/react/shallow";

import { growCandidateOracleId, useGrowWarmEnabled } from "../../animation/growEligibility.ts";
import { useCardImage } from "../../hooks/useCardImage.ts";
import { cardImageLookup } from "../../services/cardImageLookup.ts";
import { useGameStore } from "../../stores/gameStore.ts";

/** Fetches the tile's art for one card, resolved as `ArtCropCard` resolves it. */
function ArtWarmer({ objectId }: { objectId: number }) {
  const obj = useGameStore((s) => s.gameState?.objects[objectId]);
  const lookup = obj ? cardImageLookup(obj) : null;
  const { src } = useCardImage(lookup?.name ?? "", {
    size: "art_crop",
    faceIndex: lookup?.faceIndex,
    oracleId: lookup?.oracleId,
    faceName: lookup?.faceName,
    ownerPrinting: lookup?.ownerPrinting,
  });
  useEffect(() => {
    if (src) new Image().src = src;
  }, [src]);
  return null;
}

/** A card can grow into its tile only if the tile's art is there by the time it
 *  flies, so warm the art for eligible visible cards in hand or on the stack. */
export function GrowArtWarmers() {
  const enabled = useGrowWarmEnabled();
  const ids = useGameStore(useShallow((s) => Object.values(s.gameState?.objects ?? {})
    .filter((obj) => (obj.zone === "Hand" || obj.zone === "Stack")
      && obj.display_visible_to_viewer === true && growCandidateOracleId(obj) !== null)
    .map((obj) => obj.id)));
  if (!enabled) return null;
  return ids.map((id) => <ArtWarmer key={id} objectId={id} />);
}
