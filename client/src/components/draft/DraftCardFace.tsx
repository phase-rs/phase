import { useEffect, useState } from "react";

import type { CardPrinting } from "../../adapter/types";
import { useCardImage, type SourcePrinting } from "../../hooks/useCardImage";
import { loadScryfallData, resolveAlternateCardFaceSync, resolveOracleIdSync } from "../../services/scryfall";
import { useEffectiveOffline } from "../../stores/connectivityStore";

export function useDraftCardFace(
  cardName: string,
  sourcePrinting: SourcePrinting | undefined,
  printing?: CardPrinting,
) {
  const oracleId = printing ? resolveOracleIdSync(cardName) : null;
  const offline = useEffectiveOffline();
  const needsCatalog = !offline && printing !== undefined && oracleId === null;
  const [, setCatalogReady] = useState(false);
  useEffect(() => {
    if (!needsCatalog) return;
    let mounted = true;
    void loadScryfallData().then((catalog) => {
      if (mounted && catalog) setCatalogReady(true);
    });
    return () => { mounted = false; };
  }, [needsCatalog]);

  const alternateFace = resolveAlternateCardFaceSync(cardName);
  const [showAlternate, setShowAlternate] = useState(false);
  useEffect(() => setShowAlternate(false), [cardName]);
  const activeAlternate = showAlternate && alternateFace !== null && alternateFace !== undefined;
  const image = useCardImage(cardName, {
    size: "normal",
    faceIndex: activeAlternate ? alternateFace.faceIndex : 0,
    sourcePrinting,
    ...(printing && oracleId ? {
      oracleId,
      faceName: activeAlternate ? alternateFace.name : undefined,
      openedPrinting: printing,
    } : {}),
  });

  return {
    ...image,
    displayName: activeAlternate ? alternateFace.name : cardName,
    hasAlternateFace: alternateFace !== null && alternateFace !== undefined,
    toggleFace: () => setShowAlternate((current) => !current),
  };
}
