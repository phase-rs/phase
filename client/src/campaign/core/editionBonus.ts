import { EDITION_COMPLETE_REWARD } from "../config/campaignConfig";
import type { CardCatalog } from "./deck";
import { ownedCopies } from "./deck";
import { grantBoosters } from "./sealed";
import type { CampaignSave } from "./types";

/** Whether the inventory holds at least one copy (normal or foil) of every card of the edition. */
export function isEditionComplete(save: CampaignSave, catalog: CardCatalog, setCode: string): boolean {
  const cards = Object.values(catalog).filter((c) => c.setCode === setCode);
  return cards.length > 0 && cards.every((c) => ownedCopies(save.inventory, c.key) > 0);
}

/**
 * Pays the completion reward for each of `touched` editions that is now
 * complete and not yet claimed (once per edition): gold plus normal boosters
 * of that edition. Call it after anything that adds cards.
 */
export function claimEditionBonuses(
  save: CampaignSave,
  catalog: CardCatalog,
  touched: readonly string[],
  now: string,
): { save: CampaignSave; claimed: string[] } {
  let next = save;
  const claimed: string[] = [];
  for (const setCode of new Set(touched)) {
    if (next.claimedEditions.includes(setCode) || !isEditionComplete(next, catalog, setCode)) continue;
    next = grantBoosters(
      { ...next, gold: next.gold + EDITION_COMPLETE_REWARD.gold, claimedEditions: [...next.claimedEditions, setCode], updatedAt: now },
      Array<string>(EDITION_COMPLETE_REWARD.boosters).fill(setCode),
    );
    claimed.push(setCode);
  }
  return { save: next, claimed };
}
