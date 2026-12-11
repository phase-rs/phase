import { describe, expect, it } from "vitest";

import { GOD_PACK, GOD_PACK_PITY_LIMIT, SHOP_PRICES } from "../config/campaignConfig";
import { generateGodPack, openSealedBooster } from "../core/boosterOpening";
import { buildCatalog } from "../core/collection";
import { dailyOffers, buyDailyOffer } from "../core/dailyShop";
import { claimEditionBonuses } from "../core/editionBonus";
import { createRng } from "../core/rng";
import { duplicateSelections, recycle } from "../core/recycle";
import { createCampaignSave } from "../core/save";
import { boosterPrice, buyBoosters } from "../core/shop";
import { spendWildcard } from "../core/wildcards";
import type { CampaignSave } from "../core/types";
import { testPool } from "./fixtures";

/** Well-spread 32-bit seeds, like the ones real boosters get. */
const spread = (n: number) => Math.imul(n + 1, 2654435761) >>> 0;

const NOW = "2026-12-10T12:00:00.000Z";
const pool = testPool();
const catalog = buildCatalog({ TST: pool });
const newSave = (seed = 123): CampaignSave => createCampaignSave({ id: "s", name: "S", startEdition: "TST", now: NOW, seed });
const withInventory = (save: CampaignSave, inventory: Record<string, number>): CampaignSave => ({ ...save, inventory });

describe("starter kit and sealed boosters", () => {
  it("starts with 12 kit boosters, 7 Wildcards and 0 gold, same every time for a seed", () => {
    const a = newSave(5);
    expect(a.sealedBoosters).toHaveLength(12);
    expect(a.sealedBoosters.every((b) => b.kit)).toBe(true);
    expect(a.wildcards).toEqual({ common: 4, uncommon: 2, rare: 1, mythic: 0 });
    expect(a.gold).toBe(0);
    expect(new Set(a.sealedBoosters.map((b) => b.id)).size).toBe(12);
    expect(newSave(5)).toEqual(a);
    expect(newSave(6).sealedBoosters.map((b) => b.seed)).not.toEqual(a.sealedBoosters.map((b) => b.seed));
  });

  it("opens a booster from its own seed: same result whenever it is opened", () => {
    const save = newSave();
    const [first, second] = save.sealedBoosters;
    const a = openSealedBooster(save, pool, first.id, NOW)!;
    const b = openSealedBooster(save, pool, first.id, "later")!;
    expect(a.cards).toEqual(b.cards);
    // Opening another one first does not change this one's cards.
    const afterOther = openSealedBooster(openSealedBooster(save, pool, second.id, NOW)!.save, pool, first.id, NOW)!;
    expect(afterOther.cards).toEqual(a.cards);
    expect(a.save.sealedBoosters.map((x) => x.id)).not.toContain(first.id);
    expect(a.save.counters.boostersOpened).toBe(1);
  });

  it("refuses unknown boosters and wrong editions", () => {
    const save = newSave();
    expect(openSealedBooster(save, pool, "nope", NOW)).toBeNull();
    expect(() => openSealedBooster(save, testPool({ code: "OTH" }), save.sealedBoosters[0].id, NOW)).toThrow(RangeError);
  });
});

describe("god pack", () => {
  const bought = (pity: number): CampaignSave => {
    const base = { ...newSave(), gold: 10_000, godPackPity: pity };
    const r = buyBoosters(base, { kind: "edition", setCode: "TST", bundle: 1 }, ["TST"], NOW);
    if (!r.ok) throw new Error("setup");
    return r.save;
  };

  it("holds only rares and mythics, with the configured number of foils", () => {
    for (let seed = 1; seed <= 30; seed += 1) {
      const { value } = generateGodPack(createRng(seed), pool);
      expect(value.length).toBeLessThanOrEqual(GOD_PACK.size);
      expect(value.every((c) => c.rarity === "rare" || c.rarity === "mythic")).toBe(true);
      expect(value.filter((c) => c.foil)).toHaveLength(Math.min(GOD_PACK.foilCount, value.length));
      expect(new Set(value.map((c) => c.key)).size).toBe(value.length);
    }
  });

  it("is guaranteed once the pity limit is reached, and resets the counter", () => {
    const save = bought(GOD_PACK_PITY_LIMIT);
    const id = save.sealedBoosters.at(-1)!.id;
    const opened = openSealedBooster(save, pool, id, NOW)!;
    expect(opened.godPack).toBe(true);
    expect(opened.save.godPackPity).toBe(0);
  });

  it("counts every normal opening toward the pity, but never the kit", () => {
    const save = bought(0);
    const normal = openSealedBooster(save, pool, save.sealedBoosters.at(-1)!.id, NOW)!;
    if (!normal.godPack) expect(normal.save.godPackPity).toBe(1);
    const kit = openSealedBooster({ ...save, godPackPity: GOD_PACK_PITY_LIMIT }, pool, save.sealedBoosters[0].id, NOW)!;
    expect(kit.godPack).toBe(false); // even past the pity limit
    expect(kit.save.godPackPity).toBe(GOD_PACK_PITY_LIMIT);
  });

  it("shows up about once in 100 boosters", () => {
    let gods = 0;
    const runs = 20_000;
    const base = newSave();
    for (let seed = 0; seed < runs; seed += 1) {
      const save = { ...base, sealedBoosters: [{ id: "x", setCode: "TST", seed: spread(seed) }] };
      if (openSealedBooster(save, pool, "x", NOW)!.godPack) gods += 1;
    }
    expect(gods / runs).toBeGreaterThan(0.004);
    expect(gods / runs).toBeLessThan(0.02);
  });
});

describe("Wildcards in boosters", () => {
  it("appear in about 15% of boosters with the configured rarity split", () => {
    const base = newSave();
    const tally = { total: 0, common: 0, uncommon: 0, rare: 0, mythic: 0 };
    const runs = 4000;
    for (let seed = 0; seed < runs; seed += 1) {
      const save = { ...base, sealedBoosters: [{ id: "x", setCode: "TST", seed: spread(seed) }] };
      const found = openSealedBooster(save, pool, "x", NOW)!.wildcard;
      if (found) {
        tally.total += 1;
        tally[found] += 1;
      }
    }
    expect(tally.total / runs).toBeGreaterThan(0.12);
    expect(tally.total / runs).toBeLessThan(0.18);
    expect(tally.common / tally.total).toBeGreaterThan(0.42);
    expect(tally.common / tally.total).toBeLessThan(0.58);
    expect(tally.mythic / tally.total).toBeLessThan(0.17);
  });

  it("goes into the wallet", () => {
    const base = newSave();
    for (let seed = 0; seed < 200; seed += 1) {
      const save = { ...base, wildcards: { common: 0, uncommon: 0, rare: 0, mythic: 0 }, sealedBoosters: [{ id: "x", setCode: "TST", seed }] };
      const opened = openSealedBooster(save, pool, "x", NOW)!;
      if (opened.wildcard) {
        expect(opened.save.wildcards[opened.wildcard]).toBe(1);
        return;
      }
    }
    throw new Error("no Wildcard in 200 boosters");
  });
});

describe("booster shop", () => {
  it("keeps the shop prices", () => {
    expect(boosterPrice({ kind: "edition", setCode: "TST", bundle: 1 })).toBe(250);
    expect(boosterPrice({ kind: "edition", setCode: "TST", bundle: 10 })).toBe(2125);
    expect(boosterPrice({ kind: "random", bundle: 1 })).toBe(125);
    expect(boosterPrice({ kind: "random", bundle: 10 })).toBe(1060);
    expect(SHOP_PRICES.dailyCard).toEqual({ common: 200, uncommon: 250, rare: 300, mythic: 350 });
  });

  it("charges gold, adds sealed boosters with fresh seeds, and refuses when short", () => {
    const poor = newSave();
    const purchase = { kind: "edition", setCode: "tst", bundle: 10 } as const;
    expect(buyBoosters(poor, purchase, ["TST"], NOW)).toEqual({ ok: false, reason: "insufficient-gold" });
    const r = buyBoosters({ ...poor, gold: 2200 }, purchase, ["TST"], NOW);
    if (!r.ok) throw new Error("should buy");
    expect(r.save.gold).toBe(75);
    expect(r.save.sealedBoosters).toHaveLength(22);
    const seeds = r.save.sealedBoosters.slice(12).map((b) => b.seed);
    expect(new Set(seeds).size).toBe(10);
    expect(r.save.sealedBoosters.slice(12).some((b) => b.kit)).toBe(false);
    expect(buyBoosters({ ...poor, gold: 999 }, { kind: "edition", setCode: "ZZZ", bundle: 1 }, ["TST"], NOW)).toEqual({ ok: false, reason: "unknown-edition" });
  });

  it("random boosters draw each edition from the list, deterministically", () => {
    const rich = { ...newSave(), gold: 5000 };
    const editions = ["AAA", "BBB", "CCC"];
    const a = buyBoosters(rich, { kind: "random", bundle: 10 }, editions, NOW);
    const b = buyBoosters(rich, { kind: "random", bundle: 10 }, editions, NOW);
    if (!a.ok || !b.ok) throw new Error("should buy");
    expect(a.save).toEqual(b.save);
    expect(a.save.gold).toBe(5000 - 1060);
    const bought = a.save.sealedBoosters.slice(12).map((x) => x.setCode);
    expect(new Set(bought).size).toBeGreaterThan(1);
    expect(bought.every((c) => editions.includes(c))).toBe(true);
  });
});

describe("daily shop", () => {
  it("shows ten distinct cards, the same all day and different tomorrow", () => {
    // Catalog large enough to hold ten distinct cards.
    const big = Object.fromEntries(
      Array.from({ length: 60 }, (_, i) => {
        const rarity = (["common", "uncommon", "rare", "mythic"] as const)[i % 4];
        return [`BIG:${i}`, { key: `BIG:${i}`, setCode: "BIG", name: `Card ${i}`, rarity }];
      }),
    );
    const today = dailyOffers(7, "2026-12-10", big);
    expect(today).toHaveLength(10);
    expect(new Set(today.map((o) => o.key)).size).toBe(10);
    expect(dailyOffers(7, "2026-12-10", big)).toEqual(today);
    expect(dailyOffers(7, "2026-12-11", big).map((o) => o.key)).not.toEqual(today.map((o) => o.key));
    expect(dailyOffers(8, "2026-12-10", big).map((o) => o.key)).not.toEqual(today.map((o) => o.key));
    for (const offer of today) {
      const base = SHOP_PRICES.dailyCard[offer.tier];
      expect(offer.price).toBe(offer.foil ? base * 2 : base);
    }
  });

  it("buys one card once per day, then offers reset the next day", () => {
    const rich = { ...newSave(), gold: 10_000 };
    const first = buyDailyOffer(rich, "2026-12-10", 0, catalog, NOW);
    if (!first.ok) throw new Error("should buy");
    const offer = dailyOffers(rich.seed, "2026-12-10", catalog)[0];
    expect(first.save.gold).toBe(10_000 - offer.price);
    expect(Object.keys(first.save.inventory)).toHaveLength(1);
    expect(buyDailyOffer(first.save, "2026-12-10", 0, catalog, NOW)).toEqual({ ok: false, reason: "already-bought" });
    expect(buyDailyOffer(first.save, "2026-12-11", 0, catalog, NOW).ok).toBe(true);
    expect(buyDailyOffer(first.save, "2026-12-10", 99, catalog, NOW)).toEqual({ ok: false, reason: "no-such-offer" });
    expect(buyDailyOffer({ ...rich, gold: 0 }, "2026-12-10", 1, catalog, NOW)).toEqual({ ok: false, reason: "insufficient-gold" });
  });
});

describe("Wildcard purchases", () => {
  it("spends a Wildcard of the card's rarity for one normal copy", () => {
    const save = newSave(); // 4 common, 2 uncommon, 1 rare
    const r = spendWildcard(save, "TST:1", catalog, NOW);
    if (!r.ok) throw new Error("should buy");
    expect(r.save.wildcards.common).toBe(3);
    expect(r.save.inventory).toEqual({ "TST:1": 1 });
    expect(spendWildcard(save, "TST:22", catalog, NOW)).toEqual({ ok: false, reason: "no-wildcard" }); // mythic: none
    expect(spendWildcard(save, "TST:999", catalog, NOW)).toEqual({ ok: false, reason: "unknown-card" });
    expect(spendWildcard(save, "TST:1:foil", catalog, NOW).ok).toBe(true); // always buys the normal copy
  });
});

describe("recycling", () => {
  const stocked = (inventory: Record<string, number>) => withInventory(newSave(), inventory);
  const ten = { "TST:1": 4, "TST:2": 3, "TST:3": 3 }; // ten commons

  it("turns 10 commons into 1 uncommon of the same edition", () => {
    const r = recycle(stocked(ten), ten, catalog, NOW);
    if (!r.ok) throw new Error(`refused: ${JSON.stringify(r)}`);
    expect(catalog[r.received].rarity).toBe("uncommon");
    expect(r.save.inventory).toEqual({ [r.received]: 1 });
    expect(r.save.counters.recycles).toBe(1);
    expect(r.save.gold).toBe(0); // free
  });

  it("is deterministic from the seed and the recycle counter", () => {
    const a = recycle(stocked(ten), ten, catalog, NOW);
    const b = recycle(stocked(ten), ten, catalog, NOW);
    expect(a).toEqual(b);
  });

  it("accepts foil copies as input and never returns foil", () => {
    const inv = { "TST:1": 4, "TST:2:foil": 6 };
    const r = recycle(stocked(inv), inv, catalog, NOW);
    if (!r.ok) throw new Error("should recycle");
    expect(r.received.endsWith(":foil")).toBe(false);
  });

  it("refuses wrong counts, mixed rarities, mythics and cards in decks", () => {
    expect(recycle(stocked(ten), { "TST:1": 9 }, catalog, NOW)).toEqual({ ok: false, reason: "wrong-count" });
    const mixed = { "TST:1": 9, "TST:10": 1 };
    expect(recycle(stocked(mixed), mixed, catalog, NOW)).toEqual({ ok: false, reason: "mixed" });
    const myth = { "TST:22": 10 };
    expect(recycle(stocked(myth), myth, catalog, NOW)).toEqual({ ok: false, reason: "mythic" });
    expect(recycle(stocked({ "TST:1": 5 }), { "TST:1": 10 }, catalog, NOW)).toEqual({ ok: false, reason: "not-owned" });
    const inDeck = { ...stocked(ten), decks: [{ id: "d", name: "D", format: "limited" as const, main: { "TST:1": 1 }, side: {}, basics: { Plains: 0, Island: 0, Swamp: 0, Mountain: 0, Forest: 0 } }] };
    expect(recycle(inDeck, ten, catalog, NOW)).toEqual({ ok: false, reason: "in-deck" });
  });

  it("finds ready-made selections from copies above 4", () => {
    const inv = { "TST:1": 9, "TST:2": 9, "TST:22": 30 }; // 5 + 5 spare commons, mythics skipped
    const picks = duplicateSelections(stocked(inv), catalog);
    expect(picks).toHaveLength(1);
    expect(Object.values(picks[0]).reduce((a, b) => a + b, 0)).toBe(10);
    expect(recycle(stocked(inv), picks[0], catalog, NOW).ok).toBe(true);
    expect(duplicateSelections(stocked({ "TST:1": 4 }), catalog)).toEqual([]);
  });
});

describe("edition completion bonus", () => {
  const everything = Object.fromEntries(Object.keys(catalog).map((key) => [key, 1]));

  it("pays 600 gold and 3 boosters once, not before the last card", () => {
    const almost = { ...everything };
    delete almost["TST:22"];
    expect(claimEditionBonuses(stocked(almost), catalog, ["TST"], NOW).claimed).toEqual([]);

    const done = claimEditionBonuses(stocked(everything), catalog, ["TST"], NOW);
    expect(done.claimed).toEqual(["TST"]);
    expect(done.save.gold).toBe(600);
    expect(done.save.sealedBoosters).toHaveLength(15);
    expect(done.save.claimedEditions).toEqual(["TST"]);
    const again = claimEditionBonuses(done.save, catalog, ["TST"], NOW);
    expect(again.claimed).toEqual([]);
    expect(again.save.gold).toBe(600);
  });

  it("counts a foil copy as owning the card", () => {
    const foil = { ...everything };
    delete foil["TST:1"];
    foil["TST:1:foil"] = 1;
    expect(claimEditionBonuses(stocked(foil), catalog, ["TST"], NOW).claimed).toEqual(["TST"]);
  });

  function stocked(inventory: Record<string, number>) {
    return withInventory(newSave(), inventory);
  }
});
