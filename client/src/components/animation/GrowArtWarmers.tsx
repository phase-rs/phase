import { useEffect, useSyncExternalStore } from "react";
import { useShallow } from "zustand/react/shallow";

import { growCandidateOracleId, growVerdict, sameCardPicture, useGrowWarmEnabled } from "../../animation/growEligibility.ts";
import { matchSourcePrinting, selectedPrinting } from "../../services/artSelection.ts";
import { cardImageLookup } from "../../services/cardImageLookup.ts";
import { buildLocalSearchCard, residentOraclePrintings, resolvePrintingImageUrl, subscribeArtCatalogReadiness } from "../../services/scryfall.ts";
import { getEffectiveOffline } from "../../stores/connectivityStore.ts";
import { useGameStore } from "../../stores/gameStore.ts";
import { usePreferencesStore } from "../../stores/preferencesStore.ts";

/** Warm the predicted tile art using only catalogs already in memory. */
function ArtWarmer({ objectId }: { objectId: number }) {
  const obj = useGameStore((s) => s.gameState?.objects[objectId]);
  const { artChain, artOverrides, showOwnerPrintings } = usePreferencesStore(useShallow((s) => ({
    artChain: s.artChain, artOverrides: s.artOverrides, showOwnerPrintings: s.showOwnerPrintings,
  })));
  const src = useSyncExternalStore(subscribeArtCatalogReadiness, () => {
    const oracleId = growCandidateOracleId(obj);
    if (!obj || !oracleId) return null;
    const list = residentOraclePrintings(oracleId);
    if (!list?.length) return null;
    const lookup = cardImageLookup(obj);
    const owner = showOwnerPrintings ? lookup.ownerPrinting : null;
    const printing = owner
      ? matchSourcePrinting(list, { setCode: owner.set_code, collectorNumber: owner.collector_number })
      : selectedPrinting(oracleId, list, artChain, artOverrides);
    if (owner && !printing) return null;
    const urls = printing ? {
      normal: resolvePrintingImageUrl(printing, 0, "normal", oracleId),
      art_crop: resolvePrintingImageUrl(printing, 0, "art_crop", oracleId),
    } : buildLocalSearchCard({
      oracleId, name: lookup.name, cmc: 0, colorIdentity: [], legalities: {},
    }).image_uris;
    return urls?.normal && urls.art_crop && sameCardPicture(urls.normal, urls.art_crop)
      && growVerdict(objectId, urls.normal) === "grow" ? urls.art_crop : null;
  });
  useEffect(() => {
    if (src && !getEffectiveOffline()) new Image().src = src;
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
