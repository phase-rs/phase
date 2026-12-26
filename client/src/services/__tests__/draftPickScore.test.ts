import { describe, expect, it } from "vitest";

import { rankDraftPicks, scoreDraftPick, type DraftScoreCard } from "../draftPickScore";

const greenPool: DraftScoreCard[] = [
  { name: "Llanowar Elves", rarity: "common", colors: ["G"], cmc: 1, type_line: "Creature — Elf Druid" },
  { name: "Grizzly Bears", rarity: "common", colors: ["G"], cmc: 2, type_line: "Creature — Bear" },
  { name: "Giant Growth", rarity: "common", colors: ["G"], cmc: 1, type_line: "Instant" },
  { name: "Hill Giant", rarity: "common", colors: ["G"], cmc: 4, type_line: "Creature — Giant" },
];

describe("draftPickScore", () => {
  it("returns a deterministic finite score in [0, 10] with a reason", () => {
    const card: DraftScoreCard = { name: "Test Bomb", rarity: "mythic", colors: ["R"], cmc: 3, type_line: "Creature — Dragon" };
    const a = scoreDraftPick(card, []);
    const b = scoreDraftPick(card, []);
    expect(a).toEqual(b);
    expect(a.score).toBeGreaterThanOrEqual(0);
    expect(a.score).toBeLessThanOrEqual(10);
    expect(a.reason.length).toBeGreaterThan(0);
    expect(["A", "B", "C", "D", "avoid"]).toContain(a.grade);
  });

  it("handles cards with missing cmc/colors/type without NaN", () => {
    const score = scoreDraftPick({ name: "Weird Card", rarity: "common" }, []);
    expect(Number.isFinite(score.score)).toBe(true);
    expect(score.grade).toBeTruthy();
    const blank = scoreDraftPick({ name: "Blank", rarity: "unknown-rarity", colors: [], cmc: null, type_line: null }, []);
    expect(Number.isFinite(blank.score)).toBe(true);
  });

  it("ranks an on-color common above an off-color common once colors are established", () => {
    const onColor: DraftScoreCard = { name: "Green Bear", rarity: "common", colors: ["G"], cmc: 2, type_line: "Creature — Bear" };
    const offColor: DraftScoreCard = { name: "Blue Merfolk", rarity: "common", colors: ["U"], cmc: 2, type_line: "Creature — Merfolk" };
    expect(scoreDraftPick(onColor, greenPool).score).toBeGreaterThan(scoreDraftPick(offColor, greenPool).score);
    expect(scoreDraftPick(offColor, greenPool).reason).toMatch(/Off-color/);
  });

  it("makes rarity a small factor: a cheap common can outrank an expensive rare", () => {
    const rare: DraftScoreCard = { name: "Rare Dragon", rarity: "rare", colors: ["R"], cmc: 4, type_line: "Creature — Dragon" };
    const common: DraftScoreCard = { name: "Common Bear", rarity: "common", colors: ["R"], cmc: 2, type_line: "Creature — Bear" };
    expect(scoreDraftPick(common, []).score).toBeGreaterThan(scoreDraftPick(rare, []).score);
  });

  it("prefers cheap interaction over a clunky expensive card", () => {
    const removal: DraftScoreCard = { name: "Cheap Removal", rarity: "common", colors: ["B"], cmc: 2, type_line: "Instant" };
    const rare: DraftScoreCard = { name: "Rare Dragon", rarity: "rare", colors: ["B"], cmc: 6, type_line: "Creature — Dragon" };
    expect(scoreDraftPick(removal, []).score).toBeGreaterThan(scoreDraftPick(rare, []).score);
    expect(scoreDraftPick(removal, []).reason).toMatch(/Cheap interaction/);
  });

  it("rewards a missing 2-drop curve slot over a clunky 5-drop", () => {
    const pool: DraftScoreCard[] = Array.from({ length: 4 }, (_, i) => ({
      name: `Green 3-drop ${i}`,
      rarity: "common",
      colors: ["G"],
      cmc: 3,
      type_line: "Creature — Elf",
    }));
    const twoDrop: DraftScoreCard = { name: "Green Bear", rarity: "common", colors: ["G"], cmc: 2, type_line: "Creature — Bear" };
    const fiveDrop: DraftScoreCard = { name: "Green Wurm", rarity: "common", colors: ["G"], cmc: 5, type_line: "Creature — Wurm" };
    const two = scoreDraftPick(twoDrop, pool);
    const five = scoreDraftPick(fiveDrop, pool);
    expect(two.score).toBeGreaterThan(five.score);
    expect(two.reason).toMatch(/2-drop/);
  });

  it("rankDraftPicks orders best first and keeps ties in input order", () => {
    const pack: DraftScoreCard[] = [
      { name: "Common A", rarity: "common", colors: ["G"], cmc: 3, type_line: "Creature" },
      { name: "Rare B", rarity: "rare", colors: ["G"], cmc: 2, type_line: "Creature" },
      { name: "Common C", rarity: "common", colors: ["G"], cmc: 3, type_line: "Creature" },
    ];
    const ranked = rankDraftPicks(pack, greenPool);
    expect(ranked[0].name).toBe("Rare B");
    expect(ranked.map((row) => row.name)).toHaveLength(3);
    const a = ranked.find((row) => row.name === "Common A")!;
    const c = ranked.find((row) => row.name === "Common C")!;
    expect(a.score).toBe(c.score);
    expect(ranked.indexOf(a)).toBeLessThan(ranked.indexOf(c));
  });
});
