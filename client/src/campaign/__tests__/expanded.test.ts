import { describe, expect, it } from "vitest";

import { DECK_FORMAT_RULES } from "../config/campaignConfig";
import { EXPANDED_GROUPS } from "../config/expandedGroups";
import { addCard, createDeck, deckIssues, deckScopes, emptyBasics, type CampaignDeck, type CardCatalog } from "../core/deck";
import { groupEditionsOf, groupIdOf, groupsOf } from "../core/editionGroups";
import { createTournament } from "../core/tournament";

const card = (setCode: string, n: number, name = `${setCode} card ${n}`) => ({ key: `${setCode}:${n}`, setCode, name, rarity: "common" as const });
const catalog: CardCatalog = Object.fromEntries(
  ["MRD", "DST", "5DN", "ZEN", "LONE"].flatMap((set) => [1, 2, 3].map((n) => [`${set}:${n}`, card(set, n)])),
);
const inventory = Object.fromEntries(Object.keys(catalog).map((key) => [key, 4]));
const empty = (format: "limited" | "expanded"): CampaignDeck => createDeck("d", "Deck", format)!;

describe("edition groups", () => {
  it("has every edition in at most one group, and no one-edition group", () => {
    const all = EXPANDED_GROUPS.flat();
    expect(new Set(all).size).toBe(all.length);
    for (const group of EXPANDED_GROUPS) expect(group.length).toBeGreaterThan(1);
  });

  it("folds the editions of a group into one id; an edition in no group stands alone", () => {
    expect(groupIdOf("DST")).toBe("MRD");
    expect(groupIdOf("5DN")).toBe("MRD");
    expect(groupEditionsOf("DST")).toEqual(["MRD", "DST", "5DN"]);
    expect(groupIdOf("LONE")).toBe("LONE");
    expect(groupEditionsOf("LONE")).toEqual(["LONE"]);
  });

  it("lists the groups among the available editions, keeping only the available ones", () => {
    expect(groupsOf(["DST", "ZEN", "LONE", "MRD"])).toEqual([
      { id: "MRD", editions: ["MRD", "DST"] },
      { id: "ZEN", editions: ["ZEN"] },
      { id: "LONE", editions: ["LONE"] },
    ]);
    expect(groupsOf([])).toEqual([]);
  });
});

describe("Limited Expanded deck rules", () => {
  it("is 60 cards from a group; Limited stays 40 from one edition", () => {
    expect(DECK_FORMAT_RULES.expanded).toEqual({ deckSize: 60, scope: "group" });
    expect(DECK_FORMAT_RULES.limited).toEqual({ deckSize: 40, scope: "edition" });
    expect(empty("expanded").format).toBe("expanded");
    expect(createDeck("d", "Deck")?.format).toBe("limited");
  });

  it("lets an Expanded deck mix the editions of its group, and refuses other groups", () => {
    let deck = empty("expanded");
    for (const key of ["MRD:1", "DST:1", "5DN:1"]) {
      const result = addCard(deck, "main", key, inventory, catalog);
      expect(result.ok).toBe(true);
      if (result.ok) deck = result.deck;
    }
    expect(deckScopes(deck, catalog)).toEqual(new Set(["MRD"]));
    expect(addCard(deck, "main", "ZEN:1", inventory, catalog)).toEqual({ ok: false, reason: "other-group" });
    expect(addCard(deck, "side", "LONE:1", inventory, catalog)).toEqual({ ok: false, reason: "other-group" });
  });

  it("keeps refusing a second edition in a Limited deck, group or not", () => {
    const first = addCard(empty("limited"), "main", "MRD:1", inventory, catalog);
    expect(first.ok).toBe(true);
    if (first.ok) expect(addCard(first.deck, "main", "DST:1", inventory, catalog)).toEqual({ ok: false, reason: "other-edition" });
  });

  it("reports the size and the mixed groups as issues", () => {
    const mixed: CampaignDeck = { ...empty("expanded"), main: { "MRD:1": 4, "DST:2": 4, "ZEN:1": 1 }, basics: { ...emptyBasics(), Plains: 40 } };
    const issues = deckIssues(mixed, inventory, catalog);
    expect(issues).toContainEqual({ kind: "mixed-editions", editions: ["DST", "MRD", "ZEN"] });
    expect(issues).toContainEqual({ kind: "wrong-size", size: 49, expected: 60 });
  });

  it("is playable at exactly 60 cards of one group", () => {
    const deck: CampaignDeck = { ...empty("expanded"), main: { "MRD:1": 4, "DST:1": 4, "5DN:1": 4, "MRD:2": 4 }, basics: { ...emptyBasics(), Plains: 44 } };
    expect(deckIssues(deck, inventory, catalog)).toEqual([]);
    const limitedLike = { ...deck, format: "limited" as const };
    expect(deckIssues(limitedLike, inventory, catalog).map((i) => i.kind).sort()).toEqual(["mixed-editions", "wrong-size"]);
  });
});

describe("tournaments", () => {
  it("remembers the format of the deck it was entered with", () => {
    const base = { saveId: "s", tier: "gold" as const, number: 0, startedAt: "x", deckId: "d", deckName: "D", prizeEdition: "TST" };
    expect(createTournament({ ...base, format: "expanded" }).format).toBe("expanded");
  });
});
