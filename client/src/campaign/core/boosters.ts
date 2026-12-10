import { cardKey, foilKey } from "./cardKey";
import type {
  LimitedSetPool,
  PackVariant,
  Rarity,
  SheetCard,
  SheetDefinition,
  WeightedSheetChoice,
} from "./limitedPool";
import { nextInt, type RngResult, type RngState } from "./rng";

/** One card drawn from a booster. */
export interface BoosterCard {
  name: string;
  setCode: string;
  collectorNumber: string;
  rarity: Rarity;
  foil: boolean;
  /** Inventory key: printing key, with the foil suffix when `foil`. */
  key: string;
}

/**
 * Weighted index in [0, total). Mirrors `weighted_select` in
 * crates/draft-core/src/pack_generator.rs.
 */
function weightedSelect(
  state: RngState,
  total: number,
  weights: readonly number[],
): RngResult<number> {
  if (total <= 0) return { value: 0, state };
  const roll = nextInt(state, 0, total - 1);
  let cumulative = 0;
  for (let i = 0; i < weights.length; i += 1) {
    cumulative += weights[i];
    if (roll.value < cumulative) return { value: i, state: roll.state };
  }
  return { value: 0, state: roll.state };
}

/** Distinct weighted draw without replacement, optionally skipping printings. */
function weightedSelectDistinct(
  state: RngState,
  sheet: SheetDefinition,
  count: number,
  exclude: ReadonlySet<string> = new Set(),
): RngResult<number[]> {
  const pool = sheet.cards
    .map((card, index) => ({ index, weight: card.weight, key: cardKey(card.set_code, card.collector_number) }))
    .filter((entry) => !exclude.has(entry.key));
  const take = Math.min(count, pool.length);
  let total = pool.reduce((sum, entry) => sum + entry.weight, 0);
  const picked: number[] = [];
  let current = state;
  for (let n = 0; n < take; n += 1) {
    const draw = weightedSelect(current, total, pool.map((entry) => entry.weight));
    current = draw.state;
    const [chosen] = pool.splice(draw.value, 1);
    total -= chosen.weight;
    picked.push(chosen.index);
  }
  return { value: picked, state: current };
}

/**
 * Cards drawn from a sheet using the collation MTGJSON declares for it: fixed
 * sheets emit every weighted position, duplicate-permitting sheets draw each
 * slot independently, all others draw distinct printings.
 */
function selectSheetCards(
  state: RngState,
  sheet: SheetDefinition,
  count: number,
): RngResult<number[]> {
  if (sheet.fixed) {
    const all = sheet.cards.flatMap((card, index) => Array<number>(card.weight).fill(index));
    return { value: all, state };
  }
  if (sheet.allow_duplicates) {
    const weights = sheet.cards.map((card) => card.weight);
    const picks: number[] = [];
    let current = state;
    for (let n = 0; n < count; n += 1) {
      const draw = weightedSelect(current, sheet.total_weight, weights);
      current = draw.state;
      picks.push(draw.value);
    }
    return { value: picks, state: current };
  }
  return weightedSelectDistinct(state, sheet, count);
}

function resolveSheetName(
  state: RngState,
  choices: readonly WeightedSheetChoice[],
): RngResult<string> {
  if (choices.length === 1) return { value: choices[0].sheet, state };
  const total = choices.reduce((sum, choice) => sum + choice.weight, 0);
  const draw = weightedSelect(state, total, choices.map((choice) => choice.weight));
  return { value: choices[draw.value].sheet, state: draw.state };
}

/** Largest non-foil, non-empty sheet of a variant; the last of equal size wins. */
function backfillSheet(pool: LimitedSetPool, variant: PackVariant): SheetDefinition | null {
  let best: SheetDefinition | null = null;
  for (const slot of variant.contents) {
    for (const choice of slot.choices) {
      const sheet = pool.sheets[choice.sheet];
      if (!sheet || sheet.foil || sheet.cards.length === 0) continue;
      if (best === null || sheet.cards.length >= best.cards.length) best = sheet;
    }
  }
  return best;
}

function toBoosterCard(card: SheetCard, sheet: SheetDefinition): BoosterCard {
  const key = cardKey(card.set_code, card.collector_number);
  return {
    name: card.name,
    setCode: card.set_code,
    collectorNumber: card.collector_number,
    rarity: card.rarity,
    foil: sheet.foil,
    key: sheet.foil ? foilKey(key) : key,
  };
}

/**
 * Opens one booster of `pool`, following the same collation as the draft
 * engine (`PackGenerator::generate_pack`): weighted pack variant, weighted
 * sheet per slot, then a top-up from the largest regular sheet when a slot's
 * sheet resolved short, so every booster has its declared size.
 */
export function generateBooster(state: RngState, pool: LimitedSetPool): RngResult<BoosterCard[]> {
  if (pool.pack_variants.length === 0) {
    throw new RangeError(`generateBooster: set ${pool.code} has no pack variants`);
  }
  const variantDraw = weightedSelect(
    state,
    pool.pack_variants_total_weight,
    pool.pack_variants.map((variant) => variant.weight),
  );
  let current = variantDraw.state;
  const variant = pool.pack_variants[variantDraw.value];
  const target = variant.contents.reduce((sum, slot) => sum + slot.count, 0);

  const picks: Array<{ card: SheetCard; sheet: SheetDefinition }> = [];
  for (const slot of variant.contents) {
    const named = resolveSheetName(current, slot.choices);
    current = named.state;
    const sheet = pool.sheets[named.value];
    if (!sheet) continue;
    const drawn = selectSheetCards(current, sheet, slot.count);
    current = drawn.state;
    for (const index of drawn.value) picks.push({ card: sheet.cards[index], sheet });
  }

  if (picks.length < target) {
    const sheet = backfillSheet(pool, variant);
    if (sheet) {
      const used = new Set(picks.map(({ card }) => cardKey(card.set_code, card.collector_number)));
      const extra = weightedSelectDistinct(current, sheet, target - picks.length, used);
      current = extra.state;
      for (const index of extra.value) picks.push({ card: sheet.cards[index], sheet });
    }
  }

  return { value: picks.map(({ card, sheet }) => toBoosterCard(card, sheet)), state: current };
}
