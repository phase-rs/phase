import { readFileSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { beforeAll, describe, expect, it } from "vitest";
import initDraft, { load_card_database, project_pool_listing } from "@wasm/draft";

import type { DraftCardInstance, PoolListingProjection, PoolListingRequest } from "../draft-adapter";

/**
 * Real-WASM proof for `project_pool_listing`'s database handoff:
 * - Loads verbatim printed card export records from the committed engine
 *   integration fixture (`Serra Angel`, `Valki, God of Lies`, and
 *   `Tibalt, Cosmic Impostor` as separate records sharing one Oracle ID).
 * - Searches a query that exists ONLY in a card's Oracle text (`vigilance`,
 *   absent from Serra Angel's name and type line), so the test fails if WASM
 *   stops passing `CARD_DB` into `draft_core::view::project_pool_listing`.
 * - Searches an alternate-face type line (`planeswalker`) on Valki, God of Lies
 *   // Tibalt, Cosmic Impostor, whose displayed pool type line is only
 *   `Legendary Creature — God` (CR 712.8).
 */
const FIXTURE_DIR = resolve(__dirname, "../../../../crates/engine/tests/fixtures/integration_cards");

function fixtureCardRecords(names: readonly string[]): Record<string, unknown> {
  return Object.fromEntries(names.map((name) => {
    const key = name.toLowerCase();
    const rows = readFileSync(resolve(FIXTURE_DIR, `${key[0]}.jsonl`), "utf8");
    const entry = rows.split("\n").find((row) => row.startsWith(`{"key":"${key}",`));
    if (!entry) throw new Error(`No printed card fixture for ${name}`);
    const { card } = JSON.parse(entry) as { card: unknown };
    return [key, card] as const;
  }));
}

const POOL: DraftCardInstance[] = [
  {
    instance_id: "serra-1",
    name: "Serra Angel",
    set_code: "TST",
    collector_number: "1",
    rarity: "uncommon",
    colors: ["W"],
    cmc: 5,
    type_line: "Creature — Angel",
  },
  {
    instance_id: "valki-1",
    name: "Valki, God of Lies",
    set_code: "KHM",
    collector_number: "114",
    rarity: "mythic",
    colors: ["B"],
    cmc: 2,
    type_line: "Legendary Creature — God",
  },
];

const CARD_DB_FIXTURE = JSON.stringify(
  fixtureCardRecords(["Serra Angel", "Valki, God of Lies", "Tibalt, Cosmic Impostor"]),
);

function search(query: string): PoolListingProjection {
  const request: PoolListingRequest = {
    grouping: "type",
    order: null,
    filter: { query, types: [], colors: [], rarities: [], mana_value: null },
  };
  return project_pool_listing(JSON.stringify(POOL), JSON.stringify(request)) as PoolListingProjection;
}

describe("project_pool_listing real-WASM database handoff", () => {
  beforeAll(async () => {
    const wasm = await readFile(resolve(__dirname, "../../wasm/draft_wasm_bg.wasm"));
    await initDraft({ module_or_path: await WebAssembly.compile(wasm) });
  });

  it("matches Oracle-only queries and alternate-face type lines once the WASM card database is loaded", () => {
    // Before loading the card database, neither Oracle-only text nor the back-face type line matches.
    expect(search("vigilance").matching).toBe(0);
    expect(search("planeswalker").matching).toBe(0);

    expect(load_card_database(new TextEncoder().encode(CARD_DB_FIXTURE))).toBeGreaterThanOrEqual(3);

    const vigilance = search("vigilance");
    expect(vigilance.matching).toBe(1);
    expect(vigilance.groups.flatMap((group) => group.instance_ids)).toEqual(["serra-1"]);

    const planeswalker = search("planeswalker");
    expect(planeswalker.matching).toBe(1);
    expect(planeswalker.groups.flatMap((group) => group.instance_ids)).toEqual(["valki-1"]);
  });
});
