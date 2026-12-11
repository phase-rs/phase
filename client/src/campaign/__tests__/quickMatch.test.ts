import { describe, expect, it } from "vitest";

import { DIFFICULTY_GOLD_MULTIPLIER, QUICK_MATCH, SAVE_SCHEMA_VERSION } from "../config/campaignConfig";
import { migrateSave } from "../core/migrations";
import {
  computeMatchGold,
  drawEnemySeed,
  expireStaleMatch,
  finishQuickMatch,
  startQuickMatch,
} from "../core/quickMatch";
import { assertValidSave, createCampaignSave } from "../core/save";
import type { CampaignSave } from "../core/types";
import type { EnemyDeck } from "../core/enemyDeck";

const enemy: EnemyDeck = {
  setCode: "TST",
  colors: ["W", "U"],
  cards: [{ key: "TST:1", name: "C1", rarity: "common" }],
  basics: { Plains: 9, Island: 8, Swamp: 0, Mountain: 0, Forest: 0 },
};

const fresh = (): CampaignSave =>
  createCampaignSave({ id: "s1", name: "Camp", startEdition: "TST", now: "2026-01-01T00:00:00.000Z", seed: 1 });

const started = (save = fresh(), difficulty: "Medium" | "Hard" | "VeryEasy" = "Medium", at = "2026-01-02T10:00:00.000Z") =>
  startQuickMatch(save, { id: "g1", startedAt: at, difficulty, deckId: "d1", deckName: "My deck", deckColors: 0, enemy });

describe("computeMatchGold", () => {
  it("pays 270 for a win and 60 for a loss on Medium", () => {
    expect(computeMatchGold({ result: "win", difficulty: "Medium", firstWinOfDay: false }).total).toBe(270);
    expect(computeMatchGold({ result: "loss", difficulty: "Medium", firstWinOfDay: false }).total).toBe(60);
  });

  it("adds 1200 for the first win of the day and multiplies everything", () => {
    const gold = computeMatchGold({ result: "win", difficulty: "Hard", firstWinOfDay: true });
    expect(gold).toEqual({ base: 270, firstWin: 1200, objectives: 0, multiplier: 1.1, total: Math.round(1470 * 1.1) });
  });

  it("never gives the first-win bonus to a loss and uses the difficulty table", () => {
    const gold = computeMatchGold({ result: "loss", difficulty: "VeryEasy", firstWinOfDay: true });
    expect(gold.firstWin).toBe(0);
    expect(gold.total).toBe(Math.round(60 * DIFFICULTY_GOLD_MULTIPLIER.VeryEasy));
  });
});

describe("drawEnemySeed", () => {
  it("is deterministic per save and counter, and changes on the next draw", () => {
    const save = fresh();
    const a = drawEnemySeed(save);
    expect(drawEnemySeed(save).seed).toBe(a.seed);
    expect(a.save.quick.enemiesDrawn).toBe(1);
    expect(drawEnemySeed(a.save).seed).not.toBe(a.seed);
  });
});

describe("startQuickMatch / finishQuickMatch", () => {
  it("records the match in progress and the chosen difficulty before the game begins", () => {
    const save = started(fresh(), "Hard");
    expect(save.activeMatch?.id).toBe("g1");
    expect(save.quick.lastDifficulty).toBe("Hard");
  });

  it("pays a win once, clears the match and adds a history record", () => {
    const { save, record } = finishQuickMatch(started(), {
      matchId: "g1", result: "win", endedAt: "2026-01-02T10:30:00.000Z", day: "2026-01-02", abandoned: false, stats: null,
    });
    expect(save.gold).toBe(1470);
    expect(save.activeMatch).toBeNull();
    expect(save.quick.lastFirstWinDay).toBe("2026-01-02");
    expect(save.history).toHaveLength(1);
    expect(record?.gold.total).toBe(1470);
  });

  it("settling the same match twice changes nothing", () => {
    const input = { matchId: "g1", result: "win" as const, endedAt: "2026-01-02T10:30:00.000Z", day: "2026-01-02", abandoned: false, stats: null };
    const once = finishQuickMatch(started(), input).save;
    const again = finishQuickMatch(once, input);
    expect(again.save).toBe(once);
    expect(again.record).toBeNull();
  });

  it("ignores a result for a different game id", () => {
    const save = started();
    const out = finishQuickMatch(save, { matchId: "other", result: "win", endedAt: "2026-01-02T10:30:00.000Z", day: "2026-01-02", abandoned: false, stats: null });
    expect(out.save).toBe(save);
  });

  it("gives the first-win bonus only once per local day", () => {
    const base = { result: "win" as const, abandoned: false, stats: null };
    let save = finishQuickMatch(started(), { ...base, matchId: "g1", endedAt: "2026-01-02T10:30:00.000Z", day: "2026-01-02" }).save;
    save = startQuickMatch(save, { id: "g2", startedAt: "2026-01-02T11:00:00.000Z", difficulty: "Medium", deckId: "d1", deckName: "My deck", deckColors: 0, enemy });
    save = finishQuickMatch(save, { ...base, matchId: "g2", endedAt: "2026-01-02T11:30:00.000Z", day: "2026-01-02" }).save;
    expect(save.gold).toBe(1470 + 270);
    save = startQuickMatch(save, { id: "g3", startedAt: "2026-01-03T11:00:00.000Z", difficulty: "Medium", deckId: "d1", deckName: "My deck", deckColors: 0, enemy });
    save = finishQuickMatch(save, { ...base, matchId: "g3", endedAt: "2026-01-03T11:30:00.000Z", day: "2026-01-03" }).save;
    expect(save.gold).toBe(1470 + 270 + 1470);
  });

  it("an abandoned match pays the loss gold and is flagged", () => {
    const { save, record } = finishQuickMatch(started(), {
      matchId: "g1", result: "loss", endedAt: "2026-01-02T10:05:00.000Z", day: "2026-01-02", abandoned: true, stats: null,
    });
    expect(save.gold).toBe(QUICK_MATCH.lossGold);
    expect(record?.abandoned).toBe(true);
  });

  it("keeps only the newest history entries, newest first", () => {
    let save = fresh();
    for (let n = 0; n < QUICK_MATCH.historyLimit + 5; n += 1) {
      save = startQuickMatch(save, { id: `g${n}`, startedAt: "2026-01-02T10:00:00.000Z", difficulty: "Medium", deckId: "d1", deckName: "My deck", deckColors: 0, enemy });
      save = finishQuickMatch(save, { matchId: `g${n}`, result: "loss", endedAt: "2026-01-02T10:10:00.000Z", day: "2026-01-02", abandoned: false, stats: null }).save;
    }
    expect(save.history).toHaveLength(QUICK_MATCH.historyLimit);
    expect(save.history[0].id).toBe(`g${QUICK_MATCH.historyLimit + 4}`);
  });
});

describe("expireStaleMatch", () => {
  it("counts a match left for more than 3 hours as an abandoned loss", () => {
    const out = expireStaleMatch(started(), "2026-01-02T13:00:01.000Z", "2026-01-02");
    expect(out.activeMatch).toBeNull();
    expect(out.history[0]).toMatchObject({ result: "loss", abandoned: true });
    expect(out.gold).toBe(60);
  });

  it("waits for a match that is still within the window", () => {
    const save = started();
    expect(expireStaleMatch(save, "2026-01-02T12:59:00.000Z", "2026-01-02")).toBe(save);
  });
});

describe("save v6", () => {
  it("migrates a v5 save without losing anything", () => {
    const v6 = fresh();
    const { quick: _q, activeMatch: _a, history: _h, ...rest } = v6;
    const migrated = migrateSave({ ...rest, schemaVersion: 5 });
    expect(migrated.schemaVersion).toBe(SAVE_SCHEMA_VERSION);
    expect(migrated.quick).toEqual({ lastDifficulty: "Medium", enemiesDrawn: 0, lastFirstWinDay: "", matchesStarted: 0 });
    expect(migrated.activeMatch).toBeNull();
    expect(migrated.history).toEqual([]);
    expect(() => assertValidSave(migrated)).not.toThrow();
  });

  it("accepts a save with a match in progress and rejects a broken one", () => {
    expect(() => assertValidSave(started())).not.toThrow();
    expect(() => assertValidSave({ ...started(), activeMatch: { id: "" } })).toThrow();
    expect(() => assertValidSave({ ...fresh(), quick: { lastDifficulty: "Nope", enemiesDrawn: 0, lastFirstWinDay: "", matchesStarted: 0 } })).toThrow();
  });
});
