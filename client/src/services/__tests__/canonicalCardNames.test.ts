import { beforeEach, describe, expect, it, vi } from "vitest";

import { detectAndParseDeck, type ParsedDeck } from "../deckParser";

const canonicalCardNamesMock = vi.hoisted(() => vi.fn());
vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ canonicalCardNames: canonicalCardNamesMock }),
}));

import {
  applyCanonicalNames,
  canonicalizeDeckNames,
  canonicalNameMap,
  deckCardNames,
  isCanonicalizableDeck,
} from "../canonicalCardNames";

beforeEach(() => {
  canonicalCardNamesMock.mockReset();
});

function renameTo(map: Record<string, string | null>) {
  return (names: string[]) => Promise.resolve(names.map((name) => map[name] ?? null));
}

describe("canonicalizeDeckNames", () => {
  it("renames card slots while preserving registered sheet identifiers", async () => {
    canonicalCardNamesMock.mockImplementation(
      renameTo({
        "Revival/Revenge": "Revival // Revenge",
        "Summon: Choco/Mog": "Summon: Choco // Mog",
        "Fire/Ice": "Fire // Ice",
        "Bind/Liberate": "Bind // Liberate",
        "Smelt/Herd": "Smelt // Herd",
        "Start/Finish": "Start // Finish",
        "Who/What": "Who // What",
        "clown extruder": "Clown Extruder",
        "arms depot": "Arms Depot",
      }),
    );
    const deck: ParsedDeck = {
      main: [{ count: 1, name: "Revival/Revenge" }],
      sideboard: [{ count: 1, name: "Summon: Choco/Mog" }],
      commander: ["Fire/Ice"],
      companion: "Bind/Liberate",
      signature_spell: ["Smelt/Herd"],
      planar_deck: ["Start/Finish"],
      scheme_deck: ["Who/What"],
      attraction_deck: ["clown extruder", "Unknown", "clown extruder"],
      contraption_deck: ["arms depot"],
      sticker_sheets: ["clown extruder"],
    };

    const result = await canonicalizeDeckNames(deck);

    expect(result.main).toEqual([{ count: 1, name: "Revival // Revenge" }]);
    expect(result.sideboard).toEqual([{ count: 1, name: "Summon: Choco // Mog" }]);
    expect(result.commander).toEqual(["Fire // Ice"]);
    expect(result.companion).toBe("Bind // Liberate");
    expect(result.signature_spell).toEqual(["Smelt // Herd"]);
    expect(result.planar_deck).toEqual(["Start // Finish"]);
    expect(result.scheme_deck).toEqual(["Who // What"]);
    expect(result.attraction_deck).toEqual(["Clown Extruder", "Unknown", "Clown Extruder"]);
    expect(result.contraption_deck).toEqual(["Arms Depot"]);
    expect(result.sticker_sheets).toEqual(["clown extruder"]);
  });

  it("canonicalizes a printed commander without changing the bound source and finish", async () => {
    const name = "The Wandering Minstrel";
    const commander = {
      name: name.toLowerCase(), sourcePrinting: { setCode: "fin", collectorNumber: "403" }, finishIntent: "foil" as const,
    };
    canonicalCardNamesMock.mockImplementation(renameTo({ [commander.name]: name }));
    const input: ParsedDeck = { main: [], sideboard: [], commander: [commander] };
    expect(isCanonicalizableDeck(input)).toBe(true);
    expect((await canonicalizeDeckNames(input)).commander).toEqual([{ ...commander, name }]);
    expect(input.commander).toEqual([commander]);
  });

  it("keeps a named printing separate from an unspecified printing after canonicalization", async () => {
    canonicalCardNamesMock.mockImplementation(
      renameTo({ "Revival/Revenge": "Revival // Revenge" }),
    );
    const deck: ParsedDeck = {
      main: [
        {
          count: 2,
          name: "Revival/Revenge",
          sourcePrinting: { setCode: "MH2", collectorNumber: "1" },
        },
        { count: 2, name: "Revival // Revenge" },
      ],
      sideboard: [],
    };

    const result = await canonicalizeDeckNames(deck);

    expect(result.main).toEqual([
      {
        count: 2,
        name: "Revival // Revenge",
        sourcePrinting: { setCode: "MH2", collectorNumber: "1" },
      },
      { count: 2, name: "Revival // Revenge" },
    ]);
  });

  it("leaves names the engine has no spelling for", async () => {
    canonicalCardNamesMock.mockImplementation(
      renameTo({ "Revival/Revenge": "Revival // Revenge" }),
    );
    const deck: ParsedDeck = {
      main: [
        { count: 1, name: "Summon: Choco" },
        { count: 1, name: "Not A Card" },
        { count: 1, name: "Revival/Revenge" },
      ],
      sideboard: [],
    };

    const result = await canonicalizeDeckNames(deck);

    expect(result.main).toEqual([
      { count: 1, name: "Summon: Choco" },
      { count: 1, name: "Not A Card" },
      { count: 1, name: "Revival // Revenge" },
    ]);
  });

  it("strips a set-only printing suffix only when the base name resolves", async () => {
    const known = new Set([
      "Ancient Tomb",
      "Radagast of Rhosgobel",
      "Hazmat Suit",
      "Hazmat Suit (Used)",
      "Imaginary Friends",
      "Imaginary Friends (Plane)",
      "Test Card",
      "Test Card (abc)",
      "Unearth",
    ]);
    const canonical: Record<string, string> = {
      "Lim-Dul's Vault": "Lim-Dûl's Vault",
    };
    canonicalCardNamesMock.mockImplementation((names: string[]) =>
      Promise.resolve(names.map((name) => canonical[name] ?? (known.has(name) ? name : null))),
    );
    const deck: ParsedDeck = {
      main: [
        { count: 1, name: "Ancient Tomb (ltc)" },
        { count: 1, name: "Ancient Tomb (LTC)" },
        { count: 1, name: "Hazmat Suit (Used)" },
        { count: 1, name: "Imaginary Friends (Plane)" },
        { count: 1, name: "Test Card (abc)" },
        { count: 1, name: "Unearth (Theme)" },
        { count: 1, name: "Lim-Dul's Vault (2xm)" },
        { count: 1, name: "Not A Card (xyz)" },
      ],
      sideboard: [],
      commander: ["Radagast of Rhosgobel (hob)"],
    };

    const result = await canonicalizeDeckNames(deck);

    expect(result.main).toEqual([
      { count: 2, name: "Ancient Tomb" },
      { count: 1, name: "Hazmat Suit (Used)" },
      { count: 1, name: "Imaginary Friends (Plane)" },
      { count: 1, name: "Test Card (abc)" },
      { count: 1, name: "Unearth (Theme)" },
      { count: 1, name: "Lim-Dûl's Vault" },
      { count: 1, name: "Not A Card (xyz)" },
    ]);
    expect(result.commander).toEqual(["Radagast of Rhosgobel"]);
  });

  it("merges a repaired set-only entry with the canonical card", async () => {
    canonicalCardNamesMock.mockImplementation(
      renameTo({ "Ancient Tomb": "Ancient Tomb" }),
    );
    const deck: ParsedDeck = {
      main: [
        { count: 1, name: "Ancient Tomb (ltc)" },
        { count: 1, name: "Ancient Tomb" },
      ],
      sideboard: [],
    };

    const result = await canonicalizeDeckNames(deck);

    expect(result.main).toEqual([{ count: 2, name: "Ancient Tomb" }]);
  });

  it("repairs set-only lines in a mixed Archidekt/MTGA import", async () => {
    const known = new Set(["Ancient Tomb", "Radagast of Rhosgobel", "Forest"]);
    canonicalCardNamesMock.mockImplementation((names: string[]) =>
      Promise.resolve(names.map((name) => (known.has(name) ? name : null))),
    );
    const parsed = detectAndParseDeck(
      "1x Ancient Tomb (ltc)\n"
      + "1x Radagast of Rhosgobel (hob) [Commander{top}]\n"
      + "27x Forest (hob) 193",
    );
    expect(parsed.main[0]).toEqual({ count: 1, name: "Ancient Tomb (ltc)" });

    const result = await canonicalizeDeckNames(parsed);

    expect(result.main).toEqual([
      { count: 1, name: "Ancient Tomb" },
      {
        count: 27,
        name: "Forest",
        sourcePrinting: { setCode: "hob", collectorNumber: "193" },
      },
    ]);
    expect(result.commander).toEqual(["Radagast of Rhosgobel"]);
  });

  it("returns the deck unchanged when the engine cannot answer", async () => {
    canonicalCardNamesMock.mockRejectedValueOnce(new Error("worker unavailable"));
    const deck: ParsedDeck = {
      main: [{ count: 1, name: "Revival/Revenge" }],
      sideboard: [],
    };

    await expect(canonicalizeDeckNames(deck)).resolves.toBe(deck);

    canonicalCardNamesMock.mockResolvedValueOnce([]);
    await expect(canonicalizeDeckNames(deck)).resolves.toBe(deck);
  });

  it("asks once per distinct name and not at all for an empty deck", async () => {
    canonicalCardNamesMock.mockImplementation(
      renameTo({ "Revival/Revenge": "Revival // Revenge" }),
    );
    const deck: ParsedDeck = {
      main: [
        { count: 2, name: "Revival/Revenge" },
        { count: 1, name: "Revival/Revenge" },
      ],
      sideboard: [{ count: 1, name: "Revival/Revenge" }],
      commander: ["Revival/Revenge"],
    };

    await canonicalizeDeckNames(deck);

    expect(canonicalCardNamesMock).toHaveBeenCalledExactlyOnceWith(["Revival/Revenge"]);

    canonicalCardNamesMock.mockClear();
    await canonicalizeDeckNames({ main: [], sideboard: [] });
    expect(canonicalCardNamesMock).not.toHaveBeenCalled();
  });
});

describe("deckCardNames / canonicalNameMap / applyCanonicalNames", () => {
  it("merges canonical names only within the same printing", () => {
    const one = { setCode: "one", collectorNumber: "276" };
    const dmu = { setCode: "dmu", collectorNumber: "277" };
    const renamed = applyCanonicalNames({
      main: [
        { name: "forest", count: 2, sourcePrinting: one },
        { name: "Forest", count: 3, sourcePrinting: dmu },
        { name: "Forest", count: 4, sourcePrinting: { ...one, setCode: "ONE" } },
      ],
      sideboard: [],
    }, new Map([["forest", "Forest"]]));
    expect(renamed.main).toEqual([
      { name: "Forest", count: 6, sourcePrinting: one },
      { name: "Forest", count: 3, sourcePrinting: dmu },
    ]);
  });

  it("collects each card name field and excludes sheet identifiers", () => {
    const deck: ParsedDeck = {
      main: [{ count: 1, name: "A" }],
      sideboard: [{ count: 1, name: "B" }],
      commander: ["C"],
      companion: "D",
      signature_spell: ["E"],
      planar_deck: ["F"],
      scheme_deck: ["G"],
      attraction_deck: ["H"], contraption_deck: ["I"], sticker_sheets: ["Sheet"],
    };
    expect(deckCardNames(deck)).toEqual(["A", "B", "C", "D", "E", "F", "G", "H", "I"]);
  });

  it("holds only names the engine spells differently", async () => {
    canonicalCardNamesMock.mockImplementation(
      renameTo({ "Revival/Revenge": "Revival // Revenge", Lightning: "Lightning" }),
    );
    const map = await canonicalNameMap(["Revival/Revenge", "Lightning", "Unknown"]);
    expect(Object.fromEntries(map)).toEqual({ "Revival/Revenge": "Revival // Revenge" });
  });

  it("returns the input deck object unchanged when renamed is empty", () => {
    const deck: ParsedDeck = { main: [], sideboard: [] };
    expect(applyCanonicalNames(deck, new Map())).toBe(deck);
  });
});

describe("isCanonicalizableDeck", () => {
  it("accepts a well-formed deck", () => {
    const deck: ParsedDeck = {
      main: [{ count: 1, name: "A" }],
      sideboard: [{ count: 1, name: "B" }],
      commander: ["C"],
      companion: "D",
    };
    expect(isCanonicalizableDeck(deck)).toBe(true);
  });

  it.each([
    ["null", null],
    ["a string", "not-a-deck"],
    ["missing main", { sideboard: [] }],
    ["missing sideboard", { main: [] }],
    ["main not an array", { main: "x", sideboard: [] }],
    ["main entry with a non-string name", { main: [{ count: 1, name: 5 }], sideboard: [] }],
    ["commander as a string instead of an array", { main: [], sideboard: [], commander: "X" }],
    ["malformed Attractions", { main: [], sideboard: [], attraction_deck: [1] }],
    ["malformed Contraptions", { main: [], sideboard: [], contraption_deck: "A" }],
    ["companion as a number", { main: [], sideboard: [], companion: 1 }],
  ])("rejects %s", (_label, value) => {
    expect(isCanonicalizableDeck(value)).toBe(false);
  });
});
