// @vitest-environment jsdom
// The storage-watcher tests below patch `Storage.prototype`, which the
// default happy-dom environment does not honor for `localStorage.setItem`
// (see `cloudSync/__tests__/storageWatcher.test.ts`'s own directive).
import { beforeEach, describe, expect, it, vi } from "vitest";

const mocks = vi.hoisted(() => ({
  canonicalCardNames: vi.fn(),
}));

vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ canonicalCardNames: mocks.canonicalCardNames }),
}));

import { canonicalizeSavedDeckNames, migrateSavedDecks } from "../deckMigrations";
import {
  onSavedDeckRewritten,
  saveDeckOrigins,
  STORAGE_KEY_PREFIX,
  type SavedDeckRewrite,
} from "../../constants/storage";
import { watchUserStorage } from "../cloudSync/storageWatcher";

function renameTo(map: Record<string, string | null>) {
  return (names: string[]) => Promise.resolve(names.map((name) => map[name] ?? null));
}

beforeEach(() => {
  localStorage.clear();
  mocks.canonicalCardNames.mockReset();
});

describe("migrateSavedDecks — bare-slash names", () => {
  it("leaves a printed name containing a bare \"/\" untouched", () => {
    const raw = JSON.stringify({
      main: [{ count: 1, name: "Summon: Choco/Mog" }],
      sideboard: [],
    });
    localStorage.setItem(STORAGE_KEY_PREFIX + "Slash Deck", raw);

    migrateSavedDecks();

    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Slash Deck")).toBe(raw);
  });

  it("rewrites irregular \"//\" spacing in stored decks", () => {
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Spacing Deck",
      JSON.stringify({ main: [{ count: 1, name: "Fire// Ice" }], sideboard: [] }),
    );

    migrateSavedDecks();

    const stored = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Spacing Deck") ?? "{}");
    expect(stored.main).toEqual([{ count: 1, name: "Fire // Ice" }]);
  });
});

it("preserves separately printed rows when migrating saved decks", () => {
  const key = STORAGE_KEY_PREFIX + "Split Forests";
  const main = [
    { count: 4, name: "Forest", sourcePrinting: { setCode: "one", collectorNumber: "276" } },
    { count: 3, name: "Forest", sourcePrinting: { setCode: "dmu", collectorNumber: "277" } },
    { count: 5, name: "Forest", sourcePrinting: { setCode: "neo", collectorNumber: "292" } },
  ];
  const raw = JSON.stringify({ main, sideboard: [] });
  localStorage.setItem(key, raw);

  migrateSavedDecks();

  expect(localStorage.getItem(key)).toBe(raw);
});

describe("migrateSavedDecks — malformed records", () => {
  it("skips malformed records stored before a well-formed deck that needs repair", () => {
    const malformed = [
      "{}",
      JSON.stringify(null),
      JSON.stringify({ main: "x", sideboard: [] }),
      JSON.stringify({ main: [], sideboard: [], companion: 5 }),
      JSON.stringify({ main: [], sideboard: [], attraction_deck: [1] }),
      JSON.stringify({ main: [], sideboard: [], contraption_deck: "A" }),
    ];
    malformed.forEach((raw, i) => localStorage.setItem(STORAGE_KEY_PREFIX + `Bad${i}`, raw));
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Spacing Deck",
      JSON.stringify({ main: [{ count: 1, name: "Fire// Ice" }], sideboard: [] }),
    );

    expect(() => migrateSavedDecks()).not.toThrow();

    const stored = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Spacing Deck") ?? "{}");
    expect(stored.main).toEqual([{ count: 1, name: "Fire // Ice" }]);
    malformed.forEach((raw, i) => expect(localStorage.getItem(STORAGE_KEY_PREFIX + `Bad${i}`)).toBe(raw));
  });

  it("still repairs a legacy deck whose commander and companion were stored as null", () => {
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Legacy Deck",
      JSON.stringify({ main: [{ count: 1, name: "Fire// Ice" }], sideboard: [], commander: null, companion: null, attraction_deck: null, contraption_deck: null, sticker_sheets: null }),
    );

    migrateSavedDecks();

    const stored = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Legacy Deck") ?? "{}");
    expect(stored.main).toEqual([{ count: 1, name: "Fire // Ice" }]);
  });
});

it("writes the printing captured by boot repair without notifying the storage watcher", () => {
  const key = STORAGE_KEY_PREFIX + "YoshiP";
  const commander = { name: "The Wandering Minstrel", sourcePrinting: { setCode: "fin", collectorNumber: "403" }, finishIntent: "foil" };
  const forest = { count: 48, name: "Forest" };
  const island = { count: 50, name: "Island" };
  const bolt = { count: 1, name: "Lightning Bolt", sourcePrinting: { setCode: "m11", collectorNumber: "149" } };
  const raw = JSON.stringify({
    format: "Commander", main: [forest, { count: 1, ...commander }, island], sideboard: [bolt], commander: [commander.name],
  });
  localStorage.setItem(key, raw);
  const listener = vi.fn();
  const stop = watchUserStorage(listener);
  try {
    migrateSavedDecks();
    const repaired = localStorage.getItem(key)!;
    expect(repaired).not.toBe(raw);
    const saved = JSON.parse(repaired);
    expect(JSON.stringify(saved.main)).toBe(JSON.stringify([forest, island]));
    expect(JSON.stringify(saved.sideboard)).toBe(JSON.stringify([bolt]));
    expect(saved.commander).toEqual([commander]);
    expect(listener).not.toHaveBeenCalled();
    migrateSavedDecks();
    expect(localStorage.getItem(key)).toBe(repaired);
  } finally {
    stop();
  }
});

describe("canonicalizeSavedDeckNames", () => {
  it("rewrites the raw Commander name and deduplicates both ordinary sections in place", async () => {
    const key = STORAGE_KEY_PREFIX + "Canonical YoshiP";
    const gandalf = { count: 1, name: "Gandalf the Grey", sourcePrinting: { setCode: "ltr", collectorNumber: "207" } };
    const bolt = { count: 1, name: "Lightning Bolt", sourcePrinting: { setCode: "m11", collectorNumber: "149" } };
    const commander = { name: "the wandering minstrel", sourcePrinting: { setCode: "fin", collectorNumber: "403" }, finishIntent: "foil" };
    const forest = { count: 48, name: "Forest" };
    const island = { count: 48, name: "Island" };
    const raw = JSON.stringify({
      format: "Commander",
      main: [forest, { ...gandalf, name: gandalf.name.toLowerCase() }, gandalf, island],
      sideboard: [{ ...bolt, name: bolt.name.toLowerCase() }, bolt],
      commander: [commander],
    });
    localStorage.setItem(key, raw);
    mocks.canonicalCardNames.mockImplementation(renameTo({
      [commander.name]: "The Wandering Minstrel", [gandalf.name.toLowerCase()]: gandalf.name, [bolt.name.toLowerCase()]: bolt.name,
    }));
    await canonicalizeSavedDeckNames();
    const rewritten = localStorage.getItem(key)!;
    expect(rewritten).not.toBe(raw);
    const record = JSON.parse(rewritten);
    expect(JSON.stringify(record.main)).toBe(JSON.stringify([forest, { ...gandalf, count: 2 }, island]));
    expect(JSON.stringify(record.sideboard)).toBe(JSON.stringify([{ ...bolt, count: 2 }]));
    expect(record.commander).toEqual([{ ...commander, name: "The Wandering Minstrel" }]);
  });

  it("rewrites saved decks to the engine's canonical names", async () => {
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "A",
      JSON.stringify({
        main: [
          { count: 2, name: "Revival/Revenge" },
          { count: 1, name: "Summon: Choco // Mog" },
          { count: 1, name: "Revival // Revenge" },
        ],
        sideboard: [],
        attraction_deck: ["clown extruder", "clown extruder"], contraption_deck: ["arms depot"],
        sticker_sheets: ["arms depot"],
        format: "Modern",
      }),
    );
    mocks.canonicalCardNames.mockImplementation(
      renameTo({
        "clown extruder": "Clown Extruder", "arms depot": "Arms Depot",
        "Revival/Revenge": "Revival // Revenge",
        "Summon: Choco // Mog": "Summon: Choco/Mog",
        "Revival // Revenge": "Revival // Revenge",
      }),
    );

    await canonicalizeSavedDeckNames();

    const stored = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "A") ?? "{}");
    expect(stored.main).toEqual([
      { name: "Revival // Revenge", count: 3 },
      { name: "Summon: Choco/Mog", count: 1 },
    ]);
    expect(stored.attraction_deck).toEqual(["Clown Extruder", "Clown Extruder"]);
    expect(stored.contraption_deck).toEqual(["Arms Depot"]);
    expect(stored.sticker_sheets).toEqual(["arms depot"]);
    expect(stored.format).toBe("Modern");
  });

  it("rewrites the batch when a saved entry has a malformed printing", async () => {
    const badKey = STORAGE_KEY_PREFIX + "Malformed printing";
    const otherKey = STORAGE_KEY_PREFIX + "Other deck";
    localStorage.setItem(badKey, JSON.stringify({
      main: [{ count: 1, name: "forest", sourcePrinting: { collectorNumber: "276" } }],
      sideboard: [],
    }));
    localStorage.setItem(otherKey, JSON.stringify({
      main: [{ count: 2, name: "island" }],
      sideboard: [],
    }));
    mocks.canonicalCardNames.mockImplementation(renameTo({ forest: "Forest", island: "Island" }));

    await canonicalizeSavedDeckNames();

    expect(JSON.parse(localStorage.getItem(badKey) ?? "{}").main[0].name).toBe("Forest");
    expect(JSON.parse(localStorage.getItem(otherKey) ?? "{}").main).toEqual([
      { count: 2, name: "Island" },
    ]);
  });

  it("leaves a deck with nothing to rename byte-identical", async () => {
    const rawA = JSON.stringify({
      main: [{ count: 1, name: "Revival/Revenge" }],
      sideboard: [],
    });
    const rawB = JSON.stringify({
      main: [
        { count: 1, name: "Lightning Bolt" },
        { count: 1, name: "Lightning Bolt" },
      ],
      sideboard: [],
    });
    localStorage.setItem(STORAGE_KEY_PREFIX + "A", rawA);
    localStorage.setItem(STORAGE_KEY_PREFIX + "B", rawB);
    mocks.canonicalCardNames.mockImplementation(
      renameTo({ "Revival/Revenge": "Revival // Revenge" }),
    );

    await canonicalizeSavedDeckNames();

    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "A")).not.toBe(rawA);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "B")).toBe(rawB);
  });

  it("skips feed-owned decks", async () => {
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "F",
      JSON.stringify({ main: [{ count: 1, name: "Revival/Revenge" }], sideboard: [] }),
    );
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "A",
      JSON.stringify({ main: [{ count: 1, name: "Revival/Revenge" }], sideboard: [] }),
    );
    saveDeckOrigins({ F: "feed-1" });
    mocks.canonicalCardNames.mockImplementation(
      renameTo({ "Revival/Revenge": "Revival // Revenge" }),
    );
    const rawF = localStorage.getItem(STORAGE_KEY_PREFIX + "F");

    await canonicalizeSavedDeckNames();

    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "F")).toBe(rawF);
    const storedA = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "A") ?? "{}");
    expect(storedA.main).toEqual([{ count: 1, name: "Revival // Revenge" }]);
  });

  it("does not overwrite a deck changed while the engine answered", async () => {
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "A",
      JSON.stringify({ main: [{ count: 1, name: "Revival/Revenge" }], sideboard: [] }),
    );
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "C",
      JSON.stringify({ main: [{ count: 1, name: "Revival/Revenge" }], sideboard: [] }),
    );
    const externalWrite = JSON.stringify({ main: [{ count: 9, name: "Sol Ring" }], sideboard: [] });
    mocks.canonicalCardNames.mockImplementation(async (names: string[]) => {
      localStorage.setItem(STORAGE_KEY_PREFIX + "A", externalWrite);
      return names.map((name) => (name === "Revival/Revenge" ? "Revival // Revenge" : null));
    });

    const rewrites: SavedDeckRewrite[] = [];
    const unsubscribe = onSavedDeckRewritten((rewrite) => rewrites.push(rewrite));
    const rawCBefore = localStorage.getItem(STORAGE_KEY_PREFIX + "C");

    await canonicalizeSavedDeckNames();
    unsubscribe();

    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "A")).toBe(externalWrite);
    const storedC = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "C") ?? "{}");
    expect(storedC.main).toEqual([{ count: 1, name: "Revival // Revenge" }]);
    expect(rewrites).toEqual([
      {
        name: "C",
        previousRaw: rawCBefore,
        raw: localStorage.getItem(STORAGE_KEY_PREFIX + "C"),
      },
    ]);
  });

  it("writes without notifying the storage watcher", async () => {
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "A",
      JSON.stringify({ main: [{ count: 1, name: "Revival/Revenge" }], sideboard: [] }),
    );
    mocks.canonicalCardNames.mockImplementation(
      renameTo({ "Revival/Revenge": "Revival // Revenge" }),
    );
    const spy = vi.fn();
    const uninstall = watchUserStorage(spy);

    await canonicalizeSavedDeckNames();
    expect(spy).not.toHaveBeenCalled();

    localStorage.setItem(STORAGE_KEY_PREFIX + "Z", "{}");
    expect(spy).toHaveBeenCalled();

    uninstall();
  });

  it("writes nothing when the engine cannot answer", async () => {
    const raw = JSON.stringify({ main: [{ count: 1, name: "Revival/Revenge" }], sideboard: [] });
    localStorage.setItem(STORAGE_KEY_PREFIX + "A", raw);
    mocks.canonicalCardNames.mockRejectedValueOnce(new Error("worker unavailable"));

    await expect(canonicalizeSavedDeckNames()).rejects.toThrow("worker unavailable");

    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "A")).toBe(raw);
  });

  it("skips malformed stored records and still repairs every well-formed deck", async () => {
    const goodRaw = JSON.stringify({
      main: [{ count: 1, name: "Summon: Choco // Mog" }],
      sideboard: [],
    });
    const missingMainRaw = JSON.stringify({ sideboard: [] });
    const mainNotArrayRaw = JSON.stringify({ main: "not-an-array", sideboard: [] });
    const nullRaw = JSON.stringify(null);
    const missingSideboardRaw = JSON.stringify({ main: [] });
    const commanderStringRaw = JSON.stringify({
      main: [{ count: 1, name: "Lightning Bolt" }],
      sideboard: [],
      commander: "Not An Array",
    });
    localStorage.setItem(STORAGE_KEY_PREFIX + "Good", goodRaw);
    localStorage.setItem(STORAGE_KEY_PREFIX + "MissingMain", missingMainRaw);
    localStorage.setItem(STORAGE_KEY_PREFIX + "MainNotArray", mainNotArrayRaw);
    localStorage.setItem(STORAGE_KEY_PREFIX + "Null", nullRaw);
    localStorage.setItem(STORAGE_KEY_PREFIX + "MissingSideboard", missingSideboardRaw);
    localStorage.setItem(STORAGE_KEY_PREFIX + "CommanderString", commanderStringRaw);
    mocks.canonicalCardNames.mockImplementation(
      renameTo({ "Summon: Choco // Mog": "Summon: Choco/Mog" }),
    );

    await canonicalizeSavedDeckNames();

    const storedGood = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Good") ?? "{}");
    expect(storedGood.main).toEqual([{ count: 1, name: "Summon: Choco/Mog" }]);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "MissingMain")).toBe(missingMainRaw);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "MainNotArray")).toBe(mainNotArrayRaw);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Null")).toBe(nullRaw);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "MissingSideboard")).toBe(missingSideboardRaw);
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "CommanderString")).toBe(commanderStringRaw);
  });
});
