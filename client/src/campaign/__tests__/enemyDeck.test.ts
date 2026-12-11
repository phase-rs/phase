import { describe, expect, it } from "vitest";

import { ENEMY_DECK } from "../config/campaignConfig";
import { buildEnemyDeck, manaValueOf, type EnemyCardFacts, type EnemyFactsLookup } from "../core/enemyDeck";
import type { LimitedSetPool, Rarity, SheetCard } from "../core/limitedPool";

const creature = (manaCost: string, power = 2, toughness = 2, keywords: string[] = []): EnemyCardFacts => ({
  manaCost,
  typeLine: "Creature — Beast",
  power,
  toughness,
  keywords,
});
const spell = (manaCost: string): EnemyCardFacts => ({
  manaCost,
  typeLine: "Instant",
  power: null,
  toughness: null,
  keywords: [],
});

const COSTS = ["{W}", "{U}", "{B}", "{R}", "{G}"];

/** Big synthetic edition: 60 commons, 40 uncommons, 12 rares, 4 mythics spread over the five colors. */
function bigPool(): { pool: LimitedSetPool; facts: Map<string, EnemyCardFacts> } {
  const facts = new Map<string, EnemyCardFacts>();
  const make = (prefix: string, count: number, rarity: Rarity, start: number): SheetCard[] =>
    Array.from({ length: count }, (_, i) => {
      const name = `${prefix}${i}`;
      const color = COSTS[i % 5];
      const cost = `{${1 + (i % 4)}}${color}`;
      facts.set(name, i % 3 === 0 ? spell(cost) : creature(cost, 2 + (i % 3), 2 + (i % 2)));
      return { name, set_code: "BIG", collector_number: String(start + i), rarity, weight: 1 };
    });
  const commons = make("C", 60, "common", 1);
  const uncommons = make("U", 40, "uncommon", 100);
  const rares = [...make("R", 12, "rare", 200), ...make("M", 4, "mythic", 300)];
  const sheet = (cards: SheetCard[]) => ({ cards, total_weight: cards.length, foil: false });
  const pool: LimitedSetPool = {
    code: "BIG",
    name: "Big Set",
    pack_variants: [
      {
        weight: 1,
        contents: [
          { slot: "c", count: 10, choices: [{ sheet: "common", weight: 1 }] },
          { slot: "u", count: 3, choices: [{ sheet: "uncommon", weight: 1 }] },
          { slot: "r", count: 1, choices: [{ sheet: "rare", weight: 1 }] },
        ],
      },
    ],
    pack_variants_total_weight: 1,
    sheets: { common: sheet(commons), uncommon: sheet(uncommons), rare: sheet(rares) },
    prints: [],
    basic_lands: ["Plains", "Island", "Swamp", "Mountain", "Forest"],
  };
  return { pool, facts };
}

const lookupOf = (facts: Map<string, EnemyCardFacts>): EnemyFactsLookup => (name) => facts.get(name) ?? null;

describe("manaValueOf", () => {
  it("sums generic and colored symbols; X counts as zero", () => {
    expect(manaValueOf("{2}{W}{W}")).toBe(4);
    expect(manaValueOf("{X}{R}")).toBe(1);
    expect(manaValueOf("")).toBe(0);
    expect(manaValueOf("{W/U}{B}")).toBe(2);
  });
});

describe("buildEnemyDeck", () => {
  it("is deterministic for the same seed and edition", () => {
    const { pool, facts } = bigPool();
    const a = buildEnemyDeck(12345, pool, lookupOf(facts));
    const b = buildEnemyDeck(12345, pool, lookupOf(facts));
    expect(b.value).toEqual(a.value);
    expect(b.state).toBe(a.state);
    const c = buildEnemyDeck(54321, pool, lookupOf(facts));
    expect(c.value.cards.map((x) => x.key)).not.toEqual(a.value.cards.map((x) => x.key));
  });

  it("builds 23 spells + basics up to 40 cards, in two colors", () => {
    const { pool, facts } = bigPool();
    const { value: deck } = buildEnemyDeck(7, pool, lookupOf(facts));
    expect(deck.cards).toHaveLength(ENEMY_DECK.spells);
    const basics = Object.values(deck.basics).reduce((t, n) => t + n, 0);
    expect(deck.cards.length + basics).toBe(ENEMY_DECK.deckSize);
    expect(deck.colors).toHaveLength(2);
    expect(deck.colors[0]).not.toBe(deck.colors[1]);
    for (const card of deck.cards) {
      const symbols = [...(facts.get(card.name)?.manaCost.matchAll(/[WUBRG]/g) ?? [])].map((m) => m[0]);
      for (const s of symbols) expect(deck.colors).toContain(s);
    }
    for (const [name, count] of Object.entries(deck.basics)) {
      if (count > 0) expect(deck.colors.map((c) => ({ W: "Plains", U: "Island", B: "Swamp", R: "Mountain", G: "Forest" })[c])).toContain(name);
    }
  });

  it("aims for about 15 creatures and respects the expensive-spell cap", () => {
    const { pool, facts } = bigPool();
    const { value: deck } = buildEnemyDeck(99, pool, lookupOf(facts));
    const creatures = deck.cards.filter((c) => facts.get(c.name)?.typeLine.includes("Creature")).length;
    expect(creatures).toBeGreaterThanOrEqual(ENEMY_DECK.creatureTarget - 3);
    expect(creatures).toBeLessThanOrEqual(ENEMY_DECK.spells);
    const expensive = deck.cards.filter((c) => manaValueOf(facts.get(c.name)?.manaCost ?? "") >= ENEMY_DECK.expensiveFrom);
    expect(expensive.length).toBeLessThanOrEqual(ENEMY_DECK.expensiveCap);
  });

  it("ignores cards without facts and never uses lands as spells", () => {
    const { pool, facts } = bigPool();
    facts.set("C0", { manaCost: "", typeLine: "Land", power: null, toughness: null, keywords: [] });
    facts.delete("C1");
    const { value: deck } = buildEnemyDeck(3, pool, lookupOf(facts));
    expect(deck.cards.map((c) => c.name)).not.toContain("C0");
    expect(deck.cards.map((c) => c.name)).not.toContain("C1");
  });

  it("fills a tiny edition with basics so the deck still has 40 cards", () => {
    const { pool, facts } = bigPool();
    const keep = new Set(["C0", "C1", "C2", "C3", "C4"]);
    for (const sheet of Object.values(pool.sheets)) sheet.cards = sheet.cards.filter((c) => keep.has(c.name));
    for (const sheet of Object.values(pool.sheets)) sheet.total_weight = sheet.cards.length;
    for (const key of [...facts.keys()]) if (!keep.has(key)) facts.delete(key);
    const { value: deck } = buildEnemyDeck(11, pool, lookupOf(facts));
    const basics = Object.values(deck.basics).reduce((t, n) => t + n, 0);
    expect(deck.cards.length).toBeLessThan(ENEMY_DECK.spells);
    expect(deck.cards.length + basics).toBe(ENEMY_DECK.deckSize);
  });

  it("lets colorless cards fit any color pair", () => {
    const { pool, facts } = bigPool();
    for (const [name, f] of facts) facts.set(name, { ...f, manaCost: "{3}" });
    const { value: deck } = buildEnemyDeck(5, pool, lookupOf(facts));
    expect(deck.cards.length).toBeGreaterThan(0);
    expect(deck.colors).toHaveLength(2);
  });
});

describe("drawEnemyDeck", () => {
  it("is deterministic per seed and returns a full deck from a known edition", async () => {
    const { drawEnemyDeck } = await import("../core/enemyDeck");
    const { pool, facts } = bigPool();
    const a = drawEnemyDeck(42, ["BIG"], { BIG: pool }, lookupOf(facts));
    const b = drawEnemyDeck(42, ["BIG"], { BIG: pool }, lookupOf(facts));
    expect(a).not.toBeNull();
    expect(b).toEqual(a);
    expect(a?.setCode).toBe("BIG");
  });

  it("returns null when no edition has enough known cards", async () => {
    const { drawEnemyDeck } = await import("../core/enemyDeck");
    const { pool } = bigPool();
    expect(drawEnemyDeck(1, ["BIG"], { BIG: pool }, () => null)).toBeNull();
    expect(drawEnemyDeck(1, ["NOPE"], { BIG: pool }, () => null)).toBeNull();
  });
});
