import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";

import { beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

import init, { evaluate_deck_compatibility_js, load_card_database } from "@wasm/engine";

/**
 * End-to-end draft card support lookup against the real WASM engine and
 * exported `card-data.json`. Verifies that:
 * - Agent of Acquisitions (unimplemented draft clauses) is reported unsupported
 *   with its census gap reason;
 * - Cogwork Librarian (implemented `DraftEffect::AdditionalPick`) is reported
 *   supported with no warning;
 * - Shock is reported supported.
 *
 * Integration lane — mirrors `deckCompatibility.integration.test.ts`. Run by
 * hand with `cd client && pnpm exec vitest run --config vitest.integration.config.ts
 * --coverage.enabled=false src/services/__tests__/cardSupport.integration.test.ts`
 * once WASM and `public/card-data.json` are built.
 */
const WASM_PATH = resolve(__dirname, "../../wasm/engine_wasm_bg.wasm");
const CARD_DATA_PATH = resolve(__dirname, "../../../public/card-data.json");
const INPUTS_PRESENT = existsSync(WASM_PATH) && existsSync(CARD_DATA_PATH);

const adapterStub = vi.hoisted(() => ({
  cardDbLoaded: true,
  checkDeckCompatibility: vi.fn(),
}));

vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => adapterStub,
}));

describe.skipIf(!INPUTS_PRESENT)("cardSupport — real engine verdict", () => {
  beforeAll(async () => {
    const bytes = await readFile(WASM_PATH);
    const module = await WebAssembly.compile(bytes);
    await init({ module_or_path: module });
    load_card_database(await readFile(CARD_DATA_PATH));
    adapterStub.checkDeckCompatibility.mockImplementation(
      async (request: unknown) => evaluate_deck_compatibility_js(request),
    );
  }, 300_000);

  beforeEach(async () => {
    const { resetCardSupportCache } = await import("../cardSupport");
    resetCardSupportCache();
  });

  it("reports Agent of Acquisitions' gap details and keeps Cogwork Librarian and Shock supported", async () => {
    const { lookupCardSupport } = await import("../cardSupport");

    const [agent, librarian, shock] = await Promise.all([
      lookupCardSupport("Agent of Acquisitions"),
      lookupCardSupport("Cogwork Librarian"),
      lookupCardSupport("Shock"),
    ]);

    expect(agent.status).toBe("unsupported");
    if (agent.status === "unsupported") {
      expect(agent.card.gaps).toContain("Misparse:missing_effect");
      expect(agent.card.gap_details?.[0]?.source_text).toContain(
        "Instead of drafting a card from a booster pack",
      );
    }
    expect(librarian).toEqual({ status: "supported" });
    expect(shock).toEqual({ status: "supported" });
  }, 300_000);
});
