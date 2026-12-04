import { existsSync } from "node:fs";
import { readFile } from "node:fs/promises";
import { resolve } from "node:path";
import { beforeAll, describe, expect, it } from "vitest";

import init, { commanderCandidates, inferCommander, isCardCommanderEligibleForFormat, load_card_database } from "@wasm/engine";
import { detectAndParseDeck, expandParsedDeck, removeCommandersFromMain } from "../deckParser";

const WASM_PATH = resolve(__dirname, "../../wasm/engine_wasm_bg.wasm");
const CARD_DATA_PATH = resolve(__dirname, "../../../public/card-data.json");
const INPUTS_PRESENT = existsSync(WASM_PATH) && existsSync(CARD_DATA_PATH);

describe.skipIf(!INPUTS_PRESENT)("commander candidates over the real engine", () => {
  beforeAll(async () => {
    const module = await WebAssembly.compile(await readFile(WASM_PATH));
    await init({ module_or_path: module });
    load_card_database(await readFile(CARD_DATA_PATH, "utf8"));
  }, 300_000);

  it("decodes both compositions, returns an empty array and rejects an invalid composition", () => {
    const name = "Rograkh, Son of Rohgahh";
    const request = {
      ...expandParsedDeck({
        main: [
          { name, count: 1, sourcePrinting: { setCode: "cmr", collectorNumber: "197" } },
          { name, count: 1, sourcePrinting: { setCode: "cmr", collectorNumber: "575" } },
        ],
        sideboard: [],
        commander: [name],
      }),
      selected_format: "CommanderDraft",
    };
    expect(commanderCandidates(request, "commanders-inside")).toEqual([name]);
    expect(commanderCandidates(request, "commanders-outside")).toEqual([]);
    expect(() => commanderCandidates(request, "invalid")).toThrow(/Invalid commander deck composition/);
  });

  it("preserves the single-card format eligibility export", () => {
    expect(isCardCommanderEligibleForFormat("Isamaru, Hound of Konda", "Commander")).toBe(true);
    expect(isCardCommanderEligibleForFormat("The One Ring", "Commander")).toBe(false);
  });

  const isamaru = { name: "Isamaru, Hound of Konda", count: 1 };
  const plains = (count: number) => ({ name: "Plains", count });

  it("returns the exact inferred name or literal null", () => {
    expect(inferCommander([isamaru, plains(99)])).toBe(isamaru.name);
    expect(inferCommander([isamaru, plains(100)])).toBeNull();
  });

  const countedBlackFiller = [
    { name: "Relentless Rats", count: 58 },
    { name: "Swamp", count: 40 },
  ];

  it("infers the printed Minstrel and declines the competing two-copy import", () => {
    const name = "The Wandering Minstrel";
    const unmarked = detectAndParseDeck(`Deck\n1 ${name} (FIN) 403 *F*\n50 Forest\n49 Island`);
    const input = unmarked.main.map(({ name, count }) => ({ name, count }));
    const answer = inferCommander(input);
    expect(answer).toBe(name);
    const promoted = removeCommandersFromMain({ ...unmarked, commander: [answer!] });
    expect(promoted.commander).toEqual([{
      name, sourcePrinting: { setCode: "fin", collectorNumber: "403" }, finishIntent: "foil",
    }]);
    expect(JSON.stringify(promoted.main)).toBe('[{"count":50,"name":"Forest"},{"count":49,"name":"Island"}]');
    const competing = detectAndParseDeck(`Deck\n1 ${name} (FIN) 403 *F*\n1 ${name} (FIN) 249\n49 Forest\n49 Island`);
    expect(inferCommander(competing.main.map(({ name, count }) => ({ name, count })))).toBeNull();
  });

  it("uses the selected Pauper Commander predicate for a counted deck", () => {
    const gollum = { name: "Gollum, Silent Slinker", count: 1 };
    const sengir = { name: "Sengir Vampire", count: 1 };
    const rows = [gollum, sengir, ...countedBlackFiller];
    expect(inferCommander(rows)).toBe(gollum.name);
    expect(inferCommander(rows, "PauperCommander")).toBe(sengir.name);
    expect(() => inferCommander(rows, "invalid")).toThrow(/Invalid commander inference request/);
  });

  it("skips a pairing-only Background when inferring a single commander", () => {
    const agent = { name: "Agent of the Shadow Thieves", count: 1 };
    const sarevok = { name: "Sarevok, Deathbringer", count: 1 };
    expect(isCardCommanderEligibleForFormat(agent.name, "Commander")).toBe(true);
    expect(inferCommander([agent, sarevok, ...countedBlackFiller])).toBe(sarevok.name);
    expect(inferCommander([agent, countedBlackFiller[0], { name: "Swamp", count: 41 }])).toBeNull();
  });

  it("decodes oversized integer-valued numbers without narrowing the total", () => {
    for (const count of [4294967296, 9007199254740994]) {
      expect(inferCommander([plains(count)])).toBeNull();
    }
    for (const count of [2 ** 32 + 99, Number.MAX_SAFE_INTEGER, 2 ** 64, Infinity]) {
      expect(inferCommander([isamaru, plains(count)])).toBeNull();
    }
  });

  it.each(["99", 99.5, -1, NaN])("rejects malformed count %s", (count) => {
    const malformed = [{ name: "Plains", count }] as ReturnType<typeof plains>[];
    expect(() => inferCommander(malformed)).toThrow(/Invalid commander inference request/);
  });
});
