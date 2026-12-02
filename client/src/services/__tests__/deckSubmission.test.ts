import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { DeckPrinting, DeckSection } from "../../adapter/types";
import { ACTIVE_DECK_KEY, DECK_METADATA_KEY, loadSavedDeck, STORAGE_KEY_PREFIX } from "../../constants/storage";
import { usePreferencesStore, type ArtChainEntry, type CardArtOverride } from "../../stores/preferencesStore";
import { captureActiveDeckSleeve, captureAiDeckSleeve, captureSeatSleeve, captureSubmissionArtPreferences, captureSubmissionSleeve, submitDeckList, submitParsedDeck, type SubmissionDeck } from "../deckSubmission";
import { detectAndParseDeck, expandParsedDeck, type ParsedDeck } from "../deckParser";
import { pileSeatDeck } from "../pileSource";
import type { PrintingEntry } from "../scryfall";
import type * as Scryfall from "../scryfall";

const io = vi.hoisted(() => ({
  face: vi.fn(), printings: vi.fn(), bounds: vi.fn(), supply: vi.fn(), resolveFinishes: vi.fn(), canonical: vi.fn(),
}));
vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({
    getCardFaceData: io.face,
    checkDeckPrintingsBounds: io.bounds,
    resolveDeckPrintingFinishes: io.resolveFinishes,
  }),
}));
vi.mock("../scryfall", async (importOriginal) => ({
  ...await importOriginal<typeof Scryfall>(),
  getCardPrintings: io.printings,
  getCanonicalFinishPrinting: io.canonical,
}));
vi.mock("../engineRuntime", () => ({ deckSupplyForFormat: io.supply }));

const A: PrintingEntry = {
  id: "a", set: "aaa", set_name: "A", collector_number: "001", released_at: "2000-01-01",
  border_color: "black", frame_effects: [], full_art: false, faces: [],
};
const B: PrintingEntry = { ...A, id: "b", set: "bbb", collector_number: "002", released_at: "2001-01-01" };
const C: PrintingEntry = { ...A, id: "c", set: "ccc", collector_number: "003", released_at: "2002-01-01" };
const D: PrintingEntry = { ...A, id: "d", set: "ddd", collector_number: "004", released_at: "2003-01-01" };
const CATALOG = [D, C, B, A];
const SECTIONS = ["main_deck", "sideboard", "commander", "companion", "attraction_deck", "planar_deck", "scheme_deck", "contraption_deck", "signature_spell"] as const;

function pin(printing: PrintingEntry): CardArtOverride {
  return { scryfallId: printing.id, setCode: "not-authoritative", collectorNumber: "not-authoritative" };
}
function row(section: DeckSection, name: string, count: number, printing: PrintingEntry): DeckPrinting {
  return { section, name, count, printing: { set_code: printing.set, collector_number: printing.collector_number } };
}
function separateSources(): ParsedDeck {
  return {
    main: [
      { name: "Forest", count: 2, sourcePrinting: { setCode: "aaa", collectorNumber: "001" } },
      { name: "Forest", count: 3, sourcePrinting: { setCode: "bbb", collectorNumber: "002" } },
    ],
    sideboard: [],
  };
}
function held<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: Error) => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}

beforeEach(() => {
  vi.resetAllMocks();
  usePreferencesStore.setState({ artChain: [], artOverrides: {}, defaultSleeve: null });
  io.face.mockImplementation(async (name: string) => ({ name, round_trip_name: name, scryfall_oracle_id: name }));
  io.printings.mockResolvedValue(CATALOG);
  io.canonical.mockResolvedValue(undefined);
  io.bounds.mockResolvedValue(undefined);
  io.supply.mockResolvedValue("HostPile");
  localStorage.clear();
});
afterEach(() => { vi.useRealTimers(); });

describe("finish submission", () => {
  const witness: PrintingEntry = {
    ...A, id: "39704000-65d3-4d39-849e-a3b617376bbc",
    set: "cmm", set_name: "Commander Masters", collector_number: "286",
    games: ["paper"], finishes: ["foil", "nonfoil"],
  };
  const base = detectAndParseDeck("Deck\n2 Eternal Witness (CMM) 286");
  const mixed = detectAndParseDeck("Deck\n1 Eternal Witness (CMM) 286 *F*\n1 Eternal Witness (CMM) 286");
  const snapshot = { artChain: [], artOverrides: {} };
  const expected = row("main_deck", "Eternal Witness", 2, witness);

  beforeEach(() => { io.printings.mockResolvedValue([witness]); });

  it("publishes explicit and canonical Pioneer foil rows together before expiry", async () => {
    vi.useFakeTimers();
    const opt: PrintingEntry = {
      ...A, id: "66c3aa9f-5cb0-4c8d-a050-42938398071b",
      set: "xln", set_name: "Ixalan", collector_number: "65", released_at: "2017-09-29",
      games: ["arena", "paper", "mtgo"], finishes: ["nonfoil", "foil"],
    };
    const consider: PrintingEntry = {
      ...A, id: "4f28e706-c488-4525-ad8a-977a5fa77f80",
      set: "tle", set_name: "Avatar: The Last Airbender Eternal", collector_number: "157", released_at: "2025-11-21",
      games: ["paper", "arena", "mtgo"], finishes: ["nonfoil", "foil"],
    };
    const optCatalog = held<PrintingEntry[]>();
    const canonical = held<PrintingEntry>();
    io.printings.mockImplementation((name: string) => name === "Opt" ? optCatalog.promise
      : Promise.resolve(name === "Consider" ? [consider] : []));
    io.canonical.mockImplementation((name: string) => name === "Consider" ? canonical.promise : Promise.resolve(undefined));
    io.resolveFinishes.mockImplementation((inputs: { intent?: string }[]) =>
      new Promise((resolve) => window.setTimeout(() => resolve(inputs.map(({ intent }) =>
        intent === "foil" ? { foil: "standard" } : "nonfoil")), 40)));
    io.bounds.mockImplementation(() => new Promise<void>((resolve) => window.setTimeout(resolve, 30)));

    const deck = detectAndParseDeck("Deck\n4 Opt (XLN) 65 *F*\n4 Consider *F*\n52 Island");
    const pending = submitParsedDeck(deck, snapshot);
    await vi.advanceTimersByTimeAsync(4870);
    optCatalog.resolve([opt]);
    await vi.advanceTimersByTimeAsync(30);
    canonical.resolve(consider);
    await vi.advanceTimersByTimeAsync(100);

    const expectedRows = [
      { section: "main_deck", name: "Opt", count: 4,
        printing: { set_code: "xln", collector_number: "65", finish: { foil: "standard" } } },
      { section: "main_deck", name: "Consider", count: 4,
        printing: { set_code: "tle", collector_number: "157", finish: { foil: "standard" } } },
    ];
    expect((await pending).printings).toEqual(expectedRows);
    expect(io.resolveFinishes).toHaveBeenCalledOnce();
    expect(io.bounds.mock.calls).toEqual([[[row("main_deck", "Opt", 4, opt)]], [expectedRows]]);
  });

  it.each([[{ foil: 7 }, "nonfoil"], [], ["etched"], Array(2)].map((reply) => ({ reply })))(
    "preserves the exact validated base when the finish reply is invalid %j",
    async ({ reply }) => {
      const plain = await submitParsedDeck(base, snapshot);
      expect(plain.printings).toEqual([expected]);
      io.bounds.mockClear();
      io.resolveFinishes.mockClear();
      io.resolveFinishes.mockResolvedValue(reply);
      expect(await submitParsedDeck(mixed, snapshot)).toEqual(plain);
      expect(io.resolveFinishes).toHaveBeenCalledWith([
        expect.objectContaining({ intent: "foil", games: ["paper"] }),
        expect.objectContaining({ intent: undefined, games: ["paper"] }),
      ]);
      expect(io.bounds.mock.calls).toEqual([[[expected]]]);
    },
  );

  it("validates independent same-key finished and unmarked runs", async () => {
    io.resolveFinishes.mockResolvedValue([{ foil: "standard" }, "nonfoil"]);
    const plain = row("main_deck", "Eternal Witness", 1, witness);
    const finished = { ...plain, printing: { ...plain.printing, finish: { foil: "standard" } } };
    expect((await submitParsedDeck(mixed, snapshot)).printings).toEqual([finished, plain]);
    expect(io.bounds.mock.calls).toEqual([[[expected]], [[finished, plain]]]);
  });

  it("resolves a source-less multi-printing request when the base preferences select art", async () => {
    const deck = detectAndParseDeck("Deck\n1 Eternal Witness *F*");
    expect((await submitParsedDeck(deck, snapshot)).printings).toBeUndefined();
    expect(io.face).toHaveBeenCalledWith("Eternal Witness");
    expect(io.resolveFinishes).not.toHaveBeenCalled();
    io.resolveFinishes.mockResolvedValue([{ foil: "standard" }]);
    const resolved = await submitParsedDeck(deck, { artChain: [{ type: "newest" }], artOverrides: {} });
    expect(resolved.printings).toEqual([
      { ...expected, count: 1, printing: { ...expected.printing, finish: { foil: "standard" } } },
    ]);
    expect(io.resolveFinishes).toHaveBeenCalledOnce();
  });

  it("passes the substituted printing's facts even for a keyed Surge request", async () => {
    const surge = {
      ...witness, id: "51df7137-8bfc-4140-b436-88834bd78b73",
      set: "fin", collector_number: "547", finishes: ["foil"], promo_types: ["surgefoil"],
    };
    const standard = {
      ...witness, id: "cc4e5234-fb41-48f7-91f4-039710542bc3",
      set: "fin", collector_number: "243", promo_types: ["universesbeyond", "ffviii"],
    };
    const name = "Squall, SeeD Mercenary";
    io.printings.mockResolvedValue([surge, standard]);
    io.resolveFinishes.mockResolvedValue([{ foil: "standard" }]);
    const deck = detectAndParseDeck(`Deck\n1 ${name} (FIN) 547 <surge foil>`);
    const result = await submitParsedDeck(deck, { artChain: [], artOverrides: { [name]: pin(standard) } });
    expect(io.resolveFinishes).toHaveBeenCalledWith([{
      intent: "surge", games: standard.games, finishes: standard.finishes, promo_types: standard.promo_types,
    }]);
    const base = row("main_deck", name, 1, standard);
    expect(result.printings).toEqual([{ ...base, printing: { ...base.printing, finish: { foil: "standard" } } }]);
  });

  it("resolves Commander art while keeping companions and signature spells art-only", async () => {
    const card = (id: string, set: string, collector_number: string, finish = "foil"): PrintingEntry => ({
      ...A, id, set, collector_number, games: ["paper"], finishes: [finish],
    });
    const medallion = card("33eec8c7-0391-4d9d-a388-d4bbd11abf03", "cmm", "612", "etched");
    const titania = card("711f4094-9a78-42f7-8f75-f57af921dd2f", "sld", "2662");
    const lurrus = card("c2c9065c-54e5-473b-b2cd-f2826d92bc17", "mul", "181z");
    const garruk = card("68d3ec62-f33e-473f-bb65-da8166544b81", "peld", "191s");
    const trophy = card("abd61b58-78d0-4e0c-aedd-d34feeaebe91", "sld", "2891");
    const furnace = card("d89133d1-06e7-4b8f-8f42-e0551fd93a5b", "opca", "26", "nonfoil");
    const printings = new Map<string, PrintingEntry>([
      ["Eternal Witness", witness], ["Pearl Medallion", medallion],
      ["Titania, Protector of Argoth", titania], ["Lurrus of the Dream-Den", lurrus],
      ["Garruk, Cursed Huntsman", garruk], ["Assassin's Trophy", trophy], ["Furnace Layer", furnace],
    ]);
    io.printings.mockImplementation(async (name: string) => [printings.get(name)]);
    const strategy = { artChain: [{ type: "newest" as const }], artOverrides: {} };
    const witnessDeck = detectAndParseDeck("Deck\n1 Eternal Witness (CMM) 286 *F*");
    const medallionDeck = detectAndParseDeck("Deck\n1 Pearl Medallion (CMM) 612 *E*");
    io.resolveFinishes.mockImplementation(async (inputs: { intent?: string }[]) =>
      inputs.map(({ intent }) => intent === "etched" ? "etched" : { foil: "standard" }));
    expect((await submitParsedDeck({
      ...witnessDeck, commander: ["Titania, Protector of Argoth"], planar_deck: ["Furnace Layer"],
    }, strategy)).printings).toEqual([
      { ...expected, count: 1, printing: { ...expected.printing, finish: { foil: "standard" } } },
      { ...row("commander", "Titania, Protector of Argoth", 1, titania),
        printing: { set_code: "sld", collector_number: "2662", finish: { foil: "standard" } } },
      row("planar_deck", "Furnace Layer", 1, furnace),
    ]);
    expect((await submitParsedDeck({ ...medallionDeck, companion: "Lurrus of the Dream-Den" }, strategy)).printings).toEqual([
      { ...row("main_deck", "Pearl Medallion", 1, medallion),
        printing: { set_code: "cmm", collector_number: "612", finish: "etched" } },
      row("companion", "Lurrus of the Dream-Den", 1, lurrus),
    ]);
    expect((await submitParsedDeck({
      ...witnessDeck, commander: ["Garruk, Cursed Huntsman"], signature_spell: ["Assassin's Trophy"],
    }, strategy)).printings).toEqual([
      { ...expected, count: 1, printing: { ...expected.printing, finish: { foil: "standard" } } },
      { ...row("commander", "Garruk, Cursed Huntsman", 1, garruk),
        printing: { set_code: "peld", collector_number: "191s", finish: { foil: "standard" } } },
      row("signature_spell", "Assassin's Trophy", 1, trophy),
    ]);
    expect(io.resolveFinishes.mock.calls.flatMap(([inputs]) => inputs.map(
      ({ intent }: { intent?: string }) => intent ?? "automatic",
    )).sort()).toEqual(["automatic", "automatic", "etched", "foil", "foil"]);
  });

  it("returns validated art at the original deadline even when the resolver replies late", async () => {
    vi.useFakeTimers();
    const batch = held<unknown>();
    io.resolveFinishes.mockResolvedValueOnce(["nonfoil"]).mockReturnValue(batch.promise);
    const plain = await submitParsedDeck(base, snapshot);
    io.bounds.mockClear();
    io.resolveFinishes.mockClear();
    const pending = submitParsedDeck(mixed, snapshot);
    await vi.advanceTimersByTimeAsync(0);
    expect(io.bounds.mock.calls).toEqual([[[expected]]]);
    expect(io.resolveFinishes).toHaveBeenCalledOnce();
    await vi.advanceTimersByTimeAsync(5000);
    const result = await pending;
    expect(result).toEqual(plain);
    batch.resolve([{ foil: "standard" }, "nonfoil"]);
    await vi.advanceTimersByTimeAsync(0);
    expect(io.bounds.mock.calls).toEqual([[[expected]]]);
    expect(result).toEqual(plain);
  });
});

it("submits the selected deck sleeve even when the active deck and profile change during art lookup", async () => {
  const pending = held<PrintingEntry[]>();
  io.printings.mockReturnValue(pending.promise);
  localStorage.setItem(ACTIVE_DECK_KEY, "Selected");
  localStorage.setItem(DECK_METADATA_KEY, JSON.stringify({
    Selected: { addedAt: 1, sleeve: { choice: { gallery: "slate" }, updatedAt: 1 } },
  }));
  usePreferencesStore.setState({ defaultSleeve: { pattern: "Slash", color: "#763137" } });
  const result = submitParsedDeck(separateSources(), undefined, captureActiveDeckSleeve());
  localStorage.setItem(ACTIVE_DECK_KEY, "Different");
  usePreferencesStore.setState({ defaultSleeve: { pattern: "Orbit", color: "#1b183e" } });
  pending.resolve(CATALOG);
  expect((await result).sleeve).toEqual({ type: "Pattern", pattern: "Panel", color: "#171e2a" });
  expect(captureActiveDeckSleeve()).toEqual({ sleeve: { type: "Pattern", pattern: "Orbit", color: "#1b183e" } });
  expect(captureSubmissionSleeve()).toEqual({ sleeve: { type: "Pattern", pattern: "Orbit", color: "#1b183e" } });
});

it("keeps both custom hashes private and submits a public pattern and color for engine seat projection", async () => {
  const custom = "a".repeat(64);
  const profile = "b".repeat(64);
  usePreferencesStore.setState({ defaultSleeve: { pattern: "Panel", color: "#171e2a", custom: profile } });
  localStorage.setItem(DECK_METADATA_KEY, JSON.stringify({
    Selected: { addedAt: 1, sleeve: { choice: { custom }, updatedAt: 1 } },
  }));
  const selection = captureSeatSleeve("Selected");
  expect(selection.localSleeve).toEqual([custom, profile]);
  const deck = await submitParsedDeck(separateSources(), undefined, selection.presentation);
  expect(deck.sleeve).toEqual({ type: "Pattern", pattern: "Panel", color: "#171e2a" });
  expect(JSON.stringify(deck)).not.toContain(custom);
  expect(JSON.stringify(deck)).not.toContain(profile);
  expect(deck).not.toHaveProperty("localSleeve");
  usePreferencesStore.setState({ defaultSleeve: { pattern: "Panel", color: "#213626" } });
  expect(captureSubmissionSleeve("Selected")).toEqual({ sleeve: { type: "Pattern", pattern: "Panel", color: "#171e2a" } });
});

it("honors an explicit deck with no image even when the profile has one", () => {
  const custom = "b".repeat(64);
  usePreferencesStore.setState({ defaultSleeve: { pattern: "Panel", color: "#171e2a", custom } });
  localStorage.setItem(DECK_METADATA_KEY, JSON.stringify({
    Selected: { addedAt: 1, sleeve: { choice: { pattern: "Slash", color: "#2468ac" }, updatedAt: 1 } },
  }));
  expect(captureSeatSleeve("Selected")).toEqual({
    presentation: { sleeve: { type: "Pattern", pattern: "Slash", color: "#2468ac" } },
  });
});

it("submits a custom AI deck’s own pattern and color and ignores profile defaults", () => {
  const custom = "a".repeat(64);
  localStorage.setItem(DECK_METADATA_KEY, JSON.stringify({
    Custom: { addedAt: 1, sleeve: { choice: { pattern: "Lattice", color: "#123456", custom }, updatedAt: 1 } },
    Inherited: { addedAt: 1, sleeve: { choice: "profileDefault", updatedAt: 1 } },
  }));
  usePreferencesStore.setState({ defaultSleeve: { pattern: "Panel", color: "#213626" } });
  expect(captureAiDeckSleeve("Custom")).toEqual({ presentation: { sleeve: { type: "Pattern", pattern: "Lattice", color: "#123456" } }, localSleeve: [custom] });
  expect(captureAiDeckSleeve("Inherited")).toEqual({ presentation: {} });
  expect(captureAiDeckSleeve("No override")).toEqual({ presentation: {} });

  usePreferencesStore.setState({ defaultSleeve: null });
  expect(captureAiDeckSleeve("Custom")).toEqual({ presentation: { sleeve: { type: "Pattern", pattern: "Lattice", color: "#123456" } }, localSleeve: [custom] });
});

describe("catalog-covered basic land submission", () => {
  const forest = "b34bb2dc-c1af-4d77-b0b3-a0fb342a5fc6";
  const imported: PrintingEntry = {
    ...A, id: "3279314f-d639-4489-b2ab-3621bb3ca64b", set: "m21",
    set_name: "Core Set 2021", collector_number: "272", released_at: "2020-07-03",
  };
  const pinned = { ...imported, id: "a4df3e89-610c-4f42-a93a-e694342307cc", collector_number: "273" };
  const newest = { ...D, set: "zzz", collector_number: "003", released_at: "2026-01-01" };
  const printings = [newest, pinned, imported];
  const missingSet = { type: "set", setCode: "missing", label: "Missing" } as const;
  const newestChain: ArtChainEntry[] = [{ type: "newest" }];
  const stalePin = { [forest]: pin({ ...pinned, id: "absent" }) };
  const list = { main_deck: Array<string>(4).fill("Forest"), sideboard: [] };

  const parsedProjection = { ...expandParsedDeck({ main: [], sideboard: [] }), ...list };

  beforeEach(() => {
    io.face.mockResolvedValue({ scryfall_oracle_id: forest });
    io.printings.mockResolvedValue(printings);
  });

  function entry(printing: PrintingEntry, count: number) {
    return {
      name: "Forest", count,
      sourcePrinting: { setCode: printing.set, collectorNumber: printing.collector_number },
    };
  }

  function expectRows(result: SubmissionDeck, projection: SubmissionDeck, rows: DeckPrinting[]) {
    expect(result).toEqual({ ...projection, printings: rows });
    expect(io.bounds).toHaveBeenLastCalledWith(rows);
  }

  it("prefers a valid pin by ID, then the import before the newest preference", async () => {
    const deck = detectAndParseDeck("Deck\n4 Forest (M21) 272");
    usePreferencesStore.setState({ artChain: newestChain, artOverrides: { [forest]: pin(pinned) } });
    expectRows(await submitParsedDeck(deck), parsedProjection, [row("main_deck", "Forest", 4, pinned)]);
    usePreferencesStore.setState({ artOverrides: {} });
    expectRows(await submitParsedDeck(deck), parsedProjection, [row("main_deck", "Forest", 4, imported)]);
  });

  it("falls through a stale pin to the exact import or a matching preference", async () => {
    usePreferencesStore.setState({ artChain: newestChain, artOverrides: stalePin });
    const deck = detectAndParseDeck("Deck\n4 Forest (M21) 272");
    expectRows(await submitParsedDeck(deck), parsedProjection, [row("main_deck", "Forest", 4, imported)]);
    const invalid = detectAndParseDeck("Deck\n4 Forest (M21) 999");
    expectRows(await submitParsedDeck(invalid), parsedProjection, [row("main_deck", "Forest", 4, newest)]);
    expectRows(await submitDeckList(list), list, [row("main_deck", "Forest", 4, newest)]);
    expect(io.printings.mock.calls).toEqual([[forest], [forest], [forest]]);
  });

  it.each<{ chain: ArtChainEntry[]; printing: PrintingEntry }>([
    { chain: newestChain, printing: newest },
    { chain: [{ type: "oldest" }], printing: imported },
    { chain: [missingSet, { type: "set", setCode: "m21", label: "Core Set 2021" }, ...newestChain], printing: pinned },
  ])("stamps every copy using the first matching preference: $chain", async ({ chain, printing }) => {
    usePreferencesStore.setState({ artChain: chain });
    expectRows(await submitDeckList(list), list, [row("main_deck", "Forest", 4, printing)]);
    const parsed: ParsedDeck = {
      main: [{ name: "Forest", count: 4 }],
      sideboard: [{ name: "Forest", count: 2 }],
    };
    expectRows(await submitParsedDeck(parsed), { ...parsedProjection, sideboard: ["Forest", "Forest"] }, [
      row("main_deck", "Forest", 4, printing), row("sideboard", "Forest", 2, printing),
    ]);
  });

  it("leaves vacancies for plain lists and unresolved choices, including a partially sourced pair", async () => {
    expect(await submitDeckList(list)).toStrictEqual(list);
    expect(io.face).not.toHaveBeenCalled();
    expect(io.printings).not.toHaveBeenCalled();
    expect(io.bounds).not.toHaveBeenCalled();

    usePreferencesStore.setState({ artChain: [missingSet], artOverrides: stalePin });
    const invalid = detectAndParseDeck("Deck\n4 Forest (M21) 999");
    expect(await submitParsedDeck(invalid)).toStrictEqual(expandParsedDeck(invalid));
    expect(io.printings).toHaveBeenCalledWith(forest);
    expect(io.bounds).not.toHaveBeenCalled();

    const partial: ParsedDeck = {
      main: [{ name: "Forest", count: 1 }, entry(imported, 1)], sideboard: [],
    };
    expectRows(await submitParsedDeck(partial), expandParsedDeck(partial), [row("main_deck", "Forest", 1, imported)]);
    usePreferencesStore.setState({ artChain: newestChain });
    expectRows(await submitParsedDeck(invalid), expandParsedDeck(invalid), [row("main_deck", "Forest", 4, newest)]);
  });

  it("preserves A/B/A order, rejects the whole candidate at bounds, and coalesces equal choices", async () => {
    const deck: ParsedDeck = { main: [entry(imported, 2), entry(pinned, 1), entry(imported, 1)], sideboard: [] };
    const expected = [
      row("main_deck", "Forest", 2, imported), row("main_deck", "Forest", 1, pinned), row("main_deck", "Forest", 1, imported),
    ];
    io.bounds.mockRejectedValueOnce(new Error("engine resource bound"));
    expect(await submitParsedDeck(deck)).toStrictEqual(expandParsedDeck(deck));
    expect(io.bounds).toHaveBeenLastCalledWith(expected);
    expectRows(await submitParsedDeck(deck), parsedProjection, expected);
    usePreferencesStore.setState({ artOverrides: { [forest]: pin(pinned) } });
    expectRows(await submitParsedDeck(deck), parsedProjection, [row("main_deck", "Forest", 4, pinned)]);
  });

  it("counts projected copies with a fractional parsed count and keeps sideboard rows separate", async () => {
    const deck: ParsedDeck = { main: [entry(imported, 1.5)], sideboard: [entry(pinned, 1)] };
    expectRows(await submitParsedDeck(deck), { ...parsedProjection, main_deck: ["Forest", "Forest"], sideboard: ["Forest"] }, [
      row("main_deck", "Forest", 2, imported), row("sideboard", "Forest", 1, pinned),
    ]);
  });

  it.each([[], [row("main_deck", "Forest", 1, imported)]].map((printings) => ({ printings })))(
    "honors the existing sidecar with competing owner preferences: $printings",
    async ({ printings }) => {
      usePreferencesStore.setState({ artChain: newestChain, artOverrides: { [forest]: pin(pinned) } });
      const deck = { ...list, printings };
      const stateRead = vi.spyOn(usePreferencesStore, "getState");
      try {
        expect(await submitDeckList(deck)).toBe(deck);
        expect(stateRead).not.toHaveBeenCalled();
        expect(io.face).not.toHaveBeenCalled();
        expect(io.printings).not.toHaveBeenCalled();
        expect(io.bounds).not.toHaveBeenCalled();
      } finally {
        stateRead.mockRestore();
      }
      expectRows(await submitDeckList(list), list, [row("main_deck", "Forest", 4, pinned)]);
    },
  );

  it("captures the parsed source and owner preferences while metadata is pending", async () => {
    const deck: ParsedDeck = { main: [entry(imported, 4)], sideboard: [] };
    usePreferencesStore.setState({ artChain: newestChain, artOverrides: stalePin });
    const metadata = held<PrintingEntry[]>();
    io.printings.mockReturnValueOnce(metadata.promise);
    const submission = submitParsedDeck(deck);
    await vi.waitFor(() => expect(io.printings).toHaveBeenCalledWith(forest));
    deck.main[0].sourcePrinting!.collectorNumber = pinned.collector_number;
    usePreferencesStore.setState({ artChain: [missingSet], artOverrides: { [forest]: pin(newest) } });
    metadata.resolve(printings);
    expectRows(await submission, parsedProjection, [row("main_deck", "Forest", 4, imported)]);
    expectRows(await submitParsedDeck(deck), parsedProjection, [row("main_deck", "Forest", 4, newest)]);
    usePreferencesStore.setState({ artOverrides: {} });
    expectRows(await submitParsedDeck(deck), parsedProjection, [row("main_deck", "Forest", 4, pinned)]);
  });

  it("keeps renderer-aligned precedence for resolved Oracle IDs outside the catalog", async () => {
    const deck = detectAndParseDeck("Deck\n4 Forest (M21) 272");
    usePreferencesStore.setState({ artChain: newestChain });
    expectRows(await submitParsedDeck(deck), parsedProjection, [row("main_deck", "Forest", 4, imported)]);
    const uncovered = "uncovered-oracle";
    io.face.mockResolvedValue({ scryfall_oracle_id: uncovered });
    expectRows(await submitParsedDeck(deck), parsedProjection, [row("main_deck", "Forest", 4, newest)]);
    io.bounds.mockClear();
    usePreferencesStore.setState({ artOverrides: { [uncovered]: stalePin[forest] } });
    expect(await submitParsedDeck(deck)).toStrictEqual(expandParsedDeck(deck));
    expect(io.printings.mock.calls).toEqual([[forest], [uncovered], [uncovered]]);
    expect(io.bounds).not.toHaveBeenCalled();
  });
});

describe("submission selection and source contexts (V1)", () => {
  it("selects every copy in its own supplied entry context without changing names", async () => {
    const deck = separateSources();
    const result = await submitParsedDeck(deck);
    expect(result).toEqual({ ...expandParsedDeck(deck), printings: [row("main_deck", "Forest", 2, A), row("main_deck", "Forest", 3, B)] });
    expect(io.face).toHaveBeenCalledTimes(1);
    expect(io.printings).toHaveBeenCalledTimes(1);
    expect(deck.main[0].sourcePrinting).toEqual({ setCode: "aaa", collectorNumber: "001" });
  });

  it("honors a real single-source import and its owner's pin and chain", async () => {
    const deck = detectAndParseDeck("Deck\n2 Forest (AAA) 001");
    expect((await submitParsedDeck(deck)).printings).toEqual([row("main_deck", "Forest", 2, A)]);
    usePreferencesStore.setState({ artOverrides: { Forest: pin(C) } });
    expect((await submitParsedDeck(deck)).printings).toEqual([row("main_deck", "Forest", 2, C)]);
    usePreferencesStore.setState({ artOverrides: {}, artChain: [{ type: "newest" }] });
    expect((await submitParsedDeck(deck)).printings).toEqual([row("main_deck", "Forest", 2, D)]);
  });

  it("submits three imported Forest printings in main deck order", async () => {
    const one = { ...A, set: "one", collector_number: "276" };
    const dmu = { ...B, set: "dmu", collector_number: "277" };
    const neo = { ...C, set: "neo", collector_number: "292" };
    io.printings.mockResolvedValue([neo, dmu, one]);
    const deck = detectAndParseDeck("Deck\n4 Forest (ONE) 276\n3 Forest (DMU) 277\n5 Forest (NEO) 292");
    expect((await submitParsedDeck(deck)).printings).toEqual([
      row("main_deck", "Forest", 4, one),
      row("main_deck", "Forest", 3, dmu),
      row("main_deck", "Forest", 5, neo),
    ]);
  });

  it("uses valid pins rather than the pin's descriptive set and collector fields", async () => {
    usePreferencesStore.setState({ artOverrides: { Forest: pin(C) } });
    expect((await submitParsedDeck(separateSources())).printings).toEqual([row("main_deck", "Forest", 5, C)]);
  });

  it("obeys chain ordering and only consults a source when the chain asks", async () => {
    usePreferencesStore.setState({ artChain: [{ type: "set", setCode: "ddd", label: "D" }, { type: "source_printing" }] });
    expect((await submitParsedDeck(separateSources())).printings).toEqual([row("main_deck", "Forest", 5, D)]);
    usePreferencesStore.setState({ artChain: [{ type: "source_printing" }, { type: "newest" }] });
    expect((await submitParsedDeck(separateSources())).printings).toEqual([row("main_deck", "Forest", 2, A), row("main_deck", "Forest", 3, B)]);
  });

  it("never substitutes canonical art for a stale pin or an unmatched chain", async () => {
    usePreferencesStore.setState({ artOverrides: { Forest: pin({ ...A, id: "gone" }) }, artChain: [{ type: "newest" }] });
    expect(await submitParsedDeck(separateSources())).not.toHaveProperty("printings");
    usePreferencesStore.setState({ artChain: [] });
    expect((await submitParsedDeck(separateSources())).printings).toEqual([row("main_deck", "Forest", 2, A), row("main_deck", "Forest", 3, B)]);
    usePreferencesStore.setState({ artOverrides: {}, artChain: [{ type: "set", setCode: "missing", label: "Missing" }] });
    expect(await submitParsedDeck(separateSources())).not.toHaveProperty("printings");
    usePreferencesStore.setState({ artChain: [{ type: "oldest" }] });
    expect((await submitParsedDeck(separateSources())).printings).toEqual([row("main_deck", "Forest", 5, A)]);
  });

  it("takes the names-only fast path but resolves any nonempty override map", async () => {
    const deck = { main_deck: ["Forest"], sideboard: [] };
    expect(await submitDeckList(deck)).toEqual(deck);
    expect(io.face).not.toHaveBeenCalled();
    expect(io.printings).not.toHaveBeenCalled();
    expect(io.bounds).not.toHaveBeenCalled();
    usePreferencesStore.setState({ artOverrides: { Forest: pin(B) } });
    expect((await submitDeckList(deck)).printings).toEqual([row("main_deck", "Forest", 1, B)]);
    expect(io.face).toHaveBeenCalledWith("Forest");
    io.face.mockClear();
    usePreferencesStore.setState({ artOverrides: { Unrelated: pin(A) } });
    expect(await submitDeckList(deck)).not.toHaveProperty("printings");
    expect(io.face).toHaveBeenCalledWith("Forest");
  });

  it("emits sparse choices, not ordinal placeholders or defaults", async () => {
    const deck: ParsedDeck = {
      main: [{ name: "Forest", count: 1 }, { name: "Forest", count: 1, sourcePrinting: { setCode: "aaa", collectorNumber: "001" } }],
      sideboard: [],
    };
    expect((await submitParsedDeck(deck)).printings).toEqual([row("main_deck", "Forest", 1, A)]);
    expect(await submitParsedDeck(detectAndParseDeck("Deck\n2 Forest"))).not.toHaveProperty("printings");
    expect((await submitParsedDeck(separateSources())).printings).toEqual([row("main_deck", "Forest", 2, A), row("main_deck", "Forest", 3, B)]);
  });

  it.each([{ printings: [] }, { printings: [row("main_deck", "Forest", 1, A)] }])("passes an existing sidecar through without preference or metadata reads: %j", async ({ printings }) => {
    usePreferencesStore.setState({ artOverrides: { Forest: pin(B) } });
    const deck = { main_deck: ["Forest"], sideboard: [], printings };
    const stateRead = vi.spyOn(usePreferencesStore, "getState");
    expect(await submitDeckList(deck)).toBe(deck);
    expect(stateRead).not.toHaveBeenCalled();
    stateRead.mockRestore();
    expect(io.face).not.toHaveBeenCalled();
    expect(io.bounds).not.toHaveBeenCalled();
    expect((await submitDeckList({ main_deck: ["Forest"], sideboard: [] })).printings).toEqual([row("main_deck", "Forest", 1, B)]);
  });
});

describe("adjacent coalescing and engine bounds (V1a)", () => {
  it.each(["source", "pin"])("coalesces 2049 identical basics after %s selection", async (selection) => {
    if (selection === "pin") usePreferencesStore.setState({ artOverrides: { Forest: pin(A) } });
    const deck = detectAndParseDeck(`Deck\n2049 Forest${selection === "source" ? " (AAA) 001" : ""}`);
    const result = await submitParsedDeck(deck);
    expect(result.main_deck).toEqual(Array(2049).fill("Forest"));
    expect(result.printings).toEqual([row("main_deck", "Forest", 2049, A)]);
    expect(io.bounds).toHaveBeenCalledWith([row("main_deck", "Forest", 2049, A)]);
  });

  it("preserves A/B/A order and only coalesces equal outcomes after source selection", async () => {
    const deck: ParsedDeck = {
      main: [A, B, A].map((printing) => ({
        name: "Forest", count: 1, sourcePrinting: { setCode: printing.set, collectorNumber: printing.collector_number },
      })),
      sideboard: [],
    };
    expect((await submitParsedDeck(deck)).printings).toEqual([row("main_deck", "Forest", 1, A), row("main_deck", "Forest", 1, B), row("main_deck", "Forest", 1, A)]);
    usePreferencesStore.setState({ artOverrides: { Forest: pin(C) } });
    expect((await submitParsedDeck(deck)).printings).toEqual([row("main_deck", "Forest", 3, C)]);
  });

  it("omits the whole candidate on engine rejection, not a prefix", async () => {
    io.bounds.mockRejectedValueOnce(new Error("engine resource bound"));
    expect(await submitParsedDeck(separateSources())).toEqual(expandParsedDeck(separateSources()));
    expect(io.bounds).toHaveBeenCalledWith([row("main_deck", "Forest", 2, A), row("main_deck", "Forest", 3, B)]);
    expect((await submitParsedDeck(separateSources())).printings).toEqual([row("main_deck", "Forest", 2, A), row("main_deck", "Forest", 3, B)]);
  });
});

describe("section and engine identity preservation (V2)", () => {
  it.each(SECTIONS)("annotates the submitted %s section without inferring a game zone", async (section) => {
    usePreferencesStore.setState({ artOverrides: { Forest: pin(C) } });
    const deck = { main_deck: [], sideboard: [], [section]: ["Forest", "Forest"], bracket_tier: "cedh", sticker_sheets: ["Forest"] };
    expect(await submitDeckList(deck)).toEqual({ ...deck, printings: [row(section, "Forest", 2, C)] });
    expect(deck).not.toHaveProperty("printings");
  });

  it("preserves all parsed sections and keeps main source out of string-only sections", async () => {
    const deck: ParsedDeck = {
      main: [{ name: "Forest", count: 2, sourcePrinting: { setCode: "aaa", collectorNumber: "001" } }],
      sideboard: [{ name: "Forest", count: 1, sourcePrinting: { setCode: "bbb", collectorNumber: "002" } }],
      commander: ["Forest"], companion: "Forest", planar_deck: ["Forest"], scheme_deck: ["Forest"],
      signature_spell: ["Forest"], sticker_sheets: ["Forest"],
    };
    expect(await submitParsedDeck(deck)).toEqual({ ...expandParsedDeck(deck), printings: [row("main_deck", "Forest", 2, A), row("sideboard", "Forest", 1, B)] });
    usePreferencesStore.setState({ artOverrides: { Forest: pin(C) } });
    expect((await submitParsedDeck(deck)).printings).toEqual([
      row("main_deck", "Forest", 2, C), row("sideboard", "Forest", 1, C),
      ...["commander", "companion", "planar_deck", "scheme_deck", "signature_spell"].map((section) => row(section as DeckSection, "Forest", 1, C)),
    ]);
  });

  it("does not annotate sticker sheets, even when they name a resolvable pinned card", async () => {
    usePreferencesStore.setState({ artOverrides: { Forest: pin(A) } });
    expect(await submitDeckList({ main_deck: [], sideboard: [], sticker_sheets: ["Forest"] })).toEqual({ main_deck: [], sideboard: [], sticker_sheets: ["Forest"] });
    expect(io.face).not.toHaveBeenCalled();
    expect((await submitDeckList({ main_deck: ["Forest"], sideboard: [], sticker_sheets: ["Forest"] })).printings).toEqual([row("main_deck", "Forest", 1, A)]);
  });

  it("resolves qualified homonyms through exact engine face identity", async () => {
    const names = ["Twin [oracle-a]", "Twin [oracle-b]"];
    io.face.mockImplementation(async (name: string) => ({ scryfall_oracle_id: name === names[0] ? "oracle-a" : name === names[1] ? "oracle-b" : "wrong-oracle" }));
    usePreferencesStore.setState({ artOverrides: { "oracle-a": pin(A), "oracle-b": pin(B), "wrong-oracle": pin(C) } });
    const result = await submitDeckList({ main_deck: names, sideboard: [] });
    expect(result.main_deck).toEqual(names);
    expect(result.printings).toEqual([row("main_deck", names[0], 1, A), row("main_deck", names[1], 1, B)]);
    expect(io.face.mock.calls).toEqual(names.map((name) => [name]));
  });

  it.each([null, {}, { scryfall_oracle_id: "" }, { scryfall_oracle_id: 7 }])("omits unavailable engine identity %j alongside a live sourced sibling", async (face) => {
    io.face.mockResolvedValueOnce(face);
    const result = await submitParsedDeck(detectAndParseDeck("Deck\n1 Unknown (AAA) 001\n1 Forest (AAA) 001"));
    expect(result.printings).toEqual([row("main_deck", "Forest", 1, A)]);
    expect(result.main_deck).toEqual(["Unknown", "Forest"]);
  });

  it("omits failed metadata without failing the submission or losing resolved siblings", async () => {
    io.printings.mockRejectedValueOnce(new Error("offline"));
    const result = await submitParsedDeck(detectAndParseDeck("Deck\n1 Island (AAA) 001\n1 Forest (BBB) 002"));
    expect(result.printings).toEqual([row("main_deck", "Forest", 1, B)]);
    expect(result.main_deck).toEqual(["Island", "Forest"]);
  });
});

describe("frozen inputs and bounded preparation (V3)", () => {
  it("deep-copies nested preferences once for a batch before metadata waits", async () => {
    const chain = { type: "set" as const, setCode: "aaa", label: "A" };
    const override = pin(A);
    usePreferencesStore.setState({ artChain: [chain], artOverrides: { Forest: override } });
    const snapshot = captureSubmissionArtPreferences();
    const metadata = held<PrintingEntry[]>();
    io.printings.mockReturnValue(metadata.promise);
    const first = submitDeckList({ main_deck: ["Forest", "Island"], sideboard: [] }, snapshot);
    await vi.waitFor(() => expect(io.printings).toHaveBeenCalledTimes(2));
    chain.setCode = "bbb";
    override.scryfallId = "b";
    usePreferencesStore.setState({ artChain: [{ type: "newest" }], artOverrides: { Forest: pin(C) } });
    const second = submitDeckList({ main_deck: ["Forest", "Island"], sideboard: [] }, snapshot);
    metadata.resolve(CATALOG);
    const expected = [row("main_deck", "Forest", 1, A), row("main_deck", "Island", 1, A)];
    expect((await first).printings).toEqual(expected);
    expect((await second).printings).toEqual(expected);
    expect((await submitDeckList({ main_deck: ["Forest", "Island"], sideboard: [] })).printings).toEqual([row("main_deck", "Forest", 1, C), row("main_deck", "Island", 1, D)]);
  });

  it.each(["mutate source", "replace source"])("captures entry values before await: %s", async (mutation) => {
    const deck = separateSources();
    const metadata = held<PrintingEntry[]>();
    io.printings.mockReturnValue(metadata.promise);
    const submission = submitParsedDeck(deck);
    await vi.waitFor(() => expect(io.printings).toHaveBeenCalled());
    if (mutation === "mutate source") {
      deck.main[0].sourcePrinting!.setCode = "bbb";
      deck.main[0].sourcePrinting!.collectorNumber = "002";
    } else {
      deck.main[0].sourcePrinting = { setCode: "bbb", collectorNumber: "002" };
    }
    metadata.resolve(CATALOG);
    expect((await submission).printings).toEqual([row("main_deck", "Forest", 2, A), row("main_deck", "Forest", 3, B)]);
    expect((await submitParsedDeck(deck)).printings).toEqual([row("main_deck", "Forest", 5, B)]);
  });

  it.each(["parsed", "list"])("copies present optional arrays before await for %s input", async (kind) => {
    usePreferencesStore.setState({ artOverrides: { Forest: pin(A), Island: pin(B) } });
    const commander = ["Forest"];
    const stickers = ["old sheet"];
    const parsed: ParsedDeck = { main: [], sideboard: [], commander, sticker_sheets: stickers };
    const list = { main_deck: [], sideboard: [], commander, sticker_sheets: stickers, bracket_tier: "core" };
    const metadata = held<PrintingEntry[]>();
    io.printings.mockReturnValue(metadata.promise);
    const submission = kind === "parsed" ? submitParsedDeck(parsed) : submitDeckList(list);
    await vi.waitFor(() => expect(io.printings).toHaveBeenCalled());
    commander[0] = "Island";
    stickers[0] = "new sheet";
    metadata.resolve(CATALOG);
    const result = await submission;
    expect(result.commander).toEqual(["Forest"]);
    expect(result.sticker_sheets).toEqual(["old sheet"]);
    expect(result.printings).toEqual([row("commander", "Forest", 1, A)]);
    const later = kind === "parsed" ? await submitParsedDeck(parsed) : await submitDeckList(list);
    expect(later.commander).toEqual(["Island"]);
    expect(later.sticker_sheets).toEqual(["new sheet"]);
    expect(later.printings).toEqual([row("commander", "Island", 1, B)]);
  });

  it.each(["identity", "catalog", "bounds"])("returns by 5000 ms while %s is held and never patches a returned deck", async (stage) => {
    vi.useFakeTimers();
    const pending = held<never>();
    if (stage === "identity") io.face.mockReturnValueOnce(pending.promise);
    if (stage === "catalog") io.printings.mockReturnValueOnce(pending.promise);
    if (stage === "bounds") io.bounds.mockReturnValueOnce(pending.promise);
    let result: SubmissionDeck | undefined;
    const promise = submitParsedDeck(separateSources()).then((deck) => { result = deck; return deck; });
    await vi.advanceTimersByTimeAsync(4999);
    expect(result).toBeUndefined();
    await vi.advanceTimersByTimeAsync(1);
    expect(result).toEqual(expandParsedDeck(separateSources()));
    const returned = await promise;
    const bytes = JSON.stringify(returned);
    // The real value type depends on the deliberately held I/O boundary.
    const release = pending.resolve as (value: unknown) => void;
    release(stage === "identity" ? { scryfall_oracle_id: "Forest" } : stage === "catalog" ? CATALOG : undefined);
    await vi.advanceTimersByTimeAsync(10000);
    expect(JSON.stringify(returned)).toBe(bytes);
    expect(vi.getTimerCount()).toBe(0);
    expect((await submitParsedDeck(separateSources())).printings).toEqual([row("main_deck", "Forest", 2, A), row("main_deck", "Forest", 3, B)]);
  });

  it("omits resolved siblings too when another lookup consumes the whole deadline", async () => {
    vi.useFakeTimers();
    const catalog = held<PrintingEntry[]>();
    io.printings.mockImplementation((oracleId: string) => oracleId === "Island" ? catalog.promise : Promise.resolve(CATALOG));
    const deck = detectAndParseDeck("Deck\n1 Forest (AAA) 001\n1 Island (BBB) 002");
    const submission = submitParsedDeck(deck);
    await vi.advanceTimersByTimeAsync(5000);
    const returned = await submission;
    expect(returned).toEqual(expandParsedDeck(deck));
    expect(io.bounds).not.toHaveBeenCalled();
    catalog.resolve(CATALOG);
    await vi.advanceTimersByTimeAsync(0);
    expect(returned).not.toHaveProperty("printings");
    expect((await submitParsedDeck(deck)).printings).toEqual([row("main_deck", "Forest", 1, A), row("main_deck", "Island", 1, B)]);
  });

  it("shares the deadline with the final bounds check instead of granting another 5000 ms", async () => {
    vi.useFakeTimers();
    const catalog = held<PrintingEntry[]>();
    const bounds = held<void>();
    io.printings.mockReturnValueOnce(catalog.promise);
    io.bounds.mockReturnValueOnce(bounds.promise);
    let result: SubmissionDeck | undefined;
    const submission = submitParsedDeck(separateSources()).then((deck) => { result = deck; return deck; });
    await vi.advanceTimersByTimeAsync(4900);
    catalog.resolve(CATALOG);
    await vi.advanceTimersByTimeAsync(0);
    expect(io.bounds).toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(99);
    expect(result).toBeUndefined();
    await vi.advanceTimersByTimeAsync(1);
    expect(result).toEqual(expandParsedDeck(separateSources()));
    bounds.resolve();
    await vi.advanceTimersByTimeAsync(0);
    expect(await submission).not.toHaveProperty("printings");
    expect((await submitParsedDeck(separateSources())).printings).toEqual([row("main_deck", "Forest", 2, A), row("main_deck", "Forest", 3, B)]);
  });

  it("retains valid annotations when metadata and validation finish just before the deadline", async () => {
    vi.useFakeTimers();
    const catalog = held<PrintingEntry[]>();
    io.printings.mockReturnValueOnce(catalog.promise);
    const submission = submitParsedDeck(separateSources());
    await vi.advanceTimersByTimeAsync(4999);
    catalog.resolve(CATALOG);
    await vi.advanceTimersByTimeAsync(0);
    expect((await submission).printings).toEqual([row("main_deck", "Forest", 2, A), row("main_deck", "Forest", 3, B)]);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("decorates a saved HostPile with the supplied batch snapshot but leaves default and fixed seats empty", async () => {
    localStorage.setItem(`${STORAGE_KEY_PREFIX}Pile`, JSON.stringify(separateSources()));
    usePreferencesStore.setState({ artOverrides: { Forest: pin(A) } });
    const snapshot = captureSubmissionArtPreferences();
    usePreferencesStore.setState({ artOverrides: { Forest: pin(B) } });
    expect((await pileSeatDeck("Dandan", { type: "SavedDeck", name: "Pile" }, snapshot))?.printings).toEqual([row("main_deck", "Forest", 5, A)]);
    io.face.mockClear();
    expect((await pileSeatDeck("Dandan", { type: "Default" }))?.main_deck).toEqual([]);
    io.supply.mockResolvedValueOnce("EngineFixed");
    expect((await pileSeatDeck("Momir", { type: "SavedDeck", name: "Pile" }))?.main_deck).toEqual([]);
    expect(io.face).not.toHaveBeenCalled();
    expect(await pileSeatDeck("Dandan", { type: "SavedDeck", name: "missing" })).toBeNull();
    expect((await pileSeatDeck("Dandan", { type: "SavedDeck", name: "Pile" }))?.printings).toEqual([row("main_deck", "Forest", 5, B)]);
  });
});

describe("ordered Commander submission", () => {
  const rograkh = "Rograkh, Son of Rohgahh";
  const alias = "ROGRAKH, SON OF ROHGAHH";
  const ardenn = "Ardenn, Intrepid Archaeologist";
  const canon = { ...A, id: "a4fab67f-00c2-4125-9262-d21a29411797", set: "cmr", collector_number: "197", finishes: ["nonfoil", "foil"] };
  const etched = { ...canon, id: "c7e7c27a-47e4-47d1-90b3-88a936839cbc", collector_number: "575", finishes: ["etched"] };
  const ardennEtched = { ...etched, id: "6eb712a0-b648-460b-8d3d-7d920ed11a8c", collector_number: "549" };
  const etchedRow = { ...row("commander", rograkh, 1, etched), printing: { set_code: "cmr", collector_number: "575", finish: "etched" } };
  const ardennRow = { ...row("commander", ardenn, 1, ardennEtched), printing: { set_code: "cmr", collector_number: "549", finish: "etched" } };

  function parsed(first = alias) {
    return detectAndParseDeck(`Commander\n1 ${first}\n1 ${rograkh} (CMR) 575 *E*\nDeck\n58 Mountain`);
  }

  beforeEach(() => {
    io.face.mockImplementation(async (name: string) => {
      const face = name === alias ? rograkh : name;
      return { name: face, round_trip_name: face, scryfall_oracle_id: face };
    });
    io.printings.mockImplementation(async (name: string) =>
      name === rograkh ? [canon, etched] : name === ardenn ? [ardennEtched] : [],
    );
    io.resolveFinishes.mockImplementation(async (inputs: { finishes?: string[] }[]) =>
      inputs.map(({ finishes }) => finishes?.includes("nonfoil") ? "nonfoil" : "etched"),
    );
  });

  it("submits the ordered saved second-slot edit without transferring its finish to the first", async () => {
    const title = "Editor partners";
    const commander = [
      { name: ardenn, sourcePrinting: { setCode: "cmr", collectorNumber: "549" }, finishIntent: "etched" },
      { name: rograkh, sourcePrinting: { setCode: "cmr", collectorNumber: "197" }, finishIntent: "foil" },
    ];
    localStorage.setItem(STORAGE_KEY_PREFIX + title, JSON.stringify({
      format: "Commander", main: [{ name: "Mountain", count: 98 }], sideboard: [], commander,
    }));
    io.resolveFinishes.mockImplementation(async (inputs: { intent?: string }[]) =>
      inputs.map(({ intent }) => intent === "foil" ? { foil: "standard" } : intent ?? "nonfoil"));
    const deck = loadSavedDeck(title)!;
    const submitted = await submitParsedDeck(deck);
    expect(submitted.commander).toEqual([ardenn, rograkh]);
    expect(submitted.printings).toEqual([
      ardennRow, { ...row("commander", rograkh, 1, canon), printing: { set_code: "cmr", collector_number: "197", finish: { foil: "standard" } } },
    ]);
    expect(deck.commander).toEqual(commander);
  });

  it("keeps Normal beside foil when both copies use CMR 197", async () => {
    const deck = detectAndParseDeck(`Commander\n1 ${rograkh} (CMR) 197\n1 ${rograkh} (CMR) 197 *F*\nDeck\n58 Mountain`);
    io.resolveFinishes.mockResolvedValue(["nonfoil", { foil: "standard" }]);
    const normal = row("commander", rograkh, 1, canon);
    expect((await submitParsedDeck(deck)).printings).toEqual([
      normal, { ...normal, printing: { ...normal.printing, finish: { foil: "standard" } } },
    ]);
  });

  it("leaves a selected source intact when it has neither catalog art nor a fallback", async () => {
    io.printings.mockResolvedValue([canon]);
    const deck = detectAndParseDeck(`Commander\n1 ${rograkh} (CMR) 575 *E*\nDeck\n99 Mountain`);
    const payload = await submitParsedDeck(deck);
    expect(payload.commander).toEqual([rograkh]);
    expect(io.printings).toHaveBeenCalledWith(rograkh);
    expect(payload.printings).toBeUndefined();
    expect(deck.commander).toEqual([{
      name: rograkh, sourcePrinting: { setCode: "cmr", collectorNumber: "575" }, finishIntent: "etched",
    }]);
  });

  it("passes the sole available finishes for printed Commander submissions to the codec", async () => {
    const minstrel = "The Wandering Minstrel";
    const surge = { ...canon, id: "fe9cd860-1b4e-48ec-be30-e0ec4ca75e26", set: "fin", collector_number: "548",
      games: ["paper", "mtgo"], finishes: ["foil"], promo_types: ["surgefoil"] };
    io.printings.mockImplementation(async (name: string) => name === minstrel ? [surge] : [ardennEtched]);
    io.resolveFinishes.mockResolvedValueOnce([{ foil: "surge" }]).mockResolvedValueOnce(["etched"]);
    const solo = detectAndParseDeck(`Commander\n1 ${minstrel} (FIN) 548`);
    const partner = detectAndParseDeck(`Commander\n1 ${ardenn} (CMR) 549`);
    expect((await submitParsedDeck(solo)).printings).toEqual([{
      ...row("commander", minstrel, 1, surge), printing: { set_code: "fin", collector_number: "548", finish: { foil: "surge" } },
    }]);
    expect((await submitParsedDeck(partner)).printings).toEqual([ardennRow]);
    expect(io.resolveFinishes).toHaveBeenNthCalledWith(1, [{
      intent: undefined, games: ["paper", "mtgo"], finishes: ["foil"], promo_types: ["surgefoil"],
    }]);
  });

  it("preserves both bound finishes while unrelated canonical art is pending", async () => {
    vi.useFakeTimers();
    const canonPending = held<PrintingEntry | undefined>();
    io.canonical.mockImplementation((name: string) =>
      name === ardenn ? canonPending.promise : Promise.resolve(undefined),
    );
    io.resolveFinishes.mockResolvedValue([{ foil: "standard" }, "etched"]);
    const deck = detectAndParseDeck(`Commander\n1 ${rograkh} (CMR) 197 *F*\n1 ${rograkh} (CMR) 575 *E*\n1 ${ardenn}\nDeck\n58 Mountain`);
    const pending = submitParsedDeck(deck);
    await vi.advanceTimersByTimeAsync(0);
    const first = row("commander", rograkh, 1, canon);
    const expected = [
      { ...first, printing: { ...first.printing, finish: { foil: "standard" } } }, etchedRow,
    ];
    expect(io.canonical).toHaveBeenCalledWith(ardenn, [ardennEtched]);
    expect(io.bounds).toHaveBeenNthCalledWith(1, [first, row("commander", rograkh, 1, etched)]);
    expect(io.bounds).toHaveBeenNthCalledWith(2, expected);
    await vi.advanceTimersByTimeAsync(5000);
    const result = await pending;
    expect(result.printings).toEqual(expected);
    canonPending.resolve(ardennEtched);
    await vi.advanceTimersByTimeAsync(0);
    expect(result.printings).toEqual(expected);
    expect(io.bounds).toHaveBeenCalledTimes(2);
  });

  it("retains Rograkh's canonical foil at expiry after Ardenn's publication blocks the queue", async () => {
    vi.useFakeTimers();
    const ardennBounds = held<void>();
    const rograkhCatalog = held<PrintingEntry[]>();
    const mountain = held<unknown>();
    const lookupFace = io.face.getMockImplementation()!;
    const lookupCatalog = io.printings.getMockImplementation()!;
    io.face.mockImplementation((name: string) => name === "Mountain" ? mountain.promise : lookupFace(name));
    io.printings.mockImplementation((name: string) => name === rograkh ? rograkhCatalog.promise : lookupCatalog(name));
    io.canonical.mockResolvedValue(canon);
    io.bounds.mockReturnValueOnce(ardennBounds.promise);
    io.resolveFinishes.mockImplementation(async ([{ intent }]: { intent?: string }[]) => {
      if (intent === "foil") {
        await new Promise<void>((resolve) => window.setTimeout(resolve, 10));
        return [{ foil: "standard" }];
      }
      return ["etched"];
    });

    const deck = detectAndParseDeck(`Commander\n1 ${ardenn} (CMR) 549 *E*\n1 ${rograkh} *F*\nDeck\n49 Plains\n49 Mountain`);
    const pending = submitParsedDeck(deck);
    await vi.advanceTimersByTimeAsync(0);
    const ardennArt = row("commander", ardenn, 1, ardennEtched);
    expect(io.bounds).toHaveBeenCalledWith([ardennArt]);
    rograkhCatalog.resolve([canon, etched]);
    await vi.advanceTimersByTimeAsync(4999);
    expect(io.bounds.mock.calls).toEqual([[[ardennArt]]]);
    ardennBounds.resolve();
    await vi.advanceTimersByTimeAsync(1);

    const foil = row("commander", rograkh, 1, canon);
    const expected = [ardennRow, { ...foil, printing: { ...foil.printing, finish: { foil: "standard" } } }];
    expect((await pending).printings).toEqual(expected);
    expect(io.canonical).toHaveBeenCalledWith(rograkh, [canon, etched]);
    expect(io.bounds).toHaveBeenCalledWith(expected);
    mountain.resolve(await lookupFace("Mountain"));
    await vi.advanceTimersByTimeAsync(10);
  });

  it("publishes Ardenn's etched finish while Rograkh's face lookup is pending", async () => {
    vi.useFakeTimers();
    const face = held<unknown>();
    const realLookup = io.face.getMockImplementation()!;
    io.face.mockImplementation((name: string) => name === rograkh ? face.promise : realLookup(name));
    const deck = detectAndParseDeck(`Commander\n1 ${ardenn} (CMR) 549 *E*\n1 ${rograkh} (CMR) 197 *F*\nDeck\n49 Plains\n49 Mountain`);
    const pending = submitParsedDeck(deck);
    await vi.advanceTimersByTimeAsync(0);
    expect(io.face).toHaveBeenCalledWith(rograkh);
    expect(io.bounds).toHaveBeenCalledWith([row("commander", ardenn, 1, ardennEtched)]);
    await vi.advanceTimersByTimeAsync(5000);
    const result = await pending;
    expect(result.commander).toEqual([ardenn, rograkh]);
    expect(result.printings).toEqual([ardennRow]);
    expect(io.bounds).toHaveBeenCalledWith([ardennRow]);
    const returnedBytes = JSON.stringify(result);
    face.resolve(await realLookup(rograkh));
    await vi.advanceTimersByTimeAsync(0);
    expect(JSON.stringify(result)).toBe(returnedBytes);
  });

  it("publishes both Commander finishes while Mountain's face lookup is pending", async () => {
    vi.useFakeTimers();
    const mountain = held<unknown>();
    const realLookup = io.face.getMockImplementation()!;
    io.face.mockImplementation((name: string) => name === "Mountain" ? mountain.promise : realLookup(name));
    io.resolveFinishes.mockImplementation(async (inputs: { intent?: string }[]) =>
      inputs.map(({ intent }) => intent === "foil" ? { foil: "standard" } : "etched"),
    );
    const deck = detectAndParseDeck(`Commander\n1 ${ardenn} (CMR) 549 *E*\n1 ${rograkh} (CMR) 197 *F*\nDeck\n49 Plains\n49 Mountain`);
    const pending = submitParsedDeck(deck);
    await vi.advanceTimersByTimeAsync(0);
    expect(io.face).toHaveBeenCalledWith("Mountain");
    expect(io.printings).toHaveBeenCalledWith(ardenn);
    expect(io.printings).toHaveBeenCalledWith(rograkh);
    await vi.advanceTimersByTimeAsync(5000);
    const result = await pending;
    const foil = row("commander", rograkh, 1, canon);
    const expected = [ardennRow, { ...foil, printing: { ...foil.printing, finish: { foil: "standard" } } }];
    expect(result.commander).toEqual([ardenn, rograkh]);
    expect(result.printings).toEqual(expected);
    expect(io.bounds).toHaveBeenCalledWith([row("commander", ardenn, 1, ardennEtched), foil]);
    expect(io.bounds).toHaveBeenCalledWith(expected);
    const returnedBytes = JSON.stringify(result);
    mountain.resolve(await realLookup("Mountain"));
    await vi.advanceTimersByTimeAsync(0);
    expect(JSON.stringify(result)).toBe(returnedBytes);
  });

  it.each([
    { section: "main_deck", combinedReady: true },
    { section: "sideboard", combinedReady: false },
  ] as const)("preserves the printed $section at expiry during Commander validation", async ({ section, combinedReady }) => {
    vi.useFakeTimers();
    const gandalf = "Gandalf the Grey";
    const gandalfOracle = "dfd12e3c-2b2a-4461-a08d-09d4e6c4626e";
    const islandOracle = "b2c6aa39-2d2a-459c-a555-fb48ba993373";
    const gandalfPrinting: PrintingEntry = {
      ...A, id: "d0ff7dea-1ed2-4987-b42a-6d1d8c493f5a", set: "ltr", collector_number: "322",
      set_name: "The Lord of the Rings: Tales of Middle-earth", released_at: "2023-06-23",
      games: ["paper", "mtgo"], finishes: ["nonfoil", "foil"],
    };
    const islandPrinting: PrintingEntry = {
      ...A, id: "0e443748-edf1-4499-9507-3649dd57ee95", set: "j25", collector_number: "86",
      set_name: "Foundations Jumpstart", released_at: "2024-11-15", games: ["paper"], finishes: ["nonfoil"],
    };
    const gandalfCatalog = held<PrintingEntry[]>();
    const islandCatalog = held<PrintingEntry[]>();
    const combinedBounds = held<void>();
    const finishes = held<unknown>();
    io.face.mockImplementation(async (name: string) => ({
      name, round_trip_name: name,
      scryfall_oracle_id: name === gandalf ? gandalfOracle : name === "Island" ? islandOracle : name,
    }));
    io.printings.mockImplementation((id: string) => id === gandalfOracle ? gandalfCatalog.promise
      : id === islandOracle ? islandCatalog.promise : Promise.resolve([]));
    io.bounds.mockImplementation((rows: DeckPrinting[]) => !combinedReady && rows.length === 2
      ? combinedBounds.promise
      : new Promise<void>((resolve) => window.setTimeout(resolve, 70)));
    io.resolveFinishes.mockReturnValue(finishes.promise);

    const deck = detectAndParseDeck(`Commander\n1 ${gandalf} (LTR) 322\nDeck\n${section === "sideboard"
      ? "99 Mountain\nSideboard\n" : "98 Mountain\n"}1 Island (J25) 86`);
    const pending = submitParsedDeck(deck);
    const gandalfRow = row("commander", gandalf, 1, gandalfPrinting);
    const islandRow = row(section, "Island", 1, islandPrinting);
    await vi.advanceTimersByTimeAsync(4860);
    gandalfCatalog.resolve([gandalfPrinting]);
    await vi.advanceTimersByTimeAsync(60);
    expect(io.bounds).toHaveBeenCalledWith([gandalfRow]);
    islandCatalog.resolve([islandPrinting]);
    await vi.advanceTimersByTimeAsync(80);

    const result = await pending;
    expect(result.commander).toEqual([gandalf]);
    expect(result[section]).toContain("Island");
    const expected = combinedReady ? [islandRow, gandalfRow] : [islandRow];
    expect(result.printings).toEqual(expected);
    expect(io.bounds).toHaveBeenCalledWith([islandRow]);
    expect(io.bounds).toHaveBeenCalledWith([islandRow, gandalfRow]);
    combinedBounds.resolve();
    finishes.resolve(["nonfoil"]);
    await vi.advanceTimersByTimeAsync(0);
    expect(result.printings).toEqual(expected);
  });

  it.each([rograkh, alias])("fills the unannotated first occurrence when both spellings identify Rograkh (%s)", async (first) => {
    io.canonical.mockImplementation(async (name: string) => name === rograkh ? canon : undefined);
    const deck = parsed(first);
    expect(deck.commander?.[0]).toBe(first);
    const submitted = await submitParsedDeck(deck);
    expect(submitted.commander).toEqual([first, rograkh]);
    expect(submitted.printings).toEqual([row("commander", rograkh, 1, canon), etchedRow]);
  });

  it.each(["missing fill", "unknown identity", "art-only deadline"])("withholds the later annotation after %s", async (mode) => {
    const realLookup = io.face.getMockImplementation()!;
    if (mode !== "missing fill") io.face.mockImplementation(async (name) => name === alias ? null : realLookup(name));
    const pending = held<unknown>();
    if (mode === "art-only deadline") {
      vi.useFakeTimers();
      io.resolveFinishes.mockReturnValue(pending.promise);
    }
    const deck = parsed();
    const submission = submitParsedDeck(deck);
    if (mode === "art-only deadline") {
      await vi.advanceTimersByTimeAsync(0);
      expect(io.resolveFinishes).toHaveBeenCalledWith([expect.objectContaining({ intent: "etched" })]);
      await vi.advanceTimersByTimeAsync(5000);
    }
    const payload = await submission;
    expect(payload.commander).toEqual([alias, rograkh]);
    expect(io.face).toHaveBeenCalledWith(rograkh);
    expect(io.printings).toHaveBeenCalledWith(rograkh);
    expect(io.resolveFinishes).toHaveBeenCalledWith([expect.objectContaining({ intent: "etched" })]);
    expect(payload.printings).toBeUndefined();
    expect(deck.commander?.[1]).toMatchObject({ name: rograkh, finishIntent: "etched" });
    if (mode === "art-only deadline") {
      pending.resolve(["etched"]);
      await vi.advanceTimersByTimeAsync(0);
      expect(io.bounds).not.toHaveBeenCalled();
      expect(payload.printings).toBeUndefined();
    }
  });

  it.each(["published", "validating"] as const)("withdraws a newly ambiguous Commander stream while %s", async (stage) => {
    vi.useFakeTimers();
    const ambiguous = "The Wandering Minstrel";
    const face = held<unknown>();
    const catalog = held<PrintingEntry[]>();
    const bounds = held<void>();
    const nextBounds = held<void>();
    const realLookup = io.face.getMockImplementation()!;
    const realCatalog = io.printings.getMockImplementation()!;
    io.face.mockImplementation((name) => name === ambiguous ? face.promise : realLookup(name));
    io.printings.mockImplementation((id) => id === ambiguous ? catalog.promise : realCatalog(id));
    io.bounds
      .mockReturnValueOnce(stage === "validating" ? bounds.promise : Promise.resolve())
      .mockReturnValueOnce(nextBounds.promise);
    const deck = detectAndParseDeck(`Commander\n1 ${ardenn} (CMR) 549 *E*\n1 ${rograkh} (CMR) 575 *E*\n1 ${ambiguous}\nDeck\n58 Mountain`);
    const pending = submitParsedDeck(deck);
    const unaffected = row("commander", ardenn, 1, ardennEtched);
    await vi.advanceTimersByTimeAsync(0);
    expect(io.bounds).toHaveBeenCalledWith([unaffected, row("commander", rograkh, 1, etched)]);
    face.resolve({ name: rograkh, round_trip_name: `${rograkh} [different oracle]`, scryfall_oracle_id: ambiguous });
    await vi.advanceTimersByTimeAsync(0);
    expect(io.printings).toHaveBeenCalledWith(ambiguous);
    if (stage === "validating") bounds.resolve();
    await vi.advanceTimersByTimeAsync(5000);
    const result = await pending;
    expect(result.commander).toEqual([ardenn, rograkh, ambiguous]);
    expect(result.printings).toEqual([unaffected]);
    bounds.resolve();
    nextBounds.resolve();
    catalog.resolve([]);
    await vi.advanceTimersByTimeAsync(0);
    expect(result.printings).toEqual([unaffected]);
  });

  it.each(["selected finish", "art only"] as const)("retains the independently validated %s across the fill deadline", async (snapshot) => {
    vi.useFakeTimers();
    const canonical = held<PrintingEntry | undefined>();
    const finishes = held<unknown>();
    io.canonical.mockImplementation((name: string) => name === rograkh ? canonical.promise : Promise.resolve(undefined));
    if (snapshot === "art only") io.resolveFinishes.mockReturnValue(finishes.promise);
    const deck = parsed();
    deck.commander!.push({
      name: ardenn, sourcePrinting: { setCode: "cmr", collectorNumber: "549" }, finishIntent: "etched",
    });
    const pending = submitParsedDeck(deck);
    await vi.advanceTimersByTimeAsync(0);
    expect(io.bounds).toHaveBeenNthCalledWith(1, [row("commander", ardenn, 1, ardennEtched)]);
    expect(io.resolveFinishes).toHaveBeenCalledWith([
      expect.objectContaining({ intent: "etched" }), expect.objectContaining({ intent: "etched" }),
    ]);
    if (snapshot === "selected finish") expect(io.bounds).toHaveBeenNthCalledWith(2, [ardennRow]);
    await vi.advanceTimersByTimeAsync(5000);
    const result = await pending;
    const expected = [snapshot === "selected finish" ? ardennRow : row("commander", ardenn, 1, ardennEtched)];
    expect(result.printings).toEqual(expected);
    canonical.resolve(canon);
    finishes.resolve(["etched", "etched"]);
    await vi.advanceTimersByTimeAsync(0);
    expect(result.printings).toEqual(expected);
  });
});
