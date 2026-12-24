import { existsSync, readFileSync } from "node:fs";
import { resolve } from "node:path";
import { describe, expect, it } from "vitest";

import { parseDeckImportLink } from "../deckImportLink";

const link = (list: string, rest = "") => `import=${encodeURIComponent(list)}${rest}`;
const list = "4 Lightning Bolt\n20 Mountain";

describe("parseDeckImportLink", () => {
  it("parses every parameter", () => {
    expect(parseDeckImportLink(link(list, "&play=ai&difficulty=Hard&format=Modern&opponent=random&start=now"))).toEqual({
      text: list,
      launch: { difficulty: "Hard", format: "Modern", opponent: "Random", confirmation: "Immediate" },
    });
  });

  it("defaults a play link to Medium, no format, a Random opponent and the dialog", () => {
    expect(parseDeckImportLink(link(list, "&play=ai"))).toEqual({
      text: list,
      launch: { difficulty: "Medium", format: null, opponent: "Random", confirmation: "Dialog" },
    });
  });

  it.each([
    ["CEDH", "Medium"],
    ["Impossible", "Medium"],
    ["VeryHard", "VeryHard"],
  ])("reads difficulty=%s as %s", (difficulty, expected) => {
    expect(parseDeckImportLink(link(list, `&play=ai&difficulty=${difficulty}`))?.launch?.difficulty).toBe(expected);
  });

  it.each([
    ["Planechase", null],
    ["PlanechaseCommander", null],
    ["TwoHeadedGiantCommander", null],
    ["Momir", null],
    ["FreeForAll", null],
    ["Custom:5", null],
    ["Bogus", null],
    ["Commander", "Commander"],
    ["Oathbreaker", "Oathbreaker"],
    ["Modern", "Modern"],
  ])("reads format=%s as %s", (format, expected) => {
    expect(parseDeckImportLink(link(list, `&play=ai&format=${encodeURIComponent(format)}`))?.launch?.format).toBe(expected);
  });

  it.each(["pinned", "random"])("reads opponent=%s as Random", (opponent) => {
    expect(parseDeckImportLink(link(list, `&play=ai&opponent=${opponent}`))?.launch?.opponent).toBe("Random");
  });

  it.each([
    ["no play", ""],
    ["play=human", "&play=human"],
    ["start=now without play=ai", "&start=now"],
  ])("reads %s as import only", (_label, rest) => {
    expect(parseDeckImportLink(link(list, rest))).toEqual({ text: list, launch: null });
  });

  it.each([
    ["a".repeat(8192), true],
    ["a".repeat(8193), false],
    ["é".repeat(4096), true],
    ["é".repeat(4097), false],
  ])("caps the list at 8192 UTF-8 bytes (%#)", (text, accepted) => {
    expect(parseDeckImportLink(link(text, "&play=ai"))?.text ?? null).toBe(accepted ? text : null);
  });

  it.each(["import=", "import=%20%0A", "play=ai"])("rejects a blank or missing list: %s", (fragment) => {
    expect(parseDeckImportLink(fragment)).toBeNull();
  });

  it("never throws on a malformed percent escape", () => {
    expect(parseDeckImportLink("import=1%20Sol%20Ring%ZZ%&play=ai")).toMatchObject({
      text: "1 Sol Ring%ZZ%",
      launch: { confirmation: "Dialog" },
    });
  });

  it("decodes a raw + as a space (producers must encodeURIComponent)", () => {
    expect(parseDeckImportLink("import=+2%20Mace")?.text).toBe(" 2 Mace");
  });

  const hostile = [
    "+2 Mace",
    "R&D's Secret Lair",
    "Fire // Ice",
    "Ratonhnhaké꞉ton",
    "// 🔥 #1 100% = sure&play=human",
  ];

  it.each([...hostile, hostile.map((name) => `1 ${name}`).join("\n")])("round-trips %j", (text) => {
    expect(parseDeckImportLink(link(text, "&play=ai"))).toEqual({
      text,
      launch: { difficulty: "Medium", format: null, opponent: "Random", confirmation: "Dialog" },
    });
  });

  // Runs where generated card data exists (Tilt, local checkouts). The CI frontend job has no
  // card-data step, so this block skips there; the hand-picked fixture above runs everywhere.
  const namesPath = resolve(__dirname, "../../../public/card-names.json");
  describe.skipIf(!existsSync(namesPath))("every card name", () => {
    it("round-trips every card name", () => {
      const names: string[] = JSON.parse(readFileSync(namesPath, "utf8"));
      expect(names.length).toBeGreaterThan(30000);
      const failed = names.filter((name) => parseDeckImportLink(link(name))?.text !== name);
      expect(failed).toEqual([]);
    });
  });
});
