/**
 * TypeScript mirror of `LimitedSetPool` (crates/draft-core/src/set_pool.rs) as
 * serialized into `draft-pools.json` (a `Record<setCode, LimitedSetPool>`).
 * Only the fields the campaign reads are declared; extra fields are ignored.
 */

export type Rarity = "common" | "uncommon" | "rare" | "mythic" | "special" | "bonus";

export interface WeightedSheetChoice {
  sheet: string;
  weight: number;
}

export interface PackSlot {
  slot: string;
  count: number;
  choices: WeightedSheetChoice[];
}

export interface SheetCard {
  name: string;
  set_code: string;
  collector_number: string;
  rarity: Rarity;
  weight: number;
}

export interface SheetDefinition {
  cards: SheetCard[];
  total_weight: number;
  allow_duplicates?: boolean;
  fixed?: boolean;
  foil: boolean;
}

export interface PackVariant {
  contents: PackSlot[];
  weight: number;
}

export interface LimitedCardPrint {
  name: string;
  set_code: string;
  collector_number: string;
  rarity: Rarity;
  booster_eligible: boolean;
}

export interface LimitedSetPool {
  code: string;
  name: string;
  release_date?: string | null;
  pack_variants: PackVariant[];
  pack_variants_total_weight: number;
  sheets: Record<string, SheetDefinition>;
  prints: LimitedCardPrint[];
  basic_lands: string[];
}
