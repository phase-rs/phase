import { useCallback, useEffect, useState } from "react";

import type { DraftCardInstance } from "../../adapter/draft-adapter";
import type { CardPrinting } from "../../adapter/types";
import { useCardImage, type SourcePrinting } from "../../hooks/useCardImage";
import { useOpenedPrinting } from "../../hooks/useOpenedPrinting";
import { resolveAlternateCardFaceSync } from "../../services/scryfall";
import type { CardHoverInfo } from "../card/CardPreview";

/** The hover-preview identity of a drafted card, pinned to its printing and to
 *  the other face when that is the side shown. */
export const draftCardHoverInfo = (card: DraftCardInstance, otherFaceName?: string): CardHoverInfo => ({
  name: card.name,
  sourcePrinting: { setCode: card.set_code, collectorNumber: card.collector_number },
  printing: card.printing,
  ...(otherFaceName !== undefined && { backFaceName: otherFaceName, showsOtherFace: true }),
});

export function useDraftCardFace(
  cardName: string,
  sourcePrinting: SourcePrinting | undefined,
  printing?: CardPrinting,
) {
  const opened = useOpenedPrinting(cardName, printing);
  const alternateFace = resolveAlternateCardFaceSync(cardName);
  const [showAlternate, setShowAlternate] = useState(false);
  useEffect(() => setShowAlternate(false), [cardName]);
  const toggleFace = useCallback(() => setShowAlternate((current) => !current), []);
  const activeAlternate = showAlternate && alternateFace !== null && alternateFace !== undefined;
  const image = useCardImage(cardName, {
    size: "normal",
    faceIndex: activeAlternate ? alternateFace.faceIndex : 0,
    sourcePrinting,
    ...(opened && { ...opened, faceName: activeAlternate ? alternateFace.name : undefined }),
  });

  return {
    ...image,
    otherFaceName: activeAlternate ? alternateFace.name : undefined,
    displayName: activeAlternate ? alternateFace.name : cardName,
    hasAlternateFace: alternateFace !== null && alternateFace !== undefined,
    toggleFace,
  };
}
