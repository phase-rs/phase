import { describe, expect, it } from "vitest";

import type { GameState } from "../../adapter/types.ts";
import { isEnemySeat, isStarAllySeat } from "../gameStateView.ts";

describe("Star enemy/ally helpers", () => {
  const starState = {
    derived: {
      enemies: {
        0: [2, 3],
        1: [3, 4],
      },
    },
  } as unknown as GameState;

  it("classifies enemies and allies strictly from derived.enemies", () => {
    expect(isEnemySeat(starState, 0, 2)).toBe(true);
    expect(isEnemySeat(starState, 0, 3)).toBe(true);
    expect(isEnemySeat(starState, 0, 1)).toBe(false);
    expect(isEnemySeat(starState, 0, 4)).toBe(false);
    expect(isEnemySeat(starState, 0, 0)).toBe(false);

    expect(isStarAllySeat(starState, 0, 1)).toBe(true);
    expect(isStarAllySeat(starState, 0, 4)).toBe(true);
    expect(isStarAllySeat(starState, 0, 2)).toBe(false);
    expect(isStarAllySeat(starState, 0, 0)).toBe(false);
  });

  it("returns false for both outside Star", () => {
    const normalState = { derived: {} } as unknown as GameState;
    expect(isEnemySeat(normalState, 0, 1)).toBe(false);
    expect(isStarAllySeat(normalState, 0, 1)).toBe(false);
    expect(isEnemySeat(null, 0, 1)).toBe(false);
    expect(isStarAllySeat(null, 0, 1)).toBe(false);
  });
});
