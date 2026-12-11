import { DECK_FORMAT_RULES, DEFAULT_DECK_FORMAT, ENEMY_DECK, type EnemyFormatRules } from "../config/campaignConfig";
import { generateBooster, type BoosterCard } from "./boosters";
import { baseKey } from "./cardKey";
import { emptyBasics, suggestBasics, type BasicLandName, type DeckFormat } from "./deck";
import { groupsOf } from "./editionGroups";
import type { LimitedSetPool, Rarity } from "./limitedPool";
import { rarityTier } from "./rarity";
import { pickOne, shuffle, type RngResult, type RngState } from "./rng";

/** The five colors, in WUBRG order. */
export type ColorLetter = "W" | "U" | "B" | "R" | "G";
const COLOR_ORDER: readonly ColorLetter[] = ["W", "U", "B", "R", "G"];
const COLOR_TO_BASIC: Readonly<Record<ColorLetter, BasicLandName>> = {
  W: "Plains",
  U: "Island",
  B: "Swamp",
  R: "Mountain",
  G: "Forest",
};

/** What the enemy builder needs to know about a card, looked up by name. */
export interface EnemyCardFacts {
  manaCost: string;
  typeLine: string;
  /** `null` for non-creatures and for `*` power. */
  power: number | null;
  toughness: number | null;
  keywords: readonly string[];
}

/** `null` when the card has no data; such cards never enter an enemy deck. */
export type EnemyFactsLookup = (cardName: string) => EnemyCardFacts | null;

export interface EnemyDeckCard {
  /** Printing key (`SET:number`, never foil). */
  key: string;
  name: string;
  rarity: Rarity;
}

export interface EnemyDeck {
  /** The edition of the deck; for Limited Expanded the editions of its group joined by `+`. */
  setCode: string;
  /** The two colors of the deck, in WUBRG order; the UI composes the display name from them. */
  colors: readonly [ColorLetter, ColorLetter];
  /** The spells (up to the format's `spells`). */
  cards: EnemyDeckCard[];
  /** Basic lands that complete the deck to the format's `deckSize` cards. */
  basics: Record<BasicLandName, number>;
}

/** Mana value of a cost string such as `{2}{W}{W}`; `X` counts as zero. */
export function manaValueOf(manaCost: string): number {
  let total = 0;
  for (const [, inner] of manaCost.matchAll(/\{([^}]+)\}/g)) {
    if (/^\d+$/.test(inner)) {
      total += Number(inner);
    } else if (/^[XYZ]$/.test(inner)) {
      continue;
    } else {
      const generic = inner.split("/").filter((part) => /^\d+$/.test(part)).map(Number);
      total += generic.length > 0 ? Math.max(...generic) : 1;
    }
  }
  return total;
}

function colorsOf(manaCost: string): Set<ColorLetter> {
  const found = new Set<ColorLetter>();
  for (const [, inner] of manaCost.matchAll(/\{([^}]+)\}/g)) {
    for (const part of inner.split("/")) {
      if ((COLOR_ORDER as readonly string[]).includes(part)) found.add(part as ColorLetter);
    }
  }
  return found;
}

const isCreature = (facts: EnemyCardFacts) => /\bCreature\b/.test(facts.typeLine);
const isLand = (facts: EnemyCardFacts) => /\bLand\b/.test(facts.typeLine);

/**
 * Our own card-quality score (the repository has no draft ranking): rarity,
 * creature stats per mana, evasive/strong keywords, minus a penalty for
 * expensive spells. Higher is better.
 */
export function scoreEnemyCard(rarity: Rarity, facts: EnemyCardFacts): number {
  const mv = manaValueOf(facts.manaCost);
  let score = ENEMY_DECK.rarityScore[rarityTier(rarity)];
  if (isCreature(facts) && facts.power !== null && facts.toughness !== null) {
    const perMana = (facts.power + facts.toughness) / Math.max(mv, 1);
    score += Math.min(perMana, ENEMY_DECK.statsPerManaCap) * ENEMY_DECK.statsPerManaWeight;
  }
  const wanted = ENEMY_DECK.keywords as readonly string[];
  score += facts.keywords.filter((keyword) => wanted.includes(keyword)).length * ENEMY_DECK.keywordBonus;
  score -= Math.max(0, mv - (ENEMY_DECK.expensiveFrom - 1)) * ENEMY_DECK.expensivePenalty;
  return score;
}

interface Candidate {
  card: BoosterCard;
  mv: number;
  colors: Set<ColorLetter>;
  creature: boolean;
  score: number;
}

function colorPairs(): Array<readonly [ColorLetter, ColorLetter]> {
  return COLOR_ORDER.flatMap((first, i) => COLOR_ORDER.slice(i + 1).map((second) => [first, second] as const));
}

/** Eligible cards of a pair, best first (the input order breaks ties, so it is already shuffled). */
function eligibleFor(pair: readonly ColorLetter[], candidates: readonly Candidate[]): Candidate[] {
  return candidates
    .filter((candidate) => [...candidate.colors].every((color) => pair.includes(color)))
    .sort((a, b) => b.score - a.score);
}

/** Picks the spells of one pair: creatures up to the target, then the rest, honoring the expensive cap. */
function composeSpells(eligible: readonly Candidate[], rules: EnemyFormatRules): Candidate[] {
  const chosen = new Set<Candidate>();
  let expensive = 0;
  const take = (list: readonly Candidate[], limit: number, honorCap: boolean) => {
    for (const candidate of list) {
      if (chosen.size >= limit) return;
      if (chosen.has(candidate)) continue;
      const costly = candidate.mv >= ENEMY_DECK.expensiveFrom;
      if (honorCap && costly && expensive >= rules.expensiveCap) continue;
      chosen.add(candidate);
      if (costly) expensive += 1;
    }
  };
  const creatures = eligible.filter((candidate) => candidate.creature);
  const others = eligible.filter((candidate) => !candidate.creature);
  take(creatures, rules.creatureTarget, true);
  take(others, rules.spells, true);
  take(creatures, rules.spells, true);
  take(eligible, rules.spells, false);
  return eligible.filter((candidate) => chosen.has(candidate));
}

/** Basic lands that bring `spells` spells up to the deck size, split by the colored mana the spells use. */
function basicsFor(
  spells: readonly Candidate[],
  facts: ReadonlyMap<string, EnemyCardFacts>,
  colors: readonly ColorLetter[],
  rules: EnemyFormatRules,
): Record<BasicLandName, number> {
  const need = rules.deckSize - spells.length;
  const grouped = new Map<string, { manaCost: string; isLand: boolean; copies: number }>();
  for (const { card } of spells) {
    const entry = grouped.get(card.name);
    if (entry) entry.copies += 1;
    else grouped.set(card.name, { manaCost: facts.get(card.name)?.manaCost ?? "", isLand: false, copies: 1 });
  }
  const basics = suggestBasics([...grouped.values()], rules.deckSize);
  const names = Object.keys(basics) as BasicLandName[];
  const have = names.reduce((total, name) => total + basics[name], 0);
  const missing = need - have;
  if (missing <= 0) return basics;
  if (have === 0) {
    // Colorless spells: split evenly between the two colors of the deck.
    const [first, second] = colors.map((color) => COLOR_TO_BASIC[color]);
    const half = Math.floor(missing / 2);
    const result = emptyBasics();
    result[first] = missing - half;
    result[second] = half;
    return result;
  }
  const largest = names.reduce((best, name) => (basics[name] > basics[best] ? name : best));
  return { ...basics, [largest]: basics[largest] + missing };
}

/**
 * Builds the enemy's sealed deck from the editions of one pool (reference spec, section 11): opens
 * the format's number of normal boosters (round-robin over `pools`, so a group of editions is
 * shared out evenly), keeps the two-color pair whose best spells score highest, composes its
 * spells (about 15 creatures per 23, few expensive ones) and completes the deck with basic lands.
 * Deterministic: the same state and pools always give the same deck.
 */
export function buildEnemyDeck(
  state: RngState,
  pools: readonly LimitedSetPool[],
  lookup: EnemyFactsLookup,
  format: DeckFormat = DEFAULT_DECK_FORMAT,
): RngResult<EnemyDeck> {
  const rules = ENEMY_DECK.formats[format];
  let current = state;
  const opened: BoosterCard[] = [];
  for (let n = 0; n < rules.boosters; n += 1) {
    const booster = generateBooster(current, pools[n % pools.length]);
    current = booster.state;
    opened.push(...booster.value);
  }

  const basicNames = new Set(pools.flatMap((pool) => pool.basic_lands));
  const facts = new Map<string, EnemyCardFacts>();
  const candidates: Candidate[] = [];
  for (const card of opened) {
    if (basicNames.has(card.name)) continue;
    const found = lookup(card.name);
    if (!found || isLand(found)) continue;
    facts.set(card.name, found);
    candidates.push({
      card,
      mv: manaValueOf(found.manaCost),
      colors: colorsOf(found.manaCost),
      creature: isCreature(found),
      score: scoreEnemyCard(card.rarity, found),
    });
  }

  // Shuffle first so equal scores do not always resolve in collation order.
  const shuffled = shuffle(current, candidates);
  current = shuffled.state;

  let best: { pair: readonly [ColorLetter, ColorLetter]; eligible: Candidate[]; value: number } | null = null;
  for (const pair of colorPairs()) {
    const eligible = eligibleFor(pair, shuffled.value);
    const value = eligible.slice(0, rules.spells).reduce((total, candidate) => total + candidate.score, 0);
    if (best === null || value > best.value) best = { pair, eligible, value };
  }
  // `colorPairs()` is never empty, so `best` is set.
  const chosen = best as NonNullable<typeof best>;
  const spells = composeSpells(chosen.eligible, rules);

  return {
    value: {
      setCode: pools.map((pool) => pool.code).join("+"),
      colors: chosen.pair,
      cards: spells.map(({ card }) => ({ key: baseKey(card.key), name: card.name, rarity: card.rarity })),
      basics: basicsFor(spells, facts, chosen.pair, rules),
    },
    state: current,
  };
}

/**
 * Draws the enemy for a match: picks an edition (Limited) or a group of editions (Limited Expanded)
 * at random from `editionCodes` and builds its sealed deck; one whose cards are mostly unknown to
 * `lookup` (fewer spells than the format's `minSpells`) is skipped and the next draw is tried.
 * `null` when nothing yields a playable deck.
 */
export function drawEnemyDeck(
  seed: number,
  editionCodes: readonly string[],
  pools: Readonly<Record<string, LimitedSetPool>>,
  lookup: EnemyFactsLookup,
  format: DeckFormat = DEFAULT_DECK_FORMAT,
  attempts = 8,
): EnemyDeck | null {
  const usable = editionCodes.filter((code) => pools[code]);
  const choices: (readonly string[])[] =
    DECK_FORMAT_RULES[format].scope === "group" ? groupsOf(usable).map((group) => group.editions) : usable.map((code) => [code]);
  let state: RngState = seed;
  for (let n = 0; n < Math.min(attempts, choices.length * 2); n += 1) {
    const pick = pickOne(state, choices);
    state = pick.state;
    const built = buildEnemyDeck(state, pick.value.map((code) => pools[code]), lookup, format);
    state = built.state;
    if (built.value.cards.length >= ENEMY_DECK.formats[format].minSpells) return built.value;
  }
  return null;
}
