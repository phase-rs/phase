import { describe, expect, it } from "vitest";

import {
  EMPTY_POOL_FILTER,
  poolFilterActive,
  toggleKind,
} from "../limitedPoolFilter";

// The FILTERING itself is engine-owned (`draft_core::view::project_pool_listing`,
// #7546 review) and tested in draft-core, including the same-name/different-
// rarity regression. This file covers only the presentation state the display
// keeps: chip toggling and the "is anything asked?" predicate.

describe("toggleKind / poolFilterActive", () => {
  it("toggles a kind in and out", () => {
    expect(toggleKind([], "rare")).toEqual(["rare"]);
    expect(toggleKind(["rare"], "rare")).toEqual([]);
    expect(toggleKind(["rare"], "common")).toEqual(["rare", "common"]);
  });

  it("reports activity for any non-empty axis or query", () => {
    expect(poolFilterActive(EMPTY_POOL_FILTER)).toBe(false);
    expect(poolFilterActive({ ...EMPTY_POOL_FILTER, query: "  " })).toBe(false);
    expect(poolFilterActive({ ...EMPTY_POOL_FILTER, query: "a" })).toBe(true);
    expect(poolFilterActive({ ...EMPTY_POOL_FILTER, rarities: ["rare"] })).toBe(
      true,
    );
  });
});
