import { SPOILS } from "../config/campaignConfig";
import type { EnemyDeck } from "./enemyDeck";
import { addCards } from "./inventory";
import { rarityTier } from "./rarity";
import { shuffle } from "./rng";
import type { CampaignSave, SpoilCard, WildcardRarity } from "./types";

const TIER_RANK: Readonly<Record<WildcardRarity, number>> = { common: 0, uncommon: 1, rare: 2, mythic: 3 };

/**
 * Up to {@link SPOILS.offered} different cards of the enemy deck, rarest first
 * (mythic, then rare...). Basic lands are not in `enemy.cards`, so they can
 * never be offered. Ties are broken by the seed.
 */
export function spoilOffer(enemy: EnemyDeck, seed: number): SpoilCard[] {
  const unique = [...new Map(enemy.cards.map((card) => [card.key, card])).values()];
  const shuffled = shuffle(seed, unique).value;
  // Array.prototype.sort is stable, so the shuffle order survives inside each rarity.
  return shuffled
    .sort((a, b) => TIER_RANK[rarityTier(b.rarity)] - TIER_RANK[rarityTier(a.rarity)])
    .slice(0, SPOILS.offered)
    .map(({ key, name, rarity }) => ({ key, name, rarity }));
}

export type SpoilRefusal = "no-offer" | "not-offered";
export type SpoilResult =
  | { ok: true; save: CampaignSave; key: string }
  | { ok: false; reason: SpoilRefusal };

/** Takes the chosen card of a pending offer (one normal copy) and discards the rest of the offer. */
export function claimSpoil(save: CampaignSave, matchId: string, key: string, now: string): SpoilResult {
  const offer = save.pendingSpoils.find((p) => p.matchId === matchId);
  if (!offer) return { ok: false, reason: "no-offer" };
  if (!offer.options.some((card) => card.key === key)) return { ok: false, reason: "not-offered" };
  return {
    ok: true,
    key,
    save: {
      ...save,
      inventory: addCards(save.inventory, [{ key }]),
      pendingSpoils: save.pendingSpoils.filter((p) => p.matchId !== matchId),
      updatedAt: now,
    },
  };
}
