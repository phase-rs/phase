import {
  DAILY_SHOP_FOIL_CHANCE,
  DAILY_SHOP_RARITY_WEIGHTS,
  DAILY_SHOP_SIZE,
  FOIL_PRICE_MULTIPLIER,
  SHOP_PRICES,
  WILDCARD_RARITIES,
} from "../config/campaignConfig";
import { foilKey } from "./cardKey";
import type { CardCatalog, CatalogCard } from "./deck";
import { addCards } from "./inventory";
import { rarityTier } from "./rarity";
import { chance, createRng, hashSeed, nextInt, pickOne, type RngState } from "./rng";
import type { CampaignSave, ShopState, WildcardRarity } from "./types";

export interface ShopOffer {
  /** Position in the day's list; purchases are tracked by it. */
  index: number;
  /** Printing key (never the foil suffix). */
  key: string;
  name: string;
  setCode: string;
  tier: WildcardRarity;
  foil: boolean;
  price: number;
}

function pickTier(state: RngState, available: ReadonlySet<WildcardRarity>): { value: WildcardRarity; state: RngState } {
  const tiers = WILDCARD_RARITIES.filter((t) => available.has(t));
  const total = tiers.reduce((sum, t) => sum + DAILY_SHOP_RARITY_WEIGHTS[t], 0);
  const roll = nextInt(state, 0, total - 1);
  let cumulative = 0;
  for (const tier of tiers) {
    cumulative += DAILY_SHOP_RARITY_WEIGHTS[tier];
    if (roll.value < cumulative) return { value: tier, state: roll.state };
  }
  return { value: tiers[0], state: roll.state };
}

/**
 * The day's offers. Derived only from the save's seed, the local day and the
 * catalog, so every visit that day sees the same ten cards (no re-roll).
 */
export function dailyOffers(saveSeed: number, day: string, catalog: CardCatalog): ShopOffer[] {
  const byTier = new Map<WildcardRarity, CatalogCard[]>();
  for (const card of Object.values(catalog).sort((a, b) => a.key.localeCompare(b.key))) {
    const tier = rarityTier(card.rarity);
    byTier.set(tier, [...(byTier.get(tier) ?? []), card]);
  }
  const available = new Set(byTier.keys());
  if (available.size === 0) return [];

  let state = createRng(hashSeed(`${saveSeed}:shop:${day}`));
  const offers: ShopOffer[] = [];
  const used = new Set<string>();
  const cardCount = Object.keys(catalog).length;
  while (offers.length < Math.min(DAILY_SHOP_SIZE, cardCount)) {
    const tierDraw = pickTier(state, available);
    const cardDraw = pickOne(tierDraw.state, byTier.get(tierDraw.value)!);
    const foilDraw = chance(cardDraw.state, DAILY_SHOP_FOIL_CHANCE);
    state = foilDraw.state;
    if (used.has(cardDraw.value.key)) continue; // no card twice in one day
    used.add(cardDraw.value.key);
    const foil = foilDraw.value;
    offers.push({
      index: offers.length,
      key: cardDraw.value.key,
      name: cardDraw.value.name,
      setCode: cardDraw.value.setCode,
      tier: tierDraw.value,
      foil,
      price: SHOP_PRICES.dailyCard[tierDraw.value] * (foil ? FOIL_PRICE_MULTIPLIER : 1),
    });
  }
  return offers;
}

/** Purchases made on `day` (none if the saved ones belong to another day). */
export function shopForDay(shop: ShopState, day: string): ShopState {
  return shop.day === day ? shop : { day, purchased: [] };
}

export type DailyBuyRefusal = "no-such-offer" | "already-bought" | "insufficient-gold";
export type DailyBuyResult = { ok: true; save: CampaignSave } | { ok: false; reason: DailyBuyRefusal };

export function buyDailyOffer(
  save: CampaignSave,
  day: string,
  index: number,
  catalog: CardCatalog,
  now: string,
): DailyBuyResult {
  const offer = dailyOffers(save.seed, day, catalog)[index];
  if (!offer) return { ok: false, reason: "no-such-offer" };
  const shop = shopForDay(save.shop, day);
  if (shop.purchased.includes(index)) return { ok: false, reason: "already-bought" };
  if (save.gold < offer.price) return { ok: false, reason: "insufficient-gold" };
  const key = offer.foil ? foilKey(offer.key) : offer.key;
  return {
    ok: true,
    save: {
      ...save,
      gold: save.gold - offer.price,
      inventory: addCards(save.inventory, [{ key }]),
      shop: { day, purchased: [...shop.purchased, index] },
      updatedAt: now,
    },
  };
}
