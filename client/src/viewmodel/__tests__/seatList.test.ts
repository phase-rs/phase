import { describe, expect, it } from "vitest";

import { distinctSeatNames, joinSeatNames } from "../seatList.ts";

it("adds seat labels even when a literal name matches a generated label", () => {
  const table = new Map([[1, "Ada"], [2, "Ada"], [3, "Ada (Seat 2)"], [4, "Ada (Seat 2) (Seat 4)"]]);
  expect(distinctSeatNames([1, 3, 4], table, (name, seat) => `${name} (Seat ${seat + 1})`)).toEqual([
    "Ada (Seat 2)", "Ada (Seat 2) (Seat 4)", "Ada (Seat 2) (Seat 4) (Seat 5)",
  ]);
});

it("distinguishes names that differ only in repeated whitespace without rewriting them", () => {
  const table = new Map([[1, "Ada Lovelace"], [2, "Ada  Lovelace"]]);
  expect(distinctSeatNames([1, 2], table, (name, seat) => `${name} (Seat ${seat + 1})`)).toEqual([
    "Ada Lovelace (Seat 2)", "Ada  Lovelace (Seat 3)",
  ]);
});

describe("joinSeatNames", () => {
  it("returns an empty string for no seats and the bare name for one", () => {
    expect(joinSeatNames([], "en")).toBe("");
    expect(joinSeatNames(["Karn"], "en")).toBe("Karn");
  });

  it("joins two or more seats with the locale's own conjunction", () => {
    expect(joinSeatNames(["Karn", "Sorin"], "en")).toBe("Karn and Sorin");
    expect(joinSeatNames(["Karn", "Sorin", "Ajani"], "en")).toBe("Karn, Sorin, and Ajani");
    expect(joinSeatNames(["Karn", "Sorin"], "de")).toBe("Karn und Sorin");
  });
});
