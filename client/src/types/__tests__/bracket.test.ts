import { describe, expect, it } from "vitest";

import {
  BRACKET_LABEL,
  BRACKET_NUMERIC_TIER,
  BRACKET_TIER_NUMERIC,
  COMMANDER_BRACKETS,
  effectiveBracket,
  type CommanderBracket,
} from "../bracket";

describe("CommanderBracket constants", () => {
  it("COMMANDER_BRACKETS lists 1..5 in order", () => {
    expect(COMMANDER_BRACKETS).toEqual([1, 2, 3, 4, 5]);
  });

  it("BRACKET_LABEL covers every bracket", () => {
    for (const b of COMMANDER_BRACKETS) {
      expect(BRACKET_LABEL[b]).toEqual(expect.stringMatching(/.+/));
    }
  });

  it("BRACKET_LABEL uses the WotC names", () => {
    const expected: Record<CommanderBracket, string> = {
      1: "Exhibition",
      2: "Battlecruiser",
      3: "Clash",
      4: "High-Power",
      5: "Unlimited",
    };
    expect(BRACKET_LABEL).toEqual(expected);
  });
});

describe("BRACKET_NUMERIC_TIER", () => {
  it("is the exact inverse of BRACKET_TIER_NUMERIC", () => {
    for (const b of COMMANDER_BRACKETS) {
      expect(BRACKET_TIER_NUMERIC[BRACKET_NUMERIC_TIER[b]]).toBe(b);
    }
  });
});

describe("effectiveBracket", () => {
  it("returns the manual tag when one exists, even above the estimate", () => {
    // A 0-Game Changer deck the pilot calls B3: the pilot's word is final.
    expect(effectiveBracket(3, "core")).toBe(3);
    // A B4 estimate the pilot declares B5.
    expect(effectiveBracket(5, "optimized")).toBe(5);
  });

  it("returns the manual tag as-is even below the estimate", () => {
    // Under-reporting is flagged by the engine's DeclarationVerdict, but the declared tag
    // remains the effective value.
    expect(effectiveBracket(2, "optimized")).toBe(2);
  });

  it("falls back to the estimate for untagged decks", () => {
    expect(effectiveBracket(null, "upgraded")).toBe(3);
    expect(effectiveBracket(null, "core")).toBe(2);
  });

  it("returns null when there is neither a tag nor an estimate", () => {
    expect(effectiveBracket(null, null)).toBeNull();
  });
});
