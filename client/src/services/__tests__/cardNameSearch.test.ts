import { afterEach, describe, expect, it, vi } from "vitest";

import { searchNames } from "../cardNameSearch.ts";

// Alphabetical, as card-names.json is: eleven names that merely contain
// "dragon" sort ahead of the names that start with it.
const CONTAINS_DRAGON_BEFORE_PREFIX = [
  "Ancient Brass Dragon",
  "Ancient Copper Dragon",
  "Ancient Gold Dragon",
  "Ancient Silver Dragon",
  "Archwing Dragon",
  "Avaricious Dragon",
  "Balefire Dragon",
  "Bogardan Dragonheart",
  "Broodmate Dragon",
  "Clockwork Dragon",
  "Covetous Dragon",
];
const NAMES = [
  ...CONTAINS_DRAGON_BEFORE_PREFIX,
  "Dragonlord Atarka",
  "Dragonlord Ojutai",
  "Grizzly Bears",
  "Shivan Dragon",
];

afterEach(() => {
  vi.restoreAllMocks();
});

describe("searchNames", () => {
  it("returns prefix matches even when more than `max` contain-only names precede them", () => {
    const max = 10;
    expect(CONTAINS_DRAGON_BEFORE_PREFIX.length).toBeGreaterThan(max);

    expect(searchNames(NAMES, "dragon", max)).toEqual([
      "Dragonlord Atarka",
      "Dragonlord Ojutai",
      ...CONTAINS_DRAGON_BEFORE_PREFIX.slice(0, max - 2),
    ]);
  });

  it("lists prefix matches first, then contain-only matches, each in list order, ignoring case", () => {
    expect(searchNames(NAMES, "DRAGON", 20)).toEqual([
      "Dragonlord Atarka",
      "Dragonlord Ojutai",
      ...CONTAINS_DRAGON_BEFORE_PREFIX,
      "Shivan Dragon",
    ]);
  });

  it("returns at most `max` names, keeping the earliest prefix matches", () => {
    expect(searchNames(NAMES, "dragon", 3)).toEqual([
      "Dragonlord Atarka",
      "Dragonlord Ojutai",
      "Ancient Brass Dragon",
    ]);
    expect(searchNames(NAMES, "dragonlord", 1)).toEqual(["Dragonlord Atarka"]);
    expect(searchNames(NAMES, "dragon", 0)).toEqual([]);
  });

  it("returns nothing when no name contains the query", () => {
    expect(searchNames(NAMES, "lotus", 10)).toEqual([]);
  });

  it("lowercases a name list once, not on every search", () => {
    const names = [...NAMES];
    searchNames(names, "dragon", 10);
    const toLowerCase = vi.spyOn(String.prototype, "toLowerCase");
    searchNames(names, "drag", 10);
    // Only the query is lowercased on a repeat search of the same list.
    expect(toLowerCase).toHaveBeenCalledTimes(1);
  });
});
