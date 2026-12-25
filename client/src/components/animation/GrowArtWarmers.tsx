import { useEffect } from "react";
import { useShallow } from "zustand/react/shallow";

import { useCardImage } from "../../hooks/useCardImage.ts";
import { cardImageLookup } from "../../services/cardImageLookup.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";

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
 *  flies, so the art of every card the viewer sees in a hand or on the stack is
 *  fetched ahead. */
export function GrowArtWarmers() {
  const artCrop = usePreferencesStore((s) => s.battlefieldCardDisplay === "art_crop");
  const ids = useGameStore(useShallow((s) => Object.values(s.gameState?.objects ?? {})
    .filter((obj) => (obj.zone === "Hand" || obj.zone === "Stack")
      && obj.display_visible_to_viewer === true && obj.display_source !== "Token")
    .map((obj) => obj.id)));
  if (!artCrop) return null;
  return ids.map((id) => <ArtWarmer key={id} objectId={id} />);
}
