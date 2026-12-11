import { describe, expect, it } from "vitest";

import { OBJECTIVES, SAVE_SCHEMA_VERSION, type ObjectiveId } from "../config/campaignConfig";
import type { EnemyDeck } from "../core/enemyDeck";
import { migrateSave } from "../core/migrations";
import { drawObjectives, objectiveGold, objectiveProgress, objectiveWildcards, settleObjectives } from "../core/objectives";
import { computeMatchGold, finishQuickMatch, startQuickMatch } from "../core/quickMatch";
import { assertValidSave, createCampaignSave } from "../core/save";
import { claimSpoil, spoilOffer } from "../core/spoils";
import type { CampaignSave, MatchStats } from "../core/types";

const stats = (over: Partial<MatchStats> = {}): MatchStats => ({
  turns: 7,
  spellsCast: 8,
  bigSpellsCast: 2,
  lifeLost: 0,
  finalLife: 20,
  ...over,
});

const enemy: EnemyDeck = {
  setCode: "TST",
  colors: ["W", "U"],
  cards: [
    { key: "TST:1", name: "C1", rarity: "common" },
    { key: "TST:2", name: "C2", rarity: "common" },
    { key: "TST:10", name: "U1", rarity: "uncommon" },
    { key: "TST:20", name: "R1", rarity: "rare" },
    { key: "TST:21", name: "R2", rarity: "rare" },
    { key: "TST:22", name: "M1", rarity: "mythic" },
    { key: "TST:22", name: "M1", rarity: "mythic" },
  ],
  basics: { Plains: 9, Island: 8, Swamp: 0, Mountain: 0, Forest: 0 },
};

const fresh = (): CampaignSave =>
  createCampaignSave({ id: "s1", name: "Camp", startEdition: "TST", now: "2026-01-01T00:00:00.000Z", seed: 1 });
const started = (save = fresh()) =>
  startQuickMatch(save, { id: "g1", startedAt: "2026-01-02T10:00:00.000Z", difficulty: "Medium", deckId: "d1", deckName: "Deck", deckColors: 0, enemy });
const finish = (save: CampaignSave, result: "win" | "loss", s: MatchStats | null, abandoned = false) =>
  finishQuickMatch(save, { matchId: "g1", result, endedAt: "2026-01-02T10:30:00.000Z", day: "2026-01-02", abandoned, stats: s });

describe("drawObjectives", () => {
  it("is repeatable and always gives two objectives of different families", () => {
    for (let seed = 0; seed < 200; seed += 1) {
      const [first, second] = drawObjectives(seed);
      expect(drawObjectives(seed)).toEqual([first, second]);
      expect(OBJECTIVES[first].family).not.toBe(OBJECTIVES[second].family);
      expect(["easy", "medium"]).toContain(OBJECTIVES[first].level);
      expect(["medium", "hard"]).toContain(OBJECTIVES[second].level);
    }
  });

  it("reaches every objective over many seeds", () => {
    const seen = new Set<ObjectiveId>();
    for (let seed = 0; seed < 500; seed += 1) drawObjectives(seed).forEach((id) => seen.add(id));
    expect([...seen].sort()).toEqual(Object.keys(OBJECTIVES).sort());
  });
});

describe("objectiveProgress", () => {
  it("fast objectives are met only before the turn limit", () => {
    expect(objectiveProgress("fast8", stats({ turns: 7 })).state).toBe("met");
    expect(objectiveProgress("fast8", stats({ turns: 8 })).state).toBe("lost");
    expect(objectiveProgress("fast6", stats({ turns: 5 })).state).toBe("met");
  });

  it("counting objectives stay pending until the target and cap their display", () => {
    expect(objectiveProgress("big3", stats({ bigSpellsCast: 2 }))).toEqual({ current: 2, target: 3, state: "pending" });
    expect(objectiveProgress("big1", stats({ bigSpellsCast: 4 }))).toEqual({ current: 1, target: 1, state: "met" });
    expect(objectiveProgress("cast10", stats({ spellsCast: 9 })).state).toBe("pending");
    expect(objectiveProgress("cast6", stats({ spellsCast: 6 })).state).toBe("met");
  });

  it("finish objectives look at the final life", () => {
    expect(objectiveProgress("finish15", stats({ finalLife: 15 })).state).toBe("met");
    expect(objectiveProgress("finish15", stats({ finalLife: 14 })).state).toBe("pending");
  });

  it("flawless is lost after any damage, or when life is below the starting life", () => {
    expect(objectiveProgress("flawless", stats()).state).toBe("met");
    expect(objectiveProgress("flawless", stats({ lifeLost: 1, finalLife: 19 })).state).toBe("lost");
    expect(objectiveProgress("flawless", stats({ lifeLost: 0, finalLife: 18 })).state).toBe("lost");
  });
});

describe("settleObjectives", () => {
  const input = { objectives: ["cast6", "flawless"] as ObjectiveId[], seedText: "s1:g1" };

  it("pays only on a win", () => {
    const loss = settleObjectives({ ...input, result: "loss", stats: stats() });
    expect(loss.every((o) => !o.met && o.reward === null)).toBe(true);
    const win = settleObjectives({ ...input, result: "win", stats: stats() });
    expect(win.map((o) => o.met)).toEqual([true, true]);
    expect(objectiveGold(win)).toBe(60);
    expect(objectiveWildcards(win)).toHaveLength(1);
  });

  it("pays nothing without stats (an abandoned match)", () => {
    expect(settleObjectives({ ...input, result: "win", stats: null }).every((o) => !o.met)).toBe(true);
  });

  it("hard objectives pay a common or uncommon Wildcard, the same one every time", () => {
    const run = () => settleObjectives({ objectives: ["flawless"], result: "win", stats: stats(), seedText: "x" })[0].reward;
    expect(run()).toEqual(run());
    const rarities = new Set<string>();
    for (let i = 0; i < 100; i += 1) {
      const reward = settleObjectives({ objectives: ["flawless"], result: "win", stats: stats(), seedText: `t${i}` })[0].reward;
      rarities.add(reward && "wildcard" in reward ? reward.wildcard : "gold");
    }
    expect([...rarities].sort()).toEqual(["common", "uncommon"]);
  });
});

describe("computeMatchGold with objectives", () => {
  it("multiplies objective gold together with the rest and rounds once", () => {
    const gold = computeMatchGold({ result: "win", difficulty: "Hard", firstWinOfDay: false, objectiveGold: 180 });
    expect(gold).toMatchObject({ base: 270, objectives: 180, total: Math.round(450 * 1.1) });
  });
});

describe("spoilOffer", () => {
  it("offers up to three different cards, rarest first, never twice the same card", () => {
    const offer = spoilOffer(enemy, 5);
    expect(offer.map((c) => c.rarity).sort()).toEqual(["mythic", "rare", "rare"]);
    expect(new Set(offer.map((c) => c.key)).size).toBe(3);
  });

  it("is repeatable and breaks ties by seed", () => {
    expect(spoilOffer(enemy, 5)).toEqual(spoilOffer(enemy, 5));
    const rareChoices = new Set<string>();
    const manyRares: EnemyDeck = { ...enemy, cards: ["A", "B", "C", "D", "E"].map((n, i) => ({ key: `TST:${40 + i}`, name: n, rarity: "rare" as const })) };
    for (let seed = 0; seed < 50; seed += 1) rareChoices.add(spoilOffer(manyRares, seed).map((c) => c.key).join());
    expect(rareChoices.size).toBeGreaterThan(1);
  });

  it("offers fewer when the deck has fewer cards, and none for an empty deck", () => {
    expect(spoilOffer({ ...enemy, cards: enemy.cards.slice(0, 1) }, 1)).toHaveLength(1);
    expect(spoilOffer({ ...enemy, cards: [] }, 1)).toEqual([]);
  });
});

describe("match flow with objectives and spoils", () => {
  it("draws the objectives at the start and counts the match", () => {
    const save = started();
    expect(save.activeMatch?.objectives).toHaveLength(2);
    expect(save.quick.matchesStarted).toBe(1);
    expect(() => assertValidSave(save)).not.toThrow();
  });

  it("a win with objectives pays gold and Wildcards, and queues the spoil offer", () => {
    const save = started();
    const ids = save.activeMatch!.objectives;
    const out = finish(save, "win", stats({ turns: 3, spellsCast: 12, bigSpellsCast: 6, finalLife: 20 }));
    expect(out.record?.objectives.map((o) => o.id)).toEqual(ids);
    expect(out.record?.spoilsOffered).toBe(true);
    expect(out.save.pendingSpoils).toHaveLength(1);
    expect(out.save.pendingSpoils[0].matchId).toBe("g1");
    const goldOfObjectives = objectiveGold(out.record!.objectives);
    expect(out.record?.gold.objectives).toBe(goldOfObjectives);
    expect(out.save.gold).toBe(out.record!.gold.total);
    const won = objectiveWildcards(out.record!.objectives).length;
    const wallet = Object.values(out.save.wildcards).reduce((a, b) => a + b, 0);
    const before = Object.values(save.wildcards).reduce((a, b) => a + b, 0);
    expect(wallet - before).toBe(won);
    expect(() => assertValidSave(out.save)).not.toThrow();
  });

  it("a loss or an abandoned match pays no objectives and offers no spoils", () => {
    for (const out of [finish(started(), "loss", stats()), finish(started(), "win", null, true)]) {
      expect(out.record?.objectives.every((o) => !o.met)).toBe(true);
      expect(out.record?.gold.objectives).toBe(0);
      expect(out.save.pendingSpoils).toEqual([]);
      expect(out.record?.spoilsOffered).toBe(false);
    }
  });

  it("each match draws from a new seed", () => {
    const first = started();
    const settled = finish(first, "loss", null).save;
    const second = startQuickMatch(settled, { id: "g2", startedAt: "2026-01-03T10:00:00.000Z", difficulty: "Medium", deckId: "d1", deckName: "Deck", deckColors: 0, enemy });
    expect(second.quick.matchesStarted).toBe(2);
    expect(started(settled).activeMatch?.objectives).toEqual(second.activeMatch?.objectives);
  });
});

describe("claimSpoil", () => {
  const won = () => finish(started(), "win", stats()).save;

  it("gives one normal copy of the chosen card and drops the whole offer", () => {
    const save = won();
    const pick = save.pendingSpoils[0].options[0];
    const out = claimSpoil(save, "g1", pick.key, "2026-01-03T00:00:00.000Z");
    expect(out.ok && out.save.inventory[pick.key]).toBe((save.inventory[pick.key] ?? 0) + 1);
    expect(out.ok && out.save.pendingSpoils).toEqual([]);
  });

  it("refuses a card that was not offered or an unknown offer, and changes nothing", () => {
    const save = won();
    expect(claimSpoil(save, "g1", "TST:1", "x")).toEqual({ ok: false, reason: "not-offered" });
    expect(claimSpoil(save, "other", "TST:22", "x")).toEqual({ ok: false, reason: "no-offer" });
    expect(claimSpoil(save, "g1", "TST:22:foil", "x")).toEqual({ ok: false, reason: "not-offered" });
  });
});

describe("save v7", () => {
  it("migrates a v6 save with history and a match in progress", () => {
    const v7 = started();
    const done = finish(v7, "loss", null).save;
    const { pendingSpoils: _p, ...rest } = done;
    const oldRecord = { ...done.history[0], gold: { base: 60, firstWin: 0, multiplier: 1, total: 60 } } as Record<string, unknown>;
    delete oldRecord.objectives;
    delete oldRecord.spoilsOffered;
    const v6 = {
      ...rest,
      schemaVersion: 6,
      quick: { lastDifficulty: "Medium", enemiesDrawn: 1, lastFirstWinDay: "" },
      history: [oldRecord],
      activeMatch: { ...started().activeMatch, objectives: undefined },
    };
    const migrated = migrateSave(v6);
    expect(migrated.schemaVersion).toBe(SAVE_SCHEMA_VERSION);
    expect(migrated.quick).toMatchObject({ matchesStarted: 1 });
    expect(migrated.pendingSpoils).toEqual([]);
    expect((migrated.activeMatch as { objectives: unknown }).objectives).toEqual([]);
    expect(() => assertValidSave(migrated)).not.toThrow();
  });

  it("rejects broken spoil offers and objective ids", () => {
    const save = started();
    expect(() => assertValidSave({ ...save, pendingSpoils: [{ matchId: "g", options: [] }] })).toThrow();
    expect(() => assertValidSave({ ...save, pendingSpoils: [{ matchId: "g", options: [{ key: "A:1:foil", name: "x", rarity: "rare" }] }] })).toThrow();
    expect(() => assertValidSave({ ...save, activeMatch: { ...save.activeMatch, objectives: ["nope"] } })).toThrow();
  });
});
