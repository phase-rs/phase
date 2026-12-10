import {
  GOD_PACK,
  GOD_PACK_ONE_IN,
  GOD_PACK_PITY_LIMIT,
  WILDCARD_BOOSTER_CHANCE,
  WILDCARD_BOOSTER_RARITY_WEIGHTS,
  WILDCARD_RARITIES,
} from "../config/campaignConfig";
import { generateBooster, type BoosterCard } from "./boosters";
import { cardKey, foilKey } from "./cardKey";
import { addCards } from "./inventory";
import type { LimitedCardPrint, LimitedSetPool } from "./limitedPool";
import { rarityTier } from "./rarity";
import { chance, createRng, nextInt, pickOne, shuffle, type RngResult, type RngState } from "./rng";
import type { CampaignSave, WildcardRarity } from "./types";

function toBoosterCard(print: LimitedCardPrint, foil: boolean): BoosterCard {
  const key = cardKey(print.set_code, print.collector_number);
  return {
    name: print.name,
    setCode: print.set_code,
    collectorNumber: print.collector_number,
    rarity: print.rarity,
    foil,
    key: foil ? foilKey(key) : key,
  };
}

/**
 * A god pack: only rares and mythics, some of them foil. Distinct printings
 * where the edition has enough of them.
 */
export function generateGodPack(state: RngState, pool: LimitedSetPool): RngResult<BoosterCard[]> {
  const seen = new Set<string>();
  const rares: LimitedCardPrint[] = [];
  const mythics: LimitedCardPrint[] = [];
  for (const print of pool.prints) {
    const key = cardKey(print.set_code, print.collector_number);
    const tier = rarityTier(print.rarity);
    if (seen.has(key) || (tier !== "rare" && tier !== "mythic")) continue;
    seen.add(key);
    (tier === "mythic" ? mythics : rares).push(print);
  }
  if (rares.length + mythics.length === 0) {
    throw new RangeError(`generateGodPack: set ${pool.code} has no rares or mythics`);
  }

  let current = state;
  const picks: LimitedCardPrint[] = [];
  const size = Math.min(GOD_PACK.size, rares.length + mythics.length);
  for (let n = 0; n < size; n += 1) {
    const wantMythic = chance(current, GOD_PACK.mythicChance);
    current = wantMythic.state;
    const source = (wantMythic.value && mythics.length > 0) || rares.length === 0 ? mythics : rares;
    const drawn = pickOne(current, source);
    current = drawn.state;
    source.splice(source.indexOf(drawn.value), 1);
    picks.push(drawn.value);
  }
  const order = shuffle(current, picks.map((_, i) => i));
  const foilSlots = new Set(order.value.slice(0, GOD_PACK.foilCount));
  return { value: picks.map((print, i) => toBoosterCard(print, foilSlots.has(i))), state: order.state };
}

function pickWildcardRarity(state: RngState): RngResult<WildcardRarity> {
  const total = WILDCARD_RARITIES.reduce((t, r) => t + WILDCARD_BOOSTER_RARITY_WEIGHTS[r], 0);
  const roll = nextInt(state, 0, total - 1);
  let cumulative = 0;
  for (const rarity of WILDCARD_RARITIES) {
    cumulative += WILDCARD_BOOSTER_RARITY_WEIGHTS[rarity];
    if (roll.value < cumulative) return { value: rarity, state: roll.state };
  }
  return { value: "common", state: roll.state };
}

export interface SealedOpening {
  save: CampaignSave;
  cards: BoosterCard[];
  godPack: boolean;
  /** Rarity of the Wildcard found in the booster, if any. */
  wildcard: WildcardRarity | null;
}

/**
 * Opens one closed booster. Everything is decided by the booster's own seed
 * (and the pity counter), so reloading the save never changes the result.
 * Returns `null` for an unknown booster id.
 */
export function openSealedBooster(
  save: CampaignSave,
  pool: LimitedSetPool,
  boosterId: string,
  now: string,
): SealedOpening | null {
  const sealed = save.sealedBoosters.find((b) => b.id === boosterId);
  if (!sealed) return null;
  if (sealed.setCode.toUpperCase() !== pool.code.toUpperCase()) {
    throw new RangeError(`openSealedBooster: booster is from ${sealed.setCode}, pool is ${pool.code}`);
  }

  // The kit never holds a god pack and stays out of the pity count.
  const godRoll = chance(createRng(sealed.seed), 1 / GOD_PACK_ONE_IN);
  const godPack = !sealed.kit && (save.godPackPity >= GOD_PACK_PITY_LIMIT || godRoll.value);
  const wildcardRoll = chance(godRoll.state, WILDCARD_BOOSTER_CHANCE);
  const wildcardRarity = pickWildcardRarity(wildcardRoll.state);
  const cards = godPack ? generateGodPack(wildcardRarity.state, pool) : generateBooster(wildcardRarity.state, pool);
  const wildcard = wildcardRoll.value ? wildcardRarity.value : null;

  const wildcards = wildcard ? { ...save.wildcards, [wildcard]: save.wildcards[wildcard] + 1 } : save.wildcards;
  const godPackPity = sealed.kit ? save.godPackPity : godPack ? 0 : save.godPackPity + 1;
  return {
    save: {
      ...save,
      inventory: addCards(save.inventory, cards.value),
      sealedBoosters: save.sealedBoosters.filter((b) => b.id !== boosterId),
      wildcards,
      godPackPity,
      counters: { ...save.counters, boostersOpened: save.counters.boostersOpened + 1 },
      updatedAt: now,
    },
    cards: cards.value,
    godPack,
    wildcard,
  };
}
