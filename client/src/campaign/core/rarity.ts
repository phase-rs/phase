import type { Rarity, WildcardRarity } from "./types";

/**
 * The Wildcard/recycling tier of a printing's rarity. `special` and `bonus`
 * are treated as rare (reference spec, section 6).
 */
export function rarityTier(rarity: Rarity): WildcardRarity {
  switch (rarity) {
    case "common":
    case "uncommon":
    case "rare":
    case "mythic":
      return rarity;
    case "special":
    case "bonus":
      return "rare";
  }
}

const ORDER: readonly WildcardRarity[] = ["common", "uncommon", "rare", "mythic"];

/** Next tier up (common → uncommon → rare → mythic); `null` for mythic. */
export function nextTier(tier: WildcardRarity): WildcardRarity | null {
  return ORDER[ORDER.indexOf(tier) + 1] ?? null;
}
