import { act, cleanup, fireEvent, render, renderHook, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { loadSavedDeck, STORAGE_KEY_PREFIX } from "../../../constants/storage";
import {
  installFifoWebLocks, resetSavedDeckLibraryForTests, uninstallWebLocks,
} from "../../../test/helpers/webLocks";
import { exportMtgaDeck, parseMtgaDeck } from "../../../services/deckParser";
import { submitParsedDeck } from "../../../services/deckSubmission";
import type { PrintingEntry, ScryfallCard } from "../../../services/scryfall";
import { DeckCardContextMenu } from "../DeckCardContextMenu";
import { PrintingPickerModal } from "../PrintingPickerModal";
import { useDeckBuilder } from "../useDeckBuilder";

const mocks = vi.hoisted(() => ({
  cache: new Map(),
  cacheCards: vi.fn(),
  canonicalCardNames: vi.fn(async (names: string[]) => names),
  commanderEligible: vi.fn(async (_name: string) => false),
  partners: vi.fn(async (..._args: unknown[]) => [] as string[]),
  printings: vi.fn(),
}));

vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({
    canonicalCardNames: mocks.canonicalCardNames,
    getCardFaceData: async () => ({ scryfall_oracle_id: "witness" }),
    checkDeckPrintingsBounds: async () => undefined,
    resolveDeckPrintingFinishes: async (inputs: readonly { intent?: unknown }[]) =>
      inputs.map(({ intent }) => intent === "foil" ? { foil: "standard" } : "nonfoil"),
  }),
}));
vi.mock("../../../services/scryfall", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../services/scryfall")>(),
  getCardPrintings: mocks.printings,
}));
vi.mock("../../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: null, isLoading: false }),
}));
vi.mock("../../../hooks/useDeckCardData", () => ({
  useDeckCardData: () => ({ cardDataCache: mocks.cache, cacheCards: mocks.cacheCards }),
}));
vi.mock("../../../hooks/useDecks", () => ({ loadPreconDeckMap: async () => ({}) }));
vi.mock("../../../hooks/useBracketEstimate", () => ({ useBracketEstimate: () => ({ estimate: null, unsupported: true }) }));
vi.mock("../../../hooks/useDeckSignals", () => ({ useDeckSignals: () => ({ signals: null }) }));
vi.mock("../../../services/deckCompatibility", () => ({ evaluateDeckCompatibility: async () => { throw new Error("Engine unavailable in editor test"); } }));
vi.mock("../../../services/engineRuntime", () => ({
  isCardCommanderEligibleForFormat: mocks.commanderEligible,
  commanderCandidates: async () => [],
  commanderPartnerCandidates: mocks.partners,
  companionCandidates: async () => [],
  maxDeckCopies: async () => ({ type: "Unlimited" }),
  signatureSpellSelectionPolicy: async () => ({ type: "None" }),
}));

beforeEach(async () => {
  await resetSavedDeckLibraryForTests();
  installFifoWebLocks();
  mocks.commanderEligible.mockReset().mockResolvedValue(false);
  mocks.partners.mockReset().mockResolvedValue([]);
  mocks.printings.mockReset();
});
afterEach(async () => {
  cleanup();
  uninstallWebLocks();
  await resetSavedDeckLibraryForTests();
});

it("submits a name-based addition as an unmarked copy of the imported art", async () => {
  const name = "Eternal Witness";
  mocks.printings.mockResolvedValueOnce([{
    set: "cmm", collector_number: "286", games: ["paper"], finishes: ["foil", "nonfoil"],
  }]);
  const { result } = renderHook(() => useDeckBuilder({
    format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
  }));
  act(() => result.current.handleImport(parseMtgaDeck(`Deck\n1 ${name} (CMM) 286 *F*`)));
  act(() => result.current.handleAddCard({ name } as ScryfallCard));

  const submitted = await submitParsedDeck(result.current.deck, { artChain: [], artOverrides: {} });
  const art = { set_code: "cmm", collector_number: "286" };
  expect(submitted.main_deck).toEqual([name, name]);
  expect(submitted.printings).toEqual([
    { section: "main_deck", name, count: 1, printing: { ...art, finish: { foil: "standard" } } },
    { section: "main_deck", name, count: 1, printing: art },
  ]);
});

it("returns a name-only commander to the first printing group as an unmarked copy", () => {
  const name = "Squall, SeeD Mercenary";
  const { result } = renderHook(() => useDeckBuilder({
    format: "Commander", onFormatChange: vi.fn(), searchFilters: {} as never,
  }));
  const deck = parseMtgaDeck([
    "Commander", `1 ${name}`, "Deck", `2 ${name} (FIN) 243 *F*`, `1 ${name} (FIN) 547`,
  ].join("\n"));
  act(() => result.current.handleImport(deck));
  expect(result.current.commanders).toEqual([name]);
  const [marked, alternate] = result.current.deck.main;
  expect(marked.finishIntent).toBe("foil");
  expect(alternate.sourcePrinting?.collectorNumber).toBe("547");

  act(() => result.current.handleRemoveCommander(name));
  expect(result.current.commanders).toEqual([]);
  expect(result.current.deck.main).toEqual([
    marked,
    { name, count: 1, sourcePrinting: marked.sourcePrinting },
    alternate,
  ]);
});

it("moves, saves, reopens and edits the requested finish independently", async () => {
  const { result } = renderHook(() => useDeckBuilder({
    format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
  }));
  const deck = parseMtgaDeck("Deck\n1 Eternal Witness (CMM) 286\n1 Eternal Witness (CMM) 286 *F*");
  const [unmarked, marked] = deck.main;
  expect(marked.finishIntent).toBe("foil");
  act(() => {
    result.current.handleImport(deck);
    result.current.handleDeckNameChange("Finish test");
  });
  act(() => result.current.handleMoveCard(marked, "main"));
  expect(result.current.deck.main).toEqual([unmarked]);
  expect(result.current.deck.sideboard).toEqual([marked]);
  await act(async () => expect(await result.current.handleSave()).toBe("saved"));
  expect(loadSavedDeck("Finish test")).toMatchObject({ main: [unmarked], sideboard: [marked] });

  act(() => result.current.handleImport({ main: [], sideboard: [] }));
  await act(async () => expect(await result.current.handleLoad("Finish test")).toBe(true));
  expect(result.current.deck.sideboard).toEqual([marked]);
  act(() => result.current.handleIncrementCard(marked, "sideboard"));
  expect(result.current.deck.sideboard).toEqual([{ ...marked, count: 2 }]);
  act(() => result.current.handleRemoveCard(marked, "sideboard"));
  act(() => result.current.handleMoveCard(marked, "sideboard"));
  expect(result.current.deck.main).toEqual([unmarked, marked]);
  expect(result.current.deck.sideboard).toEqual([]);
});

it("repairs a malformed saved finish and retains its valid neighbor through conflict retry and clone", async () => {
  const { result } = renderHook(() => useDeckBuilder({
    format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
  }));
  const sourcePrinting = { setCode: "cmm", collectorNumber: "286" };
  const unmarked = { name: "Eternal Witness", count: 2, sourcePrinting };
  const marked = { ...unmarked, count: 1, finishIntent: "foil" };
  const saved = {
    main: [{ name: "Forest", count: 24 }],
    sideboard: [{ ...unmarked, finishIntent: { foil: 7 } }, marked],
    format: "Freeform",
  };
  const name = "Restored finishes";
  const key = STORAGE_KEY_PREFIX + name;
  localStorage.setItem(key, JSON.stringify(saved));
  await act(async () => expect(await result.current.handleLoad(name)).toBe(true));
  expect(result.current.deck.sideboard).toEqual([unmarked, marked]);
  localStorage.setItem(key, JSON.stringify({ ...saved, main: [{ name: "Forest", count: 25 }] }));
  await act(async () => expect(await result.current.handleSave()).toBe("refused"));
  expect(result.current.saveConflict).not.toBeNull();
  await act(async () => expect(await result.current.resolveSaveConflict("keepMine")).toBe("saved"));
  const stored = JSON.parse(localStorage.getItem(key)!);
  expect(stored.main).toEqual(saved.main);
  expect(stored.sideboard).toEqual([unmarked, marked]);
  await act(async () => result.current.handleClone());
  expect(loadSavedDeck(`${name} copy`)).toMatchObject({ main: saved.main, sideboard: [unmarked, marked] });
});

it.each([true, false])("consumes a positive row after async commander selection (clicked printing survives: %s)", async (siblingSurvives) => {
  const commander = "Krenko, Mob Boss";
  const candidate = "Squall, SeeD Mercenary";
  const { result } = renderHook(() => useDeckBuilder({
    format: "Commander", onFormatChange: vi.fn(), searchFilters: {} as never,
  }));
  mocks.commanderEligible.mockImplementation(async (name) => name === candidate);
  let completePairing!: (names: string[]) => void;
  mocks.partners.mockImplementationOnce(() => new Promise((resolve) => { completePairing = resolve; }));
  const deck = parseMtgaDeck([
    "Commander", `1 ${commander}`, "Deck", `1 ${candidate} (FIN) 243`,
    ...(siblingSurvives ? [`2 ${candidate} (FIN) 547`] : []),
    `1 ${candidate} (FIN) 547 <surge foil>`,
  ].join("\n"));
  const [alternate] = deck.main;
  const clicked = deck.main.at(-1)!;
  act(() => result.current.handleImport(deck));
  await waitFor(() => expect(result.current.isCommanderEligible(candidate)).toBe(true));
  expect(result.current.commanders).toEqual([commander]);
  act(() => result.current.handleSetCommander(clicked));
  expect(mocks.partners).toHaveBeenCalledWith(commander, [candidate], []);
  act(() => result.current.handleRemoveCard(clicked, "main"));
  expect(result.current.deck.main.some((entry) => entry.finishIntent === "surge")).toBe(false);
  await act(async () => completePairing([]));
  expect(result.current.commanders).toEqual([candidate]);
  expect(result.current.deck.main).toEqual([
    ...(siblingSurvives ? [alternate, { ...deck.main[1], count: 1 }] : []),
    { name: commander, count: 1 },
  ]);
});


const witnessPrinting: PrintingEntry = {
  id: "39704000-65d3-4d39-849e-a3b617376bbc", set: "cmm", set_name: "Commander Masters",
  collector_number: "286", games: ["paper", "mtgo"], finishes: ["nonfoil", "foil"],
  released_at: "2023-08-04", border_color: "black", frame_effects: [], full_art: false, faces: [],
};

it("changes one CMM 286 copy from Normal to Foil and submits both finishes", async () => {
  const name = "Eternal Witness";
  mocks.printings.mockResolvedValueOnce([witnessPrinting]).mockResolvedValueOnce([witnessPrinting]);
  const { result } = renderHook(() => useDeckBuilder({
    format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
  }));
  act(() => result.current.handleImport(parseMtgaDeck(`Deck\n2 ${name} (CMM) 286`)));
  const [entry] = result.current.deck.main;
  const menu = render(<DeckCardContextMenu x={20} y={20} cardName={name} entry={entry}
    oracleId="witness" hasAlternates hasOverride={false}
    onChooseArt={vi.fn()} onClearOverride={vi.fn()} onClose={vi.fn()}
    onFinish={(finish, source) => result.current.handleChangePrinting({ entry, section: "main" }, finish, source)}
  />);
  expect(await screen.findByRole("menuitemradio", { name: "Normal" })).toBeChecked();
  fireEvent.click(screen.getByRole("menuitemradio", { name: "Foil" }));
  menu.unmount();
  expect(result.current.deck.main).toMatchObject([
    { ...entry, count: 1 },
    { ...entry, count: 1, finishIntent: "foil" },
  ]);
  expect(exportMtgaDeck(result.current.deck)).toContain(`1 ${name} (CMM) 286 *F*`);
  const submitted = await submitParsedDeck(result.current.deck, { artChain: [], artOverrides: {} });
  const art = { set_code: "cmm", collector_number: "286" };
  expect(submitted.main_deck).toEqual([name, name]);
  expect(submitted.printings).toEqual([
    { section: "main_deck", name, count: 1, printing: art },
    { section: "main_deck", name, count: 1, printing: { ...art, finish: { foil: "standard" } } },
  ]);

  const marked = result.current.deck.main[1];
  act(() => result.current.handleChangePrinting({ entry: marked, section: "main" }, undefined));
  expect(result.current.deck.main).toEqual([entry]);
});

it("saves and reopens the printing and finish selected in Choose Art for a sideboard copy", async () => {
  const name = "Pearl Medallion";
  const normal = {
    ...witnessPrinting, id: "f256e868-92b5-4506-b409-9e1190b049dd", collector_number: "401",
  };
  const etched = {
    ...normal, id: "33eec8c7-0391-4d9d-a388-d4bbd11abf03", collector_number: "612", finishes: ["etched"],
  };
  mocks.printings.mockResolvedValueOnce([normal, etched]);
  const { result } = renderHook(() => useDeckBuilder({
    format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
  }));
  act(() => {
    result.current.handleImport(parseMtgaDeck(`Deck\n1 Forest\n\nSideboard\n2 ${name} (CMM) 401`));
    result.current.handleDeckNameChange("Picker finish test");
  });
  const [entry] = result.current.deck.sideboard;
  const onClose = vi.fn();
  const picker = render(<PrintingPickerModal cardName={name} oracleId="19015380-1332-4960-8cc6-0732009525a2"
    entry={entry} onClose={onClose}
    onApplyPrinting={(finish, source) => result.current.handleChangePrinting({ entry, section: "sideboard" }, finish, source)}
  />);
  expect(await screen.findByRole("button", { name: "Normal" })).toBeEnabled();
  fireEvent.click(screen.getByRole("button", { name: /#612/ }));
  expect(screen.queryByRole("button", { name: "Foil" })).not.toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", { name: "Etched" }));
  expect(onClose).toHaveBeenCalledOnce();
  picker.unmount();
  await act(async () => expect(await result.current.handleSave()).toBe("saved"));
  act(() => result.current.handleImport({ main: [], sideboard: [] }));
  await act(async () => expect(await result.current.handleLoad("Picker finish test")).toBe(true));
  expect(result.current.deck.sideboard).toMatchObject([
    { ...entry, count: 1 },
    { name, count: 1, sourcePrinting: { setCode: "cmm", collectorNumber: "612" }, finishIntent: "etched" },
  ]);
  expect(exportMtgaDeck(result.current.deck)).toContain(`1 ${name} (CMM) 612 *E*`);
});
