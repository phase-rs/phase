import { describe, expect, it } from "vitest";

import { availableCategories, filterSets } from "../setFilters";
import type { FilterableSet } from "../setFilters";

/** Newest first, as the selector orders them. */
const SETS: FilterableSet[] = [
  { code: "INR", name: "Innistrad Remastered", releasedAt: "2025-01-24", setType: "masters", standardLegality: "not_legal" },
  { code: "FDN", name: "Foundations", releasedAt: "2024-11-15", setType: "core", standardLegality: "legal" },
  { code: "2X2", name: "Double Masters 2022", releasedAt: "2022-07-08", setType: "masters" },
  ...Array.from({ length: 12 }, (_, i) => ({ code: `S${i}`, name: `Old Set ${i}`, releasedAt: `${2021 - i}-01-01` })),
  { code: "ISD", name: "Innistrad", setType: "expansion" },
];

const codes = (sets: FilterableSet[]) => sets.map((set) => set.code);

describe("set filters", () => {
  it("separates masters sets from remasters", () => {
    expect(codes(filterSets(SETS, "masters", ""))).toEqual(["2X2"]);
    expect(codes(filterSets(SETS, "remastered", ""))).toEqual(["INR"]);
  });

  it("takes Standard from the data and Recent from the order", () => {
    expect(codes(filterSets(SETS, "standard", ""))).toEqual(["FDN"]);
    expect(codes(filterSets(SETS, "recent", ""))).toEqual([
      "INR", "FDN", "2X2", "S0", "S1", "S2", "S3", "S4", "S5", "S6", "S7", "S8",
    ]);
  });

  it("leaves sets without a release date out of Recent", () => {
    expect(codes(filterSets(SETS.slice(-2), "recent", ""))).toEqual(["S11"]);
  });

  it("searches within the chosen category, by name or code", () => {
    expect(codes(filterSets(SETS, "all", "innistrad"))).toEqual(["INR", "ISD"]);
    expect(codes(filterSets(SETS, "remastered", "isd"))).toEqual([]);
    expect(codes(filterSets(SETS, "all", "2x2"))).toEqual(["2X2"]);
  });

  it("leaves out filters that would show nothing", () => {
    expect(availableCategories([{ code: "ISD", name: "Innistrad", releasedAt: "2011-09-30" }])).toEqual(["all", "recent"]);
    expect(availableCategories([{ code: "ISD", name: "Innistrad" }])).toEqual(["all"]);
  });
});
