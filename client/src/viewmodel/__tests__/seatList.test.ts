import { describe, expect, it } from "vitest";

import { distinctSeatNames, joinSeatNames } from "../seatList.ts";

describe("distinctSeatNames", () => {
  const withSeat = (name: string, seat: number) => `${name} (Seat ${seat + 1})`;

  it("adds a seat only to names another player also has", () => {
    const table = new Map([[0, "Alex"], [1, "Bea"], [2, "Alex"]]);
    expect(distinctSeatNames([2, 1, 0], table, withSeat)).toEqual(["Alex (Seat 3)", "Bea", "Alex (Seat 1)"]);
  });

  it("keeps a name that reads like another seat's label apart from it", () => {
    const table = new Map([[1, "Alex"], [2, "Alex"], [3, "Alex (Seat 2)"]]);
    expect(distinctSeatNames([1, 2, 3], table, withSeat))
      .toEqual(["Alex (Seat 2)", "Alex (Seat 3)", "Alex (Seat 2) (Seat 4)"]);
  });

  it.each([
    ["spacing", "Alex  Lee", " Alex Lee"],
    ["accent encoding", "Jos\u00e9", "Jose\u0301"],
    ["an invisible character", "Alex", "Alex\u200b"],
    ["a control character", "Alex", "Al\u0007ex"],
    ["a blank Braille pattern", "Alex", "Alex\u2800"],
    ["an invisible character inside", "Jos\u00e9", "Jo\ufeffse\u200b\u0301"],
  ])("tells names apart that differ only in %s, and shows them as typed", (_, first, second) => {
    const table = new Map([[1, first], [2, second]]);
    expect(distinctSeatNames([1, 2], table, withSeat)).toEqual([`${first} (Seat 2)`, `${second} (Seat 3)`]);
    expect(distinctSeatNames([1], new Map([[1, first]]), withSeat, [second])).toEqual([`${first} (Seat 2)`]);
  });

  it("keeps a name apart from the labels shown beside it", () => {
    const table = new Map([[1, "Jace (Planeswalker)"], [2, "Bea"]]);
    expect(distinctSeatNames([1, 2], table, withSeat, ["Jace (Planeswalker)"]))
      .toEqual(["Jace (Planeswalker) (Seat 2)", "Bea"]);
  });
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
