import {
  BASIC_LAND_NAMES,
  COPY_LIMIT_DEFAULT,
  COPY_LIMIT_EXCEPTIONS,
  DECK_FORMAT_RULES,
  DEFAULT_DECK_FORMAT,
  LAND_COUNT_BY_DECK_SIZE,
  LAND_RATIO_OTHER_SIZES,
  MAX_DECK_NAME_LENGTH,
  SIDEBOARD_MAX_SIZE,
} from "../config/campaignConfig";
import { baseKey, foilKey } from "./cardKey";
import { groupIdOf } from "./editionGroups";
import type { Inventory } from "./inventory";
import type { Rarity } from "./limitedPool";

export type BasicLandName = (typeof BASIC_LAND_NAMES)[number];
export type DeckZone = "main" | "side";
export type DeckFormat = keyof typeof DECK_FORMAT_RULES;

/** A campaign deck. Card maps use printing keys (`SET:number`), never foil keys. */
export interface CampaignDeck {
  id: string;
  name: string;
  /** Rules the deck is built under; decide size and edition limits. */
  format: DeckFormat;
  main: Readonly<Record<string, number>>;
  side: Readonly<Record<string, number>>;
  /** Free basic lands added to the main deck; not part of the collection. */
  basics: Readonly<Record<BasicLandName, number>>;
}

/** What the deck rules need to know about a printing. */
export interface CatalogCard {
  key: string;
  setCode: string;
  name: string;
  rarity: Rarity;
}
export type CardCatalog = Readonly<Record<string, CatalogCard>>;

export function emptyBasics(): Record<BasicLandName, number> {
  return { Plains: 0, Island: 0, Swamp: 0, Mountain: 0, Forest: 0 };
}

export function createDeck(id: string, rawName: string, format: DeckFormat = DEFAULT_DECK_FORMAT): CampaignDeck | null {
  const name = rawName.trim().replace(/\s+/g, " ").slice(0, MAX_DECK_NAME_LENGTH);
  return name ? { id, name, format, main: {}, side: {}, basics: emptyBasics() } : null;
}

/** Most copies of a card (by name) a deck may hold. */
export function copyLimitFor(cardName: string): number {
  return COPY_LIMIT_EXCEPTIONS[cardName] ?? COPY_LIMIT_DEFAULT;
}

/** Editions of the non-basic cards already in the deck (main + sideboard). */
export function deckEditions(deck: CampaignDeck, catalog: CardCatalog): Set<string> {
  const editions = new Set<string>();
  for (const key of [...Object.keys(deck.main), ...Object.keys(deck.side)]) {
    const card = catalog[key];
    if (card) editions.add(card.setCode);
  }
  return editions;
}

/**
 * The editions of a deck's cards, folded to what its format compares: the edition itself for
 * Limited, the edition's group for Limited Expanded. A legal deck has at most one entry.
 */
export function deckScopes(deck: CampaignDeck, catalog: CardCatalog): Set<string> {
  const group = DECK_FORMAT_RULES[deck.format].scope === "group";
  return new Set([...deckEditions(deck, catalog)].map((setCode) => (group ? groupIdOf(setCode) : setCode)));
}

/** Copies of a printing the player owns, foil and non-foil together. */
export function ownedCopies(inventory: Inventory, key: string): number {
  const base = baseKey(key);
  return (inventory[base] ?? 0) + (inventory[foilKey(base)] ?? 0);
}

const sum = (cards: Readonly<Record<string, number>>) => Object.values(cards).reduce((t, n) => t + n, 0);

export function basicsCount(deck: CampaignDeck): number {
  return Object.values(deck.basics).reduce((t, n) => t + n, 0);
}
/** Cards in the main deck, basic lands included. */
export function mainSize(deck: CampaignDeck): number {
  return sum(deck.main) + basicsCount(deck);
}
export function sideSize(deck: CampaignDeck): number {
  return sum(deck.side);
}

/** Copies of one card name already used in main + sideboard, across printings. */
function copiesByName(deck: CampaignDeck, catalog: CardCatalog, name: string): number {
  let total = 0;
  for (const zone of [deck.main, deck.side]) {
    for (const [key, count] of Object.entries(zone)) if (catalog[key]?.name === name) total += count;
  }
  return total;
}

export type AddRefusal = "unknown-card" | "not-owned" | "copy-limit" | "sideboard-full" | "other-edition" | "other-group";
export type AddResult = { ok: true; deck: CampaignDeck } | { ok: false; reason: AddRefusal };

/** Adds one copy of a printing, refusing anything the deck rules or the collection do not allow. */
export function addCard(
  deck: CampaignDeck,
  zone: DeckZone,
  key: string,
  inventory: Inventory,
  catalog: CardCatalog,
): AddResult {
  const card = catalog[key];
  if (!card) return { ok: false, reason: "unknown-card" };
  const used = (deck.main[key] ?? 0) + (deck.side[key] ?? 0);
  if (used >= ownedCopies(inventory, key)) return { ok: false, reason: "not-owned" };
  if (copiesByName(deck, catalog, card.name) >= copyLimitFor(card.name)) return { ok: false, reason: "copy-limit" };
  // Limited: every card comes from one edition; Limited Expanded: from one group of editions. Both
  // are the one the deck started with.
  const scopes = deckScopes(deck, catalog);
  const cardScope = DECK_FORMAT_RULES[deck.format].scope === "group" ? groupIdOf(card.setCode) : card.setCode;
  if (scopes.size > 0 && !scopes.has(cardScope)) {
    return { ok: false, reason: DECK_FORMAT_RULES[deck.format].scope === "group" ? "other-group" : "other-edition" };
  }
  if (zone === "side" && sideSize(deck) >= SIDEBOARD_MAX_SIZE) return { ok: false, reason: "sideboard-full" };
  return { ok: true, deck: { ...deck, [zone]: { ...deck[zone], [key]: (deck[zone][key] ?? 0) + 1 } } };
}

/** Removes one copy; returns the deck unchanged when there is none to remove. */
export function removeCard(deck: CampaignDeck, zone: DeckZone, key: string): CampaignDeck {
  const count = deck[zone][key] ?? 0;
  if (count === 0) return deck;
  const next = { ...deck[zone] };
  if (count === 1) delete next[key];
  else next[key] = count - 1;
  return { ...deck, [zone]: next };
}

/** Moves one copy between main and sideboard (copy limits are unaffected: same card, same deck). */
export function moveCard(deck: CampaignDeck, from: DeckZone, to: DeckZone, key: string): CampaignDeck {
  if ((deck[from][key] ?? 0) === 0) return deck;
  if (to === "side" && sideSize(deck) >= SIDEBOARD_MAX_SIZE) return deck;
  const removed = removeCard(deck, from, key);
  return { ...removed, [to]: { ...removed[to], [key]: (removed[to][key] ?? 0) + 1 } };
}

export function setBasics(deck: CampaignDeck, basics: Readonly<Record<BasicLandName, number>>): CampaignDeck {
  return { ...deck, basics: { ...basics } };
}

export type DeckIssue =
  | { kind: "unknown-card"; key: string }
  | { kind: "not-owned"; key: string; owned: number; used: number }
  | { kind: "copy-limit"; name: string; copies: number }
  | { kind: "sideboard-too-big"; size: number }
  | { kind: "wrong-size"; size: number; expected: number }
  | { kind: "mixed-editions"; editions: string[] };

/** Everything that stops this deck from being played with this collection. Empty = playable. */
export function deckIssues(deck: CampaignDeck, inventory: Inventory, catalog: CardCatalog): DeckIssue[] {
  const issues: DeckIssue[] = [];
  const keys = new Set([...Object.keys(deck.main), ...Object.keys(deck.side)]);
  const names = new Map<string, number>();
  for (const key of keys) {
    const card = catalog[key];
    const used = (deck.main[key] ?? 0) + (deck.side[key] ?? 0);
    if (!card) {
      issues.push({ kind: "unknown-card", key });
      continue;
    }
    const owned = ownedCopies(inventory, key);
    if (used > owned) issues.push({ kind: "not-owned", key, owned, used });
    names.set(card.name, (names.get(card.name) ?? 0) + used);
  }
  for (const [name, copies] of names) if (copies > copyLimitFor(name)) issues.push({ kind: "copy-limit", name, copies });
  const rules = DECK_FORMAT_RULES[deck.format];
  if (deckScopes(deck, catalog).size > 1) issues.push({ kind: "mixed-editions", editions: [...deckEditions(deck, catalog)].sort() });
  if (sideSize(deck) > SIDEBOARD_MAX_SIZE) issues.push({ kind: "sideboard-too-big", size: sideSize(deck) });
  if (mainSize(deck) !== rules.deckSize) issues.push({ kind: "wrong-size", size: mainSize(deck), expected: rules.deckSize });
  return issues;
}

// --- Suggest lands -------------------------------------------------------

/** Facts about a main-deck card needed to suggest lands. */
export interface DeckCardFacts {
  manaCost: string;
  isLand: boolean;
}

const COLOR_TO_BASIC: Readonly<Record<string, BasicLandName>> = {
  W: "Plains",
  U: "Island",
  B: "Swamp",
  R: "Mountain",
  G: "Forest",
};

/**
 * How many of the five colors the spells of a deck use (0 when a spell's facts are unknown, so a
 * guess never counts a deck as one- or two-colored). Lands are ignored, basics included.
 */
export function deckColorCount(
  deck: CampaignDeck,
  catalog: CardCatalog,
  facts: (cardName: string) => DeckCardFacts | null,
): number {
  const costs: string[] = [];
  for (const key of Object.keys(deck.main)) {
    const card = catalog[key];
    const found = card ? facts(card.name) : null;
    if (!found) return 0;
    if (!found.isLand) costs.push(found.manaCost);
  }
  return Object.values(colorWeights(costs)).filter((weight) => weight > 0).length;
}

/** Colored-mana weight per basic land type; a hybrid symbol splits its weight among its colors. */
export function colorWeights(manaCosts: readonly string[]): Record<BasicLandName, number> {
  const weights = emptyBasics();
  for (const cost of manaCosts) {
    for (const [, inner] of cost.matchAll(/\{([^}]+)\}/g)) {
      const colors = inner.split("/").filter((part) => part in COLOR_TO_BASIC);
      for (const color of colors) weights[COLOR_TO_BASIC[color]] += 1 / colors.length;
    }
  }
  return weights;
}

/** Lands to aim for in a deck of this size: 17 of 40, 24 of 60, otherwise 40%. */
export function suggestedLandCount(deckSize: number): number {
  return LAND_COUNT_BY_DECK_SIZE[deckSize] ?? Math.round(deckSize * LAND_RATIO_OTHER_SIZES);
}

/**
 * Basic lands to reach {@link suggestedLandCount} lands in total (non-basic
 * lands already in the deck count toward it), split across colors in
 * proportion to colored mana symbols (largest remainder) with at least one
 * basic of every color the spells use. A colorless deck gets no basics.
 */
export function suggestBasics(
  cards: readonly (DeckCardFacts & { copies: number })[],
  deckSize: number = DECK_FORMAT_RULES[DEFAULT_DECK_FORMAT].deckSize,
): Record<BasicLandName, number> {
  const costs = cards.flatMap(({ manaCost, isLand, copies }) => (isLand ? [] : Array<string>(copies).fill(manaCost)));
  const lands = cards.reduce((t, c) => t + (c.isLand ? c.copies : 0), 0);
  const total = Math.max(0, suggestedLandCount(deckSize) - lands);
  const weights = colorWeights(costs);
  const weightSum = BASIC_LAND_NAMES.reduce((t, n) => t + weights[n], 0);
  const result = emptyBasics();
  if (weightSum === 0 || total === 0) return result;

  const shares = BASIC_LAND_NAMES.map((name) => ({ name, exact: (weights[name] / weightSum) * total }));
  let assigned = 0;
  for (const share of shares) {
    result[share.name] = Math.floor(share.exact);
    assigned += result[share.name];
  }
  // Largest remainder; ties resolve in WUBRG order because the sort is stable.
  const byRemainder = [...shares].sort((a, b) => (b.exact % 1) - (a.exact % 1));
  for (const share of byRemainder.slice(0, total - assigned)) result[share.name] += 1;

  // At least one basic of each color the deck uses, taken from the largest pile.
  for (const { name } of shares) {
    if (weights[name] === 0 || result[name] > 0) continue;
    const donor = BASIC_LAND_NAMES.reduce((best, n) => (result[n] > result[best] ? n : best));
    if (result[donor] > 1) {
      result[donor] -= 1;
      result[name] += 1;
    }
  }
  return result;
}
