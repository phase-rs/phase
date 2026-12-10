import { describe, expect, it } from "vitest";

import { generateBooster } from "../core/boosters";
import { addCards, totalCards } from "../core/inventory";
import { editionCompletion, eligibleCards } from "../core/eligibility";
import { cardKey, baseKey, foilKey, isFoilKey } from "../core/cardKey";
import { createCampaignSave } from "../core/save";
import { openBoosters } from "../core/openBoosters";
import { createRng } from "../core/rng";
import { testPool } from "./fixtures";

describe("generateBooster", () => {
  it("opens the declared size, with distinct printings per regular slot", () => {
    for (let seed = 1; seed <= 200; seed += 1) {
      const { value } = generateBooster(createRng(seed), testPool());
      expect(value).toHaveLength(8);
      const regular = value.slice(0, 7).map((c) => c.key);
      expect(new Set(regular).size).toBe(7);
    }
  });

  it("is deterministic per seed and advances the state", () => {
    const a = generateBooster(createRng(5), testPool());
    const b = generateBooster(createRng(5), testPool());
    expect(a).toEqual(b);
    expect(a.state).not.toBe(5);
  });

  it("fills slots from the right rarity sheets", () => {
    const { value } = generateBooster(createRng(11), testPool());
    expect(value.slice(0, 4).every((c) => c.rarity === "common")).toBe(true);
    expect(value.slice(4, 6).every((c) => c.rarity === "uncommon")).toBe(true);
    expect(["rare", "mythic"]).toContain(value[6].rarity);
  });

  it("sometimes draws a foil from a foil sheet, tagging its key", () => {
    let foils = 0;
    let state = createRng(3);
    for (let i = 0; i < 400; i += 1) {
      const opened = generateBooster(state, testPool());
      state = opened.state;
      for (const c of opened.value) {
        expect(isFoilKey(c.key)).toBe(c.foil);
        if (c.foil) foils += 1;
      }
    }
    // The wildcard slot has a 1/4 foil chance, so ~100 of 400.
    expect(foils).toBeGreaterThan(50);
    expect(foils).toBeLessThan(160);
  });

  it("honours rare weights over many boosters", () => {
    const counts: Record<string, number> = {};
    let state = createRng(99);
    for (let i = 0; i < 1500; i += 1) {
      const opened = generateBooster(state, testPool());
      state = opened.state;
      const rare = opened.value[6];
      counts[rare.name] = (counts[rare.name] ?? 0) + 1;
    }
    // Weights R1:R2:M1 = 2:2:1.
    expect(counts.M1).toBeLessThan(counts.R1);
    expect(counts.M1).toBeGreaterThan(150);
  });

  it("tops up a pack when a slot's sheet resolves empty", () => {
    const pool = testPool();
    pool.pack_variants[0].contents[2].choices = [{ sheet: "ghost", weight: 1 }];
    const { value } = generateBooster(createRng(8), pool);
    expect(value).toHaveLength(8);
    // The top-up card (last) never repeats a printing already in the pack.
    const topUp = value[7];
    expect(value.slice(0, 7).map((c) => c.key)).not.toContain(topUp.key);
  });

  it("emits every card of a fixed sheet and allows duplicates when flagged", () => {
    const fixed = testPool();
    fixed.sheets.rare.fixed = true;
    // A fixed sheet emits all of its weighted positions (2 + 2 + 1), not `count`.
    const rares = generateBooster(createRng(1), fixed).value.filter((c) => c.rarity === "rare" || c.rarity === "mythic");
    expect(rares.length).toBeGreaterThanOrEqual(5);

    const dup = testPool();
    dup.sheets.common.allow_duplicates = true;
    dup.sheets.common.cards = dup.sheets.common.cards.slice(0, 1);
    dup.sheets.common.total_weight = 1;
    const commons = generateBooster(createRng(2), dup).value.slice(0, 4);
    expect(new Set(commons.map((c) => c.key)).size).toBe(1);
  });

  it("rejects a pool without variants", () => {
    expect(() => generateBooster(1, testPool({ pack_variants: [] }))).toThrow(RangeError);
  });
});

describe("eligibleCards / editionCompletion", () => {
  it("drops basics and duplicate printings, keeps order", () => {
    const eligible = eligibleCards(testPool());
    expect(eligible.map((c) => c.name)).not.toContain("Plains");
    expect(eligible).toHaveLength(12);
    expect(new Set(eligible.map((c) => c.key)).size).toBe(12);
  });

  it("filters by playability when asked", () => {
    expect(eligibleCards(testPool(), { isPlayable: (n) => n.startsWith("C") })).toHaveLength(6);
  });

  it("counts foil copies as owning the card", () => {
    const eligible = eligibleCards(testPool());
    const inv = { [cardKey("TST", "1")]: 1, [foilKey(cardKey("TST", "2"))]: 1 };
    const progress = editionCompletion(eligible, inv);
    expect(progress).toMatchObject({ owned: 2, total: 12 });
    expect(progress.missing).toHaveLength(10);
  });
});

describe("cardKey helpers", () => {
  it("uppercases the set and round-trips the foil suffix", () => {
    expect(cardKey("tst", "7")).toBe("TST:7");
    expect(baseKey(foilKey("TST:7"))).toBe("TST:7");
    expect(baseKey("TST:7")).toBe("TST:7");
  });
});

describe("openBoosters", () => {
  const save = createCampaignSave({ id: "x", name: "N", now: "2026-01-01T00:00:00.000Z", seed: 77 });

  it("adds every opened card to the inventory and advances the rng", () => {
    const { save: next, boosters } = openBoosters(save, testPool(), 3, "2026-01-02T00:00:00.000Z");
    expect(boosters).toHaveLength(3);
    expect(totalCards(next.inventory)).toBe(24);
    expect(next.rngState).not.toBe(save.rngState);
    expect(next.updatedAt).toBe("2026-01-02T00:00:00.000Z");
    expect(save.inventory).toEqual({});
  });

  it("replays identically from the same save, and continues where it left off", () => {
    const a = openBoosters(save, testPool(), 2, "t");
    const b = openBoosters(save, testPool(), 2, "t");
    expect(a).toEqual(b);
    const c = openBoosters(openBoosters(save, testPool(), 1, "t").save, testPool(), 1, "t");
    expect(c.save.inventory).toEqual(a.save.inventory);
  });

  it("rejects a non-positive count", () => {
    expect(() => openBoosters(save, testPool(), 0, "t")).toThrow(RangeError);
  });

  it("addCards never mutates", () => {
    const inv = { "A:1": 1 };
    expect(addCards(inv, [{ key: "A:1" }, { key: "B:2" }])).toEqual({ "A:1": 2, "B:2": 1 });
    expect(inv).toEqual({ "A:1": 1 });
  });
});

describe("indexPoolsByCode", () => {
  it("re-keys the file's lowercase keys by canonical uppercase code", async () => {
    const { indexPoolsByCode } = await import("../persistence/limitedPools");
    const pool = testPool({ code: "TST" });
    expect(Object.keys(indexPoolsByCode({ tst: pool }))).toEqual(["TST"]);
  });
});
