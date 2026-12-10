import { describe, expect, it } from "vitest";

import { SIDEBOARD_MAX_SIZE } from "../config/campaignConfig";
import {
  addCard,
  basicsCount,
  colorWeights,
  createDeck,
  deckIssues,
  mainSize,
  moveCard,
  ownedCopies,
  removeCard,
  setBasics,
  suggestBasics,
  suggestedLandCount,
  copyLimitFor,
  type CardCatalog,
} from "../core/deck";

const catalog: CardCatalog = {
  "A:1": { key: "A:1", setCode: "A", name: "Bear", rarity: "common" },
  "A:3": { key: "A:3", setCode: "A", name: "Bear", rarity: "common" }, // same card, another printing, same edition
  "A:2": { key: "A:2", setCode: "A", name: "Wolf", rarity: "uncommon" },
  "B:7": { key: "B:7", setCode: "B", name: "Bear", rarity: "common" }, // another edition
  "A:9": { key: "A:9", setCode: "A", name: "Relentless Rats", rarity: "common" },
  "A:10": { key: "A:10", setCode: "A", name: "Seven Dwarves", rarity: "common" },
};
const empty = () => createDeck("d1", "Deck")!;

describe("deck editing", () => {
  it("rejects blank names and trims/collapses the rest", () => {
    expect(createDeck("x", "   ")).toBeNull();
    expect(createDeck("x", "  Mono   Rojo ")?.name).toBe("Mono Rojo");
  });

  it("counts foil and non-foil copies as owned", () => {
    expect(ownedCopies({ "A:1": 1, "A:1:foil": 2 }, "A:1")).toBe(3);
    expect(ownedCopies({}, "A:1")).toBe(0);
  });

  it("only adds cards that are owned, up to the owned amount", () => {
    const inv = { "A:2": 1 };
    const first = addCard(empty(), "main", "A:2", inv, catalog);
    expect(first.ok).toBe(true);
    if (!first.ok) return;
    expect(addCard(first.deck, "main", "A:2", inv, catalog)).toEqual({ ok: false, reason: "not-owned" });
    expect(addCard(first.deck, "side", "A:1", inv, catalog)).toEqual({ ok: false, reason: "not-owned" });
    expect(addCard(empty(), "main", "ZZ:9", inv, catalog)).toEqual({ ok: false, reason: "unknown-card" });
  });

  it("limits copies by card name across printings and zones", () => {
    const inv = { "A:1": 10, "A:3": 10 };
    let deck = empty();
    const keys = ["A:1", "A:3", "A:1", "A:3"];
    keys.forEach((key, i) => {
      const r = addCard(deck, i % 2 ? "side" : "main", key, inv, catalog);
      expect(r.ok).toBe(true);
      if (r.ok) deck = r.deck;
    });
    expect(addCard(deck, "main", "A:1", inv, catalog)).toEqual({ ok: false, reason: "copy-limit" });
  });

  it("honors the named copy-limit exceptions", () => {
    expect(copyLimitFor("Bear")).toBe(4);
    expect(copyLimitFor("Relentless Rats")).toBe(Infinity);
    expect(copyLimitFor("Seven Dwarves")).toBe(7);
    const inv = { "A:9": 30, "A:10": 30 };
    let rats = empty();
    let dwarves = empty();
    for (let i = 0; i < 20; i += 1) {
      const r = addCard(rats, "main", "A:9", inv, catalog);
      if (!r.ok) throw new Error("rats refused");
      rats = r.deck;
    }
    for (let i = 0; i < 7; i += 1) {
      const r = addCard(dwarves, "main", "A:10", inv, catalog);
      if (!r.ok) throw new Error("dwarves refused early");
      dwarves = r.deck;
    }
    expect(addCard(dwarves, "main", "A:10", inv, catalog)).toEqual({ ok: false, reason: "copy-limit" });
  });

  it("keeps a Limited deck to the edition of its first card", () => {
    const inv = { "A:2": 1, "B:7": 1 };
    const first = addCard(empty(), "main", "A:2", inv, catalog);
    if (!first.ok) throw new Error("setup");
    expect(addCard(first.deck, "main", "B:7", inv, catalog)).toEqual({ ok: false, reason: "other-edition" });
    expect(addCard(first.deck, "side", "B:7", inv, catalog)).toEqual({ ok: false, reason: "other-edition" });
  });

  it("caps the sideboard", () => {
    const inv = Object.fromEntries(Array.from({ length: 30 }, (_, i) => [`S:${i}`, 1]));
    const cat: Record<string, { key: string; setCode: string; name: string; rarity: "common" }> = {};
    for (const key of Object.keys(inv)) cat[key] = { key, setCode: "S", name: key, rarity: "common" };
    let deck = empty();
    for (let i = 0; i < SIDEBOARD_MAX_SIZE; i += 1) {
      const r = addCard(deck, "side", `S:${i}`, inv, cat);
      if (r.ok) deck = r.deck;
    }
    expect(addCard(deck, "side", "S:20", inv, cat)).toEqual({ ok: false, reason: "sideboard-full" });
    expect(addCard(deck, "main", "S:20", inv, cat).ok).toBe(true);
  });

  it("removes and moves copies without mutating the input", () => {
    const inv = { "A:2": 2 };
    const a = addCard(empty(), "main", "A:2", inv, catalog);
    if (!a.ok) throw new Error("setup");
    const moved = moveCard(a.deck, "main", "side", "A:2");
    expect(moved.main).toEqual({});
    expect(moved.side).toEqual({ "A:2": 1 });
    expect(a.deck.main).toEqual({ "A:2": 1 });
    expect(removeCard(moved, "side", "A:2").side).toEqual({});
    expect(removeCard(moved, "main", "A:2")).toBe(moved);
  });
});

describe("deckIssues", () => {
  it("flags unowned, over-limit, mixed editions and wrong-size decks", () => {
    const deck = {
      ...empty(),
      main: { "A:1": 3, "ZZ:1": 1 },
      side: { "B:7": 3 },
    };
    const kinds = deckIssues(deck, { "A:1": 1, "B:7": 3 }, catalog).map((i) => i.kind);
    expect(kinds).toEqual(expect.arrayContaining(["unknown-card", "not-owned", "copy-limit", "mixed-editions", "wrong-size"]));
  });

  it("requires exactly 40 cards: 41 is as wrong as 39", () => {
    const base = { ...empty(), main: { "A:2": 1 } };
    const owned = { "A:2": 1 };
    expect(deckIssues(setBasics(base, { Plains: 40, Island: 0, Swamp: 0, Mountain: 0, Forest: 0 }), owned, catalog)).toContainEqual({ kind: "wrong-size", size: 41, expected: 40 });
    expect(deckIssues(setBasics(base, { Plains: 38, Island: 0, Swamp: 0, Mountain: 0, Forest: 0 }), owned, catalog)).toContainEqual({ kind: "wrong-size", size: 39, expected: 40 });
  });

  it("is empty for a legal 40-card deck", () => {
    const deck = setBasics({ ...empty(), main: { "A:2": 1 } }, { Plains: 39, Island: 0, Swamp: 0, Mountain: 0, Forest: 0 });
    expect(mainSize(deck)).toBe(40);
    expect(basicsCount(deck)).toBe(39);
    expect(deckIssues(deck, { "A:2": 1 }, catalog)).toEqual([]);
  });
});

describe("suggestBasics", () => {
  it("weights colored symbols; hybrid splits its weight", () => {
    expect(colorWeights(["{1}{R}{R}", "{G/W}"])).toMatchObject({ Mountain: 2, Forest: 0.5, Plains: 0.5 });
    expect(colorWeights(["{2/U}{B/P}"])).toMatchObject({ Island: 1, Swamp: 1 });
  });

  it("fills up to the target land count in proportion to pips", () => {
    const basics = suggestBasics([
      { manaCost: "{R}", isLand: false, copies: 3 },
      { manaCost: "{G}", isLand: false, copies: 1 },
    ]);
    expect(basics).toMatchObject({ Mountain: 13, Forest: 4, Plains: 0 });
    expect(Object.values(basics).reduce((a, b) => a + b, 0)).toBe(17);
  });

  it("counts non-basic lands toward the target and handles colorless decks", () => {
    const withLands = suggestBasics([
      { manaCost: "{U}", isLand: false, copies: 2 },
      { manaCost: "", isLand: true, copies: 2 },
    ]);
    expect(withLands.Island).toBe(15);
    expect(Object.values(suggestBasics([{ manaCost: "{3}", isLand: false, copies: 5 }])).every((n) => n === 0)).toBe(true);
  });

  it("targets 17 of 40, 24 of 60 and 40% of other sizes", () => {
    expect([suggestedLandCount(40), suggestedLandCount(60), suggestedLandCount(100), suggestedLandCount(30)]).toEqual([17, 24, 40, 12]);
    const sixty = suggestBasics([{ manaCost: "{U}", isLand: false, copies: 4 }], 60);
    expect(sixty.Island).toBe(24);
  });

  it("gives at least one basic to every color the deck uses", () => {
    const b = suggestBasics([
      { manaCost: "{R}{R}{R}{R}", isLand: false, copies: 20 },
      { manaCost: "{W}", isLand: false, copies: 1 },
    ]);
    expect(b.Plains).toBeGreaterThanOrEqual(1);
    expect(Object.values(b).reduce((a, c) => a + c, 0)).toBe(17);
  });

  it("always sums to the target even with awkward remainders", () => {
    const b = suggestBasics([
      { manaCost: "{W}", isLand: false, copies: 1 },
      { manaCost: "{U}", isLand: false, copies: 1 },
      { manaCost: "{B}", isLand: false, copies: 1 },
    ]);
    expect(Object.values(b).reduce((a, c) => a + c, 0)).toBe(17);
    expect(b).toMatchObject({ Plains: 6, Island: 6, Swamp: 5 });
  });
});

import { buildCatalog, collectionRows, ownedCards } from "../core/collection";
import { testPool } from "./fixtures";

describe("collection views", () => {
  const pool = testPool();
  pool.prints = [
    ...pool.sheets.common.cards,
    ...pool.sheets.rare.cards,
  ].map((c) => ({ name: c.name, set_code: c.set_code, collector_number: c.collector_number, rarity: c.rarity, booster_eligible: true }));

  it("builds a catalog and lists owned printings by name, foil apart", () => {
    const catalog = buildCatalog({ TST: pool });
    expect(Object.keys(catalog)).toHaveLength(pool.prints.length);
    const owned = ownedCards({ "TST:2": 2, "TST:2:foil": 1, "TST:1": 1, "XX:9": 4 }, catalog);
    expect(owned.map((c) => [c.name, c.normal, c.foil])).toEqual([["C1", 1, 0], ["C2", 2, 1]]);
  });

  it("filters an edition by ownership, rarity and text, in collector order", () => {
    const inv = { "TST:2": 1, "TST:20": 1 };
    const all = collectionRows(pool, inv, { ownership: "all", rarity: "all", text: "" });
    expect(all.map((r) => r.collectorNumber)).toEqual(["1", "2", "3", "4", "5", "6", "20", "21", "22"]);
    expect(collectionRows(pool, inv, { ownership: "owned", rarity: "all", text: "" }).map((r) => r.name)).toEqual(["C2", "R1"]);
    expect(collectionRows(pool, inv, { ownership: "missing", rarity: "rare", text: "" }).map((r) => r.name)).toEqual(["R2"]);
    expect(collectionRows(pool, inv, { ownership: "all", rarity: "all", text: " c3 " }).map((r) => r.name)).toEqual(["C3"]);
  });
});
