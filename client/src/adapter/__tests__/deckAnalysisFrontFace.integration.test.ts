import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { beforeAll, describe, expect, it } from "vitest";
import initDraft from "@wasm/draft";

import { analyzeWorkspaceDeck, DraftAdapter, type DraftCardInstance } from "../draft-adapter";

/**
 * CR 712.8a: "While a double-faced card is outside the game or in a zone other
 * than the battlefield or stack, it has only the characteristics of its front
 * face." The deck builder's status, curve and Deck Stats read
 * `analyzeWorkspaceDeck`; this runs that call over the real draft engine and
 * the real card records for Bala Ged Recovery // Bala Ged Sanctuary (front a
 * {2}{G} Sorcery, back a Land). A Cube import keeps the name it was given, so
 * a copy may carry either face's name. The card export is a gitignored build
 * output, so the suite self-skips when it is absent.
 */
const WASM_PATH = resolve(__dirname, "../../wasm/draft_wasm_bg.wasm");
const CARD_DATA_PATH = resolve(__dirname, "../../../public/card-data.json");
const INPUTS_PRESENT = existsSync(WASM_PATH) && existsSync(CARD_DATA_PATH);
const FACES = ["bala ged recovery", "bala ged sanctuary"];

function copyNamed(name: string): DraftCardInstance {
  return {
    instance_id: `cube-${name}`,
    name,
    set_code: "CUBE",
    collector_number: "1",
    rarity: "cube",
    colors: [],
    cmc: 0,
    type_line: "",
  };
}

describe.skipIf(!INPUTS_PRESENT)("the Deck analysis of a double-faced card", () => {
  beforeAll(async () => {
    await initDraft({ module_or_path: await WebAssembly.compile(await readFile(WASM_PATH)) });
    const corpus = JSON.parse(await readFile(CARD_DATA_PATH, "utf8")) as Record<string, unknown>;
    const records = Object.fromEntries(FACES.map((key) => [key, corpus[key]]));
    expect(Object.values(records).every(Boolean)).toBe(true);
    await new DraftAdapter().loadCardDatabase(new TextEncoder().encode(JSON.stringify(records)));
  }, 120_000);

  it.each(["Bala Ged Recovery", "Bala Ged Sanctuary"])(
    "counts a copy named %s as one mana-value-3 sorcery with one green symbol",
    async (name) => {
      const analysis = await analyzeWorkspaceDeck({
        physical_deck: [copyNamed(name)],
        virtual_deck: [],
        authorized_addition_names: [],
      });
      const statistics = analysis.statistics;
      expect(statistics).not.toBeNull();
      expect(statistics?.lands).toBe(0);
      expect(statistics?.spells).toBe(1);
      expect(statistics?.curve).toEqual([0, 0, 0, 1, 0, 0, 0]);
      expect(statistics?.color_pips).toEqual([0, 0, 0, 0, 1]);
      expect(statistics?.type_rows.find((row) => row.core_type === "Sorcery")?.count).toBe(1);
      expect(statistics?.type_rows.find((row) => row.core_type === "Land")?.count ?? 0).toBe(0);
    },
  );
});
