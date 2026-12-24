import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

import { describe, expect, it } from "vitest";

/**
 * WASM linear memory over the real card database, through the production
 * bytes export. No CI job runs this file. Run it by hand with
 * `cd client && pnpm exec vitest run --config vitest.integration.config.ts
 * --coverage.enabled=false
 * src/adapter/__tests__/cardDatabaseMemory.integration.test.ts`. Both inputs
 * it needs are gitignored build outputs, so the suite self-skips when they are
 * absent.
 *
 * Linear memory never shrinks, so the size after the load is also the load's
 * peak. The figures depend on the build profile: `./scripts/build-wasm.sh`
 * with no argument builds `wasm-dev`.
 */

const WASM_PATH = resolve(__dirname, "../../wasm/engine_wasm_bg.wasm");
const CARD_DATA_PATH = resolve(__dirname, "../../../public/card-data.json");
const INPUTS_PRESENT = existsSync(WASM_PATH) && existsSync(CARD_DATA_PATH);

const MIB = 2 ** 20;

describe.skipIf(!INPUTS_PRESENT)("card database memory — over the real engine", () => {
  it("loads the corpus in under three times its size and searches it without growing", async () => {
    const wasm = await import("@wasm/engine");
    const module = await WebAssembly.compile(await readFile(WASM_PATH));
    const { memory } = await wasm.default({ module_or_path: module });
    const cardData = await readFile(CARD_DATA_PATH);
    const inputBytes = cardData.byteLength;

    const before = memory.buffer.byteLength;
    const count = wasm.load_card_database(cardData);
    const afterLoad = memory.buffer.byteLength;
    const loadGrowth = afterLoad - before;
    console.info(
      `card database memory: input ${inputBytes} B (${(inputBytes / MIB).toFixed(1)} MiB), ${count} cards; `
        + `before ${before} B, after load ${afterLoad} B; growth ${loadGrowth} B `
        + `(${(loadGrowth / MIB).toFixed(1)} MiB) = ${(loadGrowth / inputBytes).toFixed(3)}x input`,
    );

    expect(count).toBeGreaterThan(10_000);
    expect(loadGrowth).toBeLessThan(3 * inputBytes);

    const queries = [
      { text: "creature" },
      { type_line: "Elf" },
      { text: "draw a card", limit: 500 },
    ];
    for (const query of queries) {
      const { total } = wasm.search_cards_js(query) as { total: number };
      expect(total, JSON.stringify(query)).toBeGreaterThan(100);
    }
    const searchGrowth = memory.buffer.byteLength - afterLoad;
    console.info(
      `card database memory: search growth ${searchGrowth} B (${(searchGrowth / MIB).toFixed(1)} MiB) `
        + `= ${(searchGrowth / inputBytes).toFixed(3)}x input`,
    );

    expect(searchGrowth).toBeLessThan(0.1 * inputBytes);
  }, 300_000);
});
