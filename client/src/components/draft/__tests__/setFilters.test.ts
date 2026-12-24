import { describe, expect, it } from "vitest";

import { availableCategories, filterSets, RECENT_SET_COUNT } from "../setFilters";
import type { FilterableSet } from "../setFilters";

/** Newest first, as the selector orders them. */
const SETS: FilterableSet[] = [
  { code: "FDN", name: "Foundations", setType: "core", standardLegality: "legal" },
  { code: "INR", name: "Innistrad Remastered", setType: "masters", standardLegality: "not_legal" },
  { code: "2X2", name: "Double Masters 2022", setType: "masters" },
  ...Array.from({ length: RECENT_SET_COUNT }, (_, i) => ({ code: `S${i}`, name: `Old Set ${i}` })),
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
    expect(filterSets(SETS, "recent", "")).toEqual(SETS.slice(0, RECENT_SET_COUNT));
  });

  it("searches within the chosen category, by name or code", () => {
    expect(codes(filterSets(SETS, "all", "innistrad"))).toEqual(["INR", "ISD"]);
    expect(codes(filterSets(SETS, "remastered", "isd"))).toEqual([]);
    expect(codes(filterSets(SETS, "all", "2x2"))).toEqual(["2X2"]);
  });

  it("leaves out filters that would show nothing", () => {
    expect(availableCategories([{ code: "ISD", name: "Innistrad" }])).toEqual(["all", "recent"]);
  });
});
