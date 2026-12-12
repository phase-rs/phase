import { describe, expect, it } from "vitest";

import { joinSeatNames } from "../seatList.ts";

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
