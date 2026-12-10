import { cardKey } from "./cardKey";
import type { LimitedCardPrint, LimitedSetPool } from "./limitedPool";

/** A card the campaign can hand out and ask the player to complete. */
export interface EligibleCard {
  key: string;
  name: string;
  setCode: string;
  collectorNumber: string;
  rarity: LimitedCardPrint["rarity"];
}

export interface EligibilityOptions {
  /**
   * Whether the engine can play this card (it exists in `card-data.json` with
   * interpreted text). Omit to skip the check, e.g. before card data loads.
   */
  isPlayable?: (cardName: string) => boolean;
}

/**
 * Eligible cards of one edition: no basic lands, counted once per
 * (edition, collector number), and — when `isPlayable` is given — only cards
 * the engine can play. Alternate-art frames are not filtered here yet; that
 * needs the printings catalog (see docs/CAMPANHA_PLANO.md, section 6).
 */
export function eligibleCards(
  pool: LimitedSetPool,
  { isPlayable }: EligibilityOptions = {},
): EligibleCard[] {
  const basics = new Set(pool.basic_lands.map((name) => name.toLowerCase()));
  const seen = new Set<string>();
  const out: EligibleCard[] = [];
  for (const print of pool.prints) {
    if (basics.has(print.name.toLowerCase())) continue;
    if (isPlayable && !isPlayable(print.name)) continue;
    const key = cardKey(print.set_code, print.collector_number);
    if (seen.has(key)) continue;
    seen.add(key);
    out.push({
      key,
      name: print.name,
      setCode: print.set_code,
      collectorNumber: print.collector_number,
      rarity: print.rarity,
    });
  }
  return out;
}

export interface CompletionProgress {
  owned: number;
  total: number;
  /** Cards of the edition the player does not own yet. */
  missing: EligibleCard[];
}

/** How much of an edition the inventory covers; foil copies count as owning the card. */
export function editionCompletion(
  eligible: readonly EligibleCard[],
  inventory: Readonly<Record<string, number>>,
): CompletionProgress {
  const missing = eligible.filter(
    (card) => (inventory[card.key] ?? 0) + (inventory[`${card.key}:foil`] ?? 0) === 0,
  );
  return { owned: eligible.length - missing.length, total: eligible.length, missing };
}
