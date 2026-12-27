import { useEffect, useState } from "react";

import type { CardPrinting } from "../adapter/types.ts";
import { loadScryfallData, resolveOracleIdSync } from "../services/scryfall.ts";
import { useEffectiveOffline } from "../stores/connectivityStore.ts";

/** The `useCardImage` options that show an opened copy in its own printing. */
export interface OpenedPrintingLookup {
  oracleId: string;
  openedPrinting: CardPrinting;
}

/**
 * Pins a card's art to the printing that was opened, ahead of the player's art
 * preferences. The single source of these options, so a drafted card and its
 * zoom resolve the same image. Undefined for a card with no opened printing,
 * and until the name catalog that identifies the card has loaded.
 */
export function useOpenedPrinting(
  cardName: string | null,
  printing: CardPrinting | undefined,
): OpenedPrintingLookup | undefined {
  const oracleId = printing && cardName ? resolveOracleIdSync(cardName) : null;
  const offline = useEffectiveOffline();
  const needsCatalog = !offline && printing !== undefined && cardName !== null && oracleId === null;
  const [, setCatalogReady] = useState(false);
  useEffect(() => {
    if (!needsCatalog) return;
    let mounted = true;
    void loadScryfallData().then((catalog) => {
      if (mounted && catalog) setCatalogReady(true);
    });
    return () => { mounted = false; };
  }, [needsCatalog]);

  return printing && oracleId ? { oracleId, openedPrinting: printing } : undefined;
}
