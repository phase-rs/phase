import { useState } from "react";
import { act, cleanup, fireEvent, render, renderHook, screen, waitFor, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { loadSavedDeck, STORAGE_KEY_PREFIX } from "../../../constants/storage";
import {
  installFifoWebLocks, resetSavedDeckLibraryForTests, uninstallWebLocks,
} from "../../../test/helpers/webLocks";
import { exportMtgaDeck, parseMtgaDeck, representativeDeckVisual } from "../../../services/deckParser";
import { submitParsedDeck } from "../../../services/deckSubmission";
import type { PrintingEntry, ScryfallCard } from "../../../services/scryfall";
import { usePreferencesStore } from "../../../stores/preferencesStore";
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
  canonicalPrinting: vi.fn(),
  oracleId: "witness",
}));

vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({
    canonicalCardNames: mocks.canonicalCardNames,
    getCardFaceData: async (name: string) => ({ scryfall_oracle_id: name === "Forest" ? "forest" : mocks.oracleId }),
    checkDeckPrintingsBounds: async () => undefined,
    resolveDeckPrintingFinishes: async (inputs: readonly { intent?: unknown; finishes?: string[] }[]) =>
      inputs.map(({ intent, finishes }) => intent === "foil" && finishes?.includes("foil") ? { foil: "standard" }
        : finishes?.length === 1 && finishes[0] === "etched" ? "etched"
        : "nonfoil"),
  }),
}));
vi.mock("../../../services/scryfall", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../services/scryfall")>(),
  getCardPrintings: mocks.printings,
  getCanonicalFinishPrinting: mocks.canonicalPrinting,
}));
vi.mock("../../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: null, isLoading: false }),
}));
vi.mock("../../../hooks/useDeckCardData", () => ({
  useDeckCardData: () => ({ cardDataCache: mocks.cache, cacheCards: mocks.cacheCards }),
}));
vi.mock("../../../hooks/useDecks", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../hooks/useDecks")>(),
  loadPreconDeckMap: async () => ({}),
}));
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
  mocks.canonicalPrinting.mockReset().mockResolvedValue(undefined);
  mocks.oracleId = "witness";
  usePreferencesStore.setState({ artChain: [], artOverrides: {} });
});
afterEach(async () => {
  cleanup();
  uninstallWebLocks();
  await resetSavedDeckLibraryForTests();
  usePreferencesStore.setState({ artChain: [], artOverrides: {} });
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

it.each([
  { copies: 1, existingFoil: 0, path: "replace" },
  { copies: 2, existingFoil: 0, path: "split" },
  { copies: 1, existingFoil: 1, path: "merge" },
])("keeps the first printing after a finish $path", ({ copies, existingFoil }) => {
  const name = "Eternal Witness";
  const { result } = renderHook(() => useDeckBuilder({
    format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
  }));
  const lines = ["Deck", `${copies} ${name} (CMM) 286`, `1 ${name} (5DN) 86`];
  if (existingFoil) lines.push(`${existingFoil} ${name} (CMM) 286 *F*`);
  act(() => result.current.handleImport(parseMtgaDeck(lines.join("\n"))));
  const [entry] = result.current.deck.main;
  const representative = { name, sourcePrinting: { setCode: "cmm", collectorNumber: "286" } };
  expect(representativeDeckVisual(result.current.deck)).toEqual(representative);

  act(() => result.current.handleChangePrinting({ entry, section: "main" }, "foil"));
  expect(result.current.deck.main.filter(({ finishIntent }) => finishIntent === "foil"))
    .toEqual([{ ...entry, count: existingFoil + 1, finishIntent: "foil" }]);
  expect.soft(representativeDeckVisual(result.current.deck)).toEqual(representative);

  act(() => result.current.handleAddCard({ name } as ScryfallCard));
  expect(result.current.deck.main.filter(({ finishIntent }) => finishIntent === undefined)).toEqual([
    { ...entry, count: copies },
    { name, count: 1, sourcePrinting: { setCode: "5dn", collectorNumber: "86" } },
  ]);
});

it("returns an imported bare declaration with the finish bound from the consumed copy", () => {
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
    { ...marked, count: marked.count + 1 },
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
    onFinish={(finish) => result.current.handleChangePrinting({ entry, section: "main" }, finish)}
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

const medallionName = "Pearl Medallion";
const medallionOracle = "19015380-1332-4960-8cc6-0732009525a2";
const normalMedallion = {
  ...witnessPrinting, id: "f256e868-92b5-4506-b409-9e1190b049dd", collector_number: "401",
};
const etchedMedallion = {
  ...normalMedallion, id: "33eec8c7-0391-4d9d-a388-d4bbd11abf03", collector_number: "612", finishes: ["etched"],
};

it.each([
  { control: "menu", source: " (CMM) 612" },
  { control: "picker", source: " (CMM) 612" },
  { control: "menu", source: "" },
  { control: "picker", source: "" },
])("submits a finish-only $control edit of '$source' without changing its source", async ({ control, source }) => {
  mocks.oracleId = medallionOracle;
  mocks.printings.mockResolvedValue([etchedMedallion, normalMedallion]);
  if (source) {
    usePreferencesStore.getState().setArtOverride(medallionOracle, {
      scryfallId: normalMedallion.id, setCode: "cmm", collectorNumber: "401",
    });
  } else {
    mocks.printings.mockResolvedValue([normalMedallion, etchedMedallion]);
    usePreferencesStore.setState({ artChain: [{ type: "newest" }] });
  }

  const { result } = renderHook(() => useDeckBuilder({
    format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
  }));
  act(() => result.current.handleImport(parseMtgaDeck(`Deck
1 ${medallionName}${source}`)));
  const [entry] = result.current.deck.main;
  const target = { entry, section: "main" as const };
  const ui = control === "menu"
    ? render(<DeckCardContextMenu x={20} y={20} cardName={medallionName} entry={entry}
        oracleId={medallionOracle} hasAlternates hasOverride={Boolean(source)}
        onChooseArt={vi.fn()} onClearOverride={vi.fn()} onClose={vi.fn()}
        onFinish={(finish) => result.current.handleChangePrinting(target, finish)}
      />)
    : render(<PrintingPickerModal cardName={medallionName} entry={entry} oracleId={medallionOracle}
        onClose={vi.fn()} onApplyPrinting={(finish, printing) => result.current.handleChangePrinting(target, finish, printing)}
      />);
  fireEvent.click(await screen.findByRole(control === "menu" ? "menuitemradio" : "button", { name: "Foil" }));
  ui.unmount();
  expect(result.current.deck.main).toStrictEqual([{ ...entry, finishIntent: "foil" }]);
  const submitted = await submitParsedDeck(result.current.deck);
  expect(submitted.printings).toEqual([{
    section: "main_deck", name: medallionName, count: 1,
    printing: { set_code: "cmm", collector_number: "401", finish: { foil: "standard" } },
  }]);
});

it.each(["menu", "picker"] as const)("toggles one name-added default-art copy from the %s", async (control) => {
  const name = "Eternal Witness";
  mocks.printings.mockResolvedValue([witnessPrinting]);
  mocks.canonicalPrinting.mockResolvedValue(witnessPrinting);
  const { result } = renderHook(() => useDeckBuilder({
    format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
  }));
  act(() => {
    result.current.handleAddCard({ name } as ScryfallCard);
    result.current.handleAddCard({ name } as ScryfallCard);
  });
  const [entry] = result.current.deck.main;
  expect(entry).toEqual({ name, count: 2 });
  const target = { entry, section: "main" as const };
  if (control === "menu") {
    render(<DeckCardContextMenu x={20} y={20} cardName={name} entry={entry}
      oracleId={mocks.oracleId} hasAlternates hasOverride={false}
      onChooseArt={vi.fn()} onClearOverride={vi.fn()} onClose={vi.fn()}
      onFinish={(finish) => result.current.handleChangePrinting(target, finish)} />);
  } else {
    render(<PrintingPickerModal cardName={name} oracleId={mocks.oracleId} entry={entry}
      onClose={vi.fn()} onApplyPrinting={(finish, source) => result.current.handleChangePrinting(target, finish, source)} />);
  }
  fireEvent.click(await screen.findByRole(control === "menu" ? "menuitemradio" : "button", { name: "Foil" }));
  expect(result.current.deck.main).toEqual([
    { name, count: 1 }, { name, count: 1, finishIntent: "foil" },
  ]);
  expect(usePreferencesStore.getState()).toMatchObject({ artChain: [], artOverrides: {} });
  const deck = await submitParsedDeck(result.current.deck);
  expect(deck.main_deck).toEqual([name, name]);
  expect(deck.printings).toEqual([{
    section: "main_deck", name, count: 1,
    printing: { set_code: "cmm", collector_number: "286", finish: { foil: "standard" } },
  }]);
});

it("saves and reopens the printing and finish selected in Choose Art for a sideboard copy", async () => {
  const name = medallionName;
  mocks.oracleId = medallionOracle;
  mocks.printings.mockResolvedValue([normalMedallion, etchedMedallion]);
  usePreferencesStore.getState().setArtOverride(medallionOracle, {
    scryfallId: normalMedallion.id, setCode: "cmm", collectorNumber: "401",
  });
  const { result } = renderHook(() => useDeckBuilder({
    format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
  }));
  act(() => {
    result.current.handleImport(parseMtgaDeck(`Deck\n1 ${name}\n\nSideboard\n2 ${name} (CMM) 401`));
    result.current.handleDeckNameChange("Picker finish test");
  });
  const [entry] = result.current.deck.sideboard;
  const onClose = vi.fn();
  const picker = render(<PrintingPickerModal cardName={name} oracleId={medallionOracle}
    entry={entry} onClose={onClose}
    onApplyPrinting={(finish, source) => result.current.handleChangePrinting({ entry, section: "sideboard" }, finish, source)}
  />);
  expect(await screen.findByRole("button", { name: "Normal" })).toBeEnabled();
  fireEvent.click(screen.getByRole("button", { name: /#612/ }));
  expect(usePreferencesStore.getState().artOverrides[medallionOracle]?.scryfallId).toBe(normalMedallion.id);
  // CMM 612 is etched-only, so picking its art applies it without a finish step.
  expect(screen.queryByRole("button", { name: "Etched" })).not.toBeInTheDocument();
  expect(onClose).toHaveBeenCalledOnce();
  picker.unmount();
  await act(async () => expect(await result.current.handleSave()).toBe("saved"));
  act(() => result.current.handleImport({ main: [], sideboard: [] }));
  await act(async () => expect(await result.current.handleLoad("Picker finish test")).toBe(true));
  expect(result.current.deck.sideboard).toMatchObject([
    { ...entry, count: 1 },
    { name, count: 1, sourcePrinting: { setCode: "cmm", collectorNumber: "612", selection: "explicit" }, finishIntent: "etched" },
  ]);
  expect(exportMtgaDeck(result.current.deck)).toContain(`1 ${name} (CMM) 612 *E*`);
  expect((await submitParsedDeck(result.current.deck)).printings).toEqual([{
    section: "main_deck", name, count: 1,
    printing: { set_code: "cmm", collector_number: "401" },
  }, {
    section: "sideboard", name, count: 1,
    printing: { set_code: "cmm", collector_number: "401" },
  }, {
    section: "sideboard", name, count: 1,
    printing: { set_code: "cmm", collector_number: "612", finish: "etched" },
  }]);
});

it.each(["dismiss", "zero-finish"] as const)("keeps an absent pin after %s in Choose Art", async (action) => {
  mocks.oracleId = medallionOracle;
  const noFinish = { ...normalMedallion, finishes: [] };
  mocks.printings.mockResolvedValue([etchedMedallion, action === "dismiss" ? normalMedallion : noFinish]);
  const { result } = renderHook(() => useDeckBuilder({
    format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
  }));
  act(() => {
    result.current.handleImport(parseMtgaDeck(`Deck\n1 ${medallionName} (CMM) 612 *E*`));
    result.current.handleDeckNameChange("Pending picker test");
  });
  const before = result.current.deck;
  const submission = await submitParsedDeck(before);
  const [entry] = before.main;
  function Picker() {
    const [open, setOpen] = useState(true);
    return open && <PrintingPickerModal cardName={medallionName} oracleId={medallionOracle}
      entry={entry} onClose={() => setOpen(false)}
      onApplyPrinting={(finish, source) => result.current.handleChangePrinting({ entry, section: "main" }, finish, source)}
    />;
  }
  render(<Picker />);
  fireEvent.click(await screen.findByRole("button", { name: /#401/ }));
  if (action === "dismiss") {
    expect(screen.getByRole("button", { name: /#401/ })).toHaveAttribute("aria-pressed", "true");
    expect(screen.getByRole("button", { name: "Foil" })).toBeEnabled();
    fireEvent.click(within(screen.getByRole("dialog")).getByRole("button", { name: /close/i }));
    expect(result.current.deck).toBe(before);
    expect(await submitParsedDeck(result.current.deck)).toEqual(submission);
  } else {
    const selected = {
      count: 1, name: medallionName, sourcePrinting: { setCode: "cmm", collectorNumber: "401", selection: "explicit" },
    };
    await act(async () => expect(await result.current.handleSave()).toBe("saved"));
    act(() => result.current.handleImport({ main: [], sideboard: [] }));
    await act(async () => expect(await result.current.handleLoad("Pending picker test")).toBe(true));
    expect(result.current.deck.main).toEqual([selected]);
    expect((await submitParsedDeck(result.current.deck)).printings).toEqual([{
      section: "main_deck", name: medallionName, count: 1,
      printing: { set_code: "cmm", collector_number: "401" },
    }]);
  }
  expect(screen.queryByRole("button", { name: /#401/ })).not.toBeInTheDocument();
  expect(usePreferencesStore.getState().artOverrides).toEqual({});
});

it("adds an unmarked imported copy without merging it into explicitly chosen art", async () => {
  const name = medallionName;
  mocks.oracleId = medallionOracle;
  mocks.printings.mockResolvedValue([normalMedallion, etchedMedallion]);
  usePreferencesStore.getState().setArtOverride(medallionOracle, {
    scryfallId: etchedMedallion.id, setCode: "cmm", collectorNumber: "612",
  });
  const { result } = renderHook(() => useDeckBuilder({
    format: "Freeform", onFormatChange: vi.fn(), searchFilters: {} as never,
  }));
  act(() => {
    result.current.handleImport(parseMtgaDeck(`Deck\n1 ${name} (CMM) 401 *F*\n1 ${name} (CMM) 401`));
  });
  const [marked, entry] = result.current.deck.main;
  const picker = render(<PrintingPickerModal cardName={name} oracleId={medallionOracle}
    entry={entry} onClose={vi.fn()}
    onApplyPrinting={(finish, source) => result.current.handleChangePrinting({ entry, section: "main" }, finish, source)}
  />);
  fireEvent.click(await screen.findByRole("button", { name: /#401/ }));
  fireEvent.click(await screen.findByRole("button", { name: "Normal" }));
  picker.unmount();
  act(() => result.current.handleAddCard({ name } as ScryfallCard));

  expect(result.current.deck.main).toEqual([
    marked,
    { ...entry, sourcePrinting: { ...entry.sourcePrinting, selection: "explicit" } },
    entry,
  ]);
  const submitted = await submitParsedDeck(result.current.deck);
  expect(submitted.printings).toEqual([
    { section: "main_deck", name, count: 1, printing: { set_code: "cmm", collector_number: "612", finish: "etched" } },
    { section: "main_deck", name, count: 1, printing: { set_code: "cmm", collector_number: "401" } },
    { section: "main_deck", name, count: 1, printing: { set_code: "cmm", collector_number: "612", finish: "etched" } },
  ]);
});

it.each(["exact merge", "printing sibling", "bare return"])("returns one Commander copy via %s", async (mode) => {
  const name = "Gandalf the Grey";
  const sourcePrinting = { setCode: "ltr", collectorNumber: "322" };
  const normal = { name, count: 2, sourcePrinting };
  const foil = { ...normal, finishIntent: "foil" as const };
  const row = mode === "exact merge" ? foil : normal;
  const { result } = renderHook(() => useDeckBuilder({
    format: "Commander", onFormatChange: vi.fn(), searchFilters: {} as never,
  }));
  act(() => result.current.handleImport({
    main: [row, { name: "Island", count: 97 }], sideboard: [],
    commander: [mode === "bare return" ? name : { name, sourcePrinting, finishIntent: "foil" }],
  }));
  act(() => result.current.handleRemoveCommander(result.current.commanderTargets[0]));
  const expected = mode === "printing sibling"
    ? [row, { ...foil, count: 1 }, { name: "Island", count: 97 }]
    : [{ ...row, count: 3 }, { name: "Island", count: 97 }];
  expect(result.current.deck.main).toEqual(expected);
  expect(result.current.currentDeck.commander).toBeUndefined();
});
