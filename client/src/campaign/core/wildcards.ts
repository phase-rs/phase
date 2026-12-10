import type { CardCatalog } from "./deck";
import { addCards } from "./inventory";
import { baseKey } from "./cardKey";
import { rarityTier } from "./rarity";
import type { CampaignSave } from "./types";

export type WildcardRefusal = "unknown-card" | "no-wildcard";
export type WildcardResult = { ok: true; save: CampaignSave } | { ok: false; reason: WildcardRefusal };

/**
 * Spends one Wildcard of the card's rarity to get one normal (never foil)
 * copy of it, from any edition. Basic lands are not in the catalog, so they
 * can never be bought.
 */
export function spendWildcard(save: CampaignSave, key: string, catalog: CardCatalog, now: string): WildcardResult {
  const card = catalog[baseKey(key)];
  if (!card) return { ok: false, reason: "unknown-card" };
  const tier = rarityTier(card.rarity);
  if (save.wildcards[tier] < 1) return { ok: false, reason: "no-wildcard" };
  return {
    ok: true,
    save: {
      ...save,
      wildcards: { ...save.wildcards, [tier]: save.wildcards[tier] - 1 },
      inventory: addCards(save.inventory, [{ key: card.key }]),
      updatedAt: now,
    },
  };
}
