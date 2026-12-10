import { existsSync, readFileSync, writeFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";
import { buildEligibilityReport, renderEligibilityReport } from "../core/eligibilityReport";
import type { LimitedSetPool } from "../core/limitedPool";
import { testPool } from "./fixtures";

describe("buildEligibilityReport", () => {
  it("counts by rarity and flags cards no sheet can produce", () => {
    const pool = testPool();
    pool.prints = [
      ...pool.sheets.common.cards.map((c) => ({ ...c, booster_eligible: true })),
      { name: "Orphan", set_code: "TST", collector_number: "99", rarity: "rare", booster_eligible: false },
    ];
    const [row] = buildEligibilityReport({ TST: pool });
    expect(row.total).toBe(pool.sheets.common.cards.length + 1);
    expect(row.byRarity.rare).toBe(1);
    expect(row.unobtainable.map((c) => c.name)).toEqual(["Orphan"]);
    expect(renderEligibilityReport([row], "2026-01-01")).toContain("| TST | Test Set |");
  });
});

// Real-data report: only runs on demand because draft-pools.json is generated, not versioned.
const REAL = resolve(__dirname, "../../../public/draft-pools.json");
describe.skipIf(!process.env.CAMPANHA_RELATORIO || !existsSync(REAL))("relatório real", () => {
  it("escreve docs/campanha-elegiveis.md", () => {
    const pools = JSON.parse(readFileSync(REAL, "utf8")) as Record<string, LimitedSetPool>;
    const md = renderEligibilityReport(buildEligibilityReport(pools), new Date().toISOString().slice(0, 10));
    writeFileSync(resolve(__dirname, "../../../../docs/campanha-elegiveis.md"), md);
  });
});
