import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import { MyDecks } from "../MyDecks";
import {
  ACTIVE_DECK_KEY,
  DECK_FOLDERS_KEY,
  DECK_METADATA_KEY,
  RANDOM_DECK_SELECTION,
  createFolder,
  getDeckMeta,
  listFolders,
  removeDeckMeta,
  removeSavedDeckData,
  saveFeedSubscriptions,
  saveDeckOrigins,
  setDeckFolder,
  stampDeckMeta,
  toggleDeckStar,
  writeSavedDeckData,
  STORAGE_KEY_PREFIX,
} from "../../../constants/storage";
import type { ParsedDeck } from "../../../services/deckParser";
import type { AiDeckCandidate } from "../../../services/aiDeckCatalog";
import type { CommanderBracket } from "../../../types/bracket";
import {
  awaitSavedDeckLibraryIdle,
  installFifoWebLocks,
  resetSavedDeckLibraryForTests,
  testSavedDeckTxn,
  uninstallWebLocks,
} from "../../../test/helpers/webLocks";
import { setSavedDeckTxnLockWaitForTests, withSavedDeckLibrary } from "../../../services/savedDeckTransaction";
import { useAppNotificationStore } from "../../../stores/appToastStore";
import { AI_DECK_RANDOM, usePreferencesStore } from "../../../stores/preferencesStore";
import { savedDeckCatalogId } from "../../../services/deckCatalog";
import {
  PRECON_POOL_GROUP,
  UNFILED_POOL_GROUP,
  emptyPoolSelection,
  feedPoolGroup,
  folderPoolGroup,
  setPoolDeckIncluded,
  setPoolGroupIncluded,
} from "../../../services/randomPoolSelection";
import { evaluateDeckCompatibilityBatch } from "../../../services/deckCompatibility";
import type { DeckCompatibilityResult } from "../../../services/deckCompatibility";
import { setCachedFeed } from "../../../services/feedPersistence";
import { loadPreconDeckMap, useDecks } from "../../../hooks/useDecks";
import type { DeckMap } from "../../../hooks/useDecks";
import { useConnectivityStore } from "../../../stores/connectivityStore";
import * as feedService from "../../../services/feedService";

const { useCardImage, useSetSymbol, advanceSetSource } = vi.hoisted(() => ({
  useCardImage: vi.fn(),
  useSetSymbol: vi.fn(),
  advanceSetSource: vi.fn(),
}));

vi.mock("../../../hooks/useCardImage", () => ({ useCardImage }));

const { useBracketEstimate } = vi.hoisted(() => ({
  useBracketEstimate: vi.fn(() => ({ estimate: null, loading: false, unsupported: false })),
}));

vi.mock("../../../hooks/useBracketEstimate", () => ({ useBracketEstimate }));

vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({}),
}));

vi.mock("../../../hooks/useSetSymbols", () => ({
  useSetSymbol,
}));

vi.mock("../../../services/deckCompatibility", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../services/deckCompatibility")>(),
  evaluateDeckCompatibilityBatch: vi.fn(),
}));

vi.mock("../../../hooks/useDecks", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../hooks/useDecks")>(),
  loadPreconDeckMap: vi.fn(),
  useDecks: vi.fn(() => ({ decks: null, status: "loading" as const })),
}));

function saveDeck(name: string, deck: ParsedDeck): void {
  localStorage.setItem(STORAGE_KEY_PREFIX + name, JSON.stringify(deck));
}

function commanderPrecon() {
  return {
    secrets: {
      code: "SOS",
      name: "Secrets of Strixhaven",
      type: "Commander Deck",
      releaseDate: "2026-02-01",
      coveragePct: 100,
      mainBoard: [{ name: "Island", count: 99 }],
      sideBoard: [],
      commander: [{ name: "Zimone, Mystery Unraveler", count: 1 }],
    },
  };
}

function compatibleBatch(decks: Array<{ name: string }>) {
  return Object.fromEntries(decks.map(({ name }) => [name, {
    standard: { compatible: false, reasons: [] },
    commander: { compatible: true, reasons: [] },
    bo3_ready: false,
    unknown_cards: [],
    selected_format_compatible: true,
    selected_format_reasons: [],
    color_identity: ["U"],
    color_distribution: [],
  }]));
}

function legalCandidate(name: string, bracket: CommanderBracket | null): AiDeckCandidate {
  return {
    id: savedDeckCatalogId(name),
    name,
    source: { type: "saved" },
    deck: { main: [], sideboard: [] } as ParsedDeck,
    coveragePct: null,
    archetype: null,
    bracket,
    declaredBracket: bracket,
    comboDeclaration: { kind: "undeclared" },
  };
}

function preconCandidate(deckId: string, name: string): AiDeckCandidate {
  return {
    id: `precon:${deckId}`,
    name,
    source: { type: "precon", deckId, code: "TST" },
    deck: { main: [], sideboard: [] } as ParsedDeck,
    coveragePct: null,
    archetype: null,
    bracket: null,
    declaredBracket: null,
    comboDeclaration: { kind: "undeclared" },
    knownFormat: "Commander",
  };
}

describe("MyDecks", () => {
  beforeEach(() => {
    localStorage.clear();
    vi.clearAllMocks();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    useCardImage.mockReturnValue({ src: null, isLoading: false });
    useSetSymbol.mockImplementation((setCode: string | undefined) => ({
      src: setCode ? `visual-pack://set/${setCode.toLowerCase()}` : null,
      isLoading: false,
      advanceFailedSource: advanceSetSource,
    }));
    vi.mocked(loadPreconDeckMap).mockResolvedValue({});
    vi.stubGlobal("IntersectionObserver", class {
      private readonly callback: IntersectionObserverCallback;

      constructor(callback: IntersectionObserverCallback) {
        this.callback = callback;
      }

      observe(target: Element) {
        this.callback([{ isIntersecting: true, target } as IntersectionObserverEntry], this as unknown as IntersectionObserver);
      }

      disconnect() {}
      unobserve() {}
      takeRecords(): IntersectionObserverEntry[] { return []; }
    });
  });

  afterEach(() => {
    cleanup();
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    vi.unstubAllGlobals();
  });

  it("shows a saved manual bracket only for Commander-family decks", async () => {
    localStorage.setItem(STORAGE_KEY_PREFIX + "Standard Bracket", JSON.stringify({
      main: [{ name: "Island", count: 60 }],
      sideboard: [],
      format: "Standard",
      bracket: 3,
    }));
    localStorage.setItem(STORAGE_KEY_PREFIX + "Commander Bracket", JSON.stringify({
      main: [{ name: "Island", count: 99 }],
      sideboard: [],
      commander: ["Test Commander"],
      format: "Commander",
      bracket: 3,
    }));
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({});

    render(<MyDecks mode="manage" activeDeckName={null} />);

    const standardTile = (await screen.findByText("Standard Bracket")).closest<HTMLElement>("[role='button']");
    const commanderTile = (await screen.findByText("Commander Bracket")).closest<HTMLElement>("[role='button']");
    expect(standardTile).not.toBeNull();
    expect(commanderTile).not.toBeNull();
    expect(within(standardTile!).queryByLabelText("Declared bracket: B3 Clash")).not.toBeInTheDocument();
    expect(within(commanderTile!).getByLabelText("Declared bracket: B3 Clash")).toBeInTheDocument();
  });

  it("estimates an untagged Commander deck with its own combo answer", async () => {
    const early = { kind: "intended", window: "early_game" };
    localStorage.setItem(STORAGE_KEY_PREFIX + "Early Combo", JSON.stringify({
      main: [{ name: "Island", count: 99 }],
      sideboard: [],
      commander: ["Test Commander"],
      format: "Commander",
      combo_declaration: early,
    }));
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({});

    render(<MyDecks mode="manage" activeDeckName={null} />);

    await screen.findByText("Early Combo");
    await waitFor(() =>
      expect(useBracketEstimate).toHaveBeenCalledWith(expect.objectContaining({ comboDeclaration: early })),
    );
  });

  it("keeps cached subscriptions usable while offline and re-enables refresh on reconnect", async () => {
    const feedDeck = {
      name: "Offline Feed Deck",
      colors: ["U"],
      main: [{ name: "Island", count: 60 }],
      sideboard: [],
    };
    saveDeck("Offline Feed Deck", { main: feedDeck.main, sideboard: [] });
    saveDeckOrigins({ "Offline Feed Deck": "offline-feed" });
    await setCachedFeed("offline-feed", {
      id: "offline-feed",
      name: "Offline Feed",
      version: 1,
      updated: "2026-01-01T00:00:00Z",
      decks: [feedDeck],
    });
    saveFeedSubscriptions([{
      sourceId: "offline-feed",
      url: "https://example.com/offline-feed.json",
      type: "remote",
      subscribedAt: 1,
      lastRefreshedAt: 1,
      lastVersion: 1,
    }]);
    const refreshAllFeeds = vi.spyOn(feedService, "refreshAllFeeds");
    const onEditDeck = vi.fn();
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({});
    const user = userEvent.setup();
    render(
      <MyDecks
        mode="manage"
        activeDeckName={null}
        onCreateDeck={vi.fn()}
        onEditDeck={onEditDeck}
      />,
    );

    await user.click(screen.getByRole("button", { name: "Subscriptions" }));
    expect(await screen.findByText("Offline Feed")).toBeInTheDocument();
    expect(screen.getByText("Offline Feed Deck")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Refresh All" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "Manage Feeds" })).toBeEnabled();

    act(() => useConnectivityStore.getState().setForcedOffline(true));

    expect(screen.getByText(/Feed updates are unavailable while offline/i)).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Refresh All" })).toBeDisabled();
    expect(screen.getByRole("button", { name: "Manage Feeds" })).toBeEnabled();
    await user.click(screen.getByText("Offline Feed Deck"));
    expect(onEditDeck).toHaveBeenCalledWith("Offline Feed Deck");
    vi.stubGlobal("prompt", vi.fn(() => "Offline Feed Copy"));
    await user.click(screen.getByRole("button", { name: "Copy to My Decks" }));
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Offline Feed Copy")).not.toBeNull();
    expect(feedService.getDeckFeedOrigin("Offline Feed Copy")).toBeNull();
    await user.click(screen.getByRole("button", { name: "Refresh All" }));
    expect(refreshAllFeeds).not.toHaveBeenCalled();

    act(() => useConnectivityStore.getState().setForcedOffline(false));

    expect(screen.getByRole("button", { name: "Refresh All" })).toBeEnabled();
  });

  it("credits an attributed feed's data provider below the grid only while its decks are listed", async () => {
    saveDeck("My Own Deck", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({});

    render(<MyDecks mode="manage" activeDeckName={null} />);
    await screen.findByText("My Own Deck");
    expect(screen.queryByRole("link", { name: "TopDeck.gg" })).not.toBeInTheDocument();
    cleanup();

    saveDeck("Vivi Ornitier (Weekly #1)", { main: [{ name: "Island", count: 99 }], sideboard: [] });
    saveDeckOrigins({ "Vivi Ornitier (Weekly #1)": "topdeck-cedh" });
    render(<MyDecks mode="manage" activeDeckName={null} />);

    expect(await screen.findByRole("link", { name: "TopDeck.gg" })).toHaveAttribute("href", "https://topdeck.gg");
  });

  it("checks commander selection context and can reveal incompatible decks on demand", async () => {
    saveDeck("Commander Ready", {
      main: [{ name: "Island", count: 99 }],
      sideboard: [],
      commander: ["Atraxa, Praetors' Voice"],
    });
    saveDeck("Off Format", {
      main: [{ name: "Lightning Bolt", count: 60 }],
      sideboard: [],
      commander: [],
    });

    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({
      "Commander Ready": {
        standard: { compatible: false, reasons: [] },
        commander: { compatible: true, reasons: [] },
        bo3_ready: false,
        unknown_cards: [],
        selected_format_compatible: true,
        selected_format_reasons: [],
        color_identity: ["U"],
        color_distribution: [],
      },
      "Off Format": {
        standard: { compatible: true, reasons: [] },
        commander: { compatible: false, reasons: ["Not Commander legal"] },
        bo3_ready: false,
        unknown_cards: [],
        selected_format_compatible: false,
        selected_format_reasons: ["Not Commander legal"],
        color_identity: ["R"],
        color_distribution: [],
      },
    });

    render(
      <MyDecks
        mode="select"
        selectedFormat="Commander"
        activeDeckName={null}
        onSelectDeck={vi.fn()}
        onConfirmSelection={vi.fn()}
      />,
    );

    expect(await screen.findByText("Commander Ready")).toBeInTheDocument();
    await waitFor(() =>
      expect(evaluateDeckCompatibilityBatch).toHaveBeenCalledWith(
        expect.arrayContaining([
          expect.objectContaining({ name: "Commander Ready" }),
          expect.objectContaining({ name: "Off Format" }),
        ]),
        expect.objectContaining({ selectedFormat: "Commander" }),
      ),
    );
    expect(screen.getByText("Off Format")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Show all decks" })).toBeInTheDocument();
  });

  it("does not prefilter in free-for-all context", async () => {
    saveDeck("Deck Alpha", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    saveDeck("Deck Beta", { main: [{ name: "Mountain", count: 60 }], sideboard: [] });

    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({
      "Deck Alpha": {
        standard: { compatible: true, reasons: [] },
        commander: { compatible: false, reasons: [] },
        bo3_ready: false,
        unknown_cards: [],
        selected_format_compatible: true,
        selected_format_reasons: [],
        color_identity: ["U"],
        color_distribution: [],
      },
      "Deck Beta": {
        standard: { compatible: false, reasons: [] },
        commander: { compatible: false, reasons: [] },
        bo3_ready: false,
        unknown_cards: [],
        selected_format_compatible: true,
        selected_format_reasons: [],
        color_identity: ["R"],
        color_distribution: [],
      },
    });

    render(
      <MyDecks
        mode="select"
        selectedFormat="FreeForAll"
        activeDeckName={null}
        onSelectDeck={vi.fn()}
        onConfirmSelection={vi.fn()}
      />,
    );

    expect(await screen.findByText("Deck Alpha")).toBeInTheDocument();
    expect(screen.getByText("Deck Beta")).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Show all decks" })).not.toBeInTheDocument();
  });

  it("renders only compatible format badges from engine evaluation", async () => {
    saveDeck("Badge Deck", { main: [{ name: "Island", count: 60 }], sideboard: [] });

    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({
      "Badge Deck": {
        standard: { compatible: true, reasons: [] },
        commander: { compatible: false, reasons: ["Missing commander"] },
        bo3_ready: true,
        unknown_cards: ["Mystery Card"],
        selected_format_compatible: null,
        selected_format_reasons: [],
        color_identity: ["U"],
        color_distribution: [],
      },
    });

    render(
      <MyDecks
        mode="select"
        selectedFormat="Standard"
        activeDeckName="Badge Deck"
        onSelectDeck={vi.fn()}
        onConfirmSelection={vi.fn()}
      />,
    );

    expect(await screen.findAllByText("Badge Deck")).not.toHaveLength(0);
    expect(await screen.findByText("STD")).toBeInTheDocument();
    expect(screen.queryByText("CMD")).not.toBeInTheDocument();
    expect(await screen.findByText("BO3", { selector: "span" })).toBeInTheDocument();
    expect(await screen.findByText("Unknown 1")).toBeInTheDocument();
  });

  it("describes an unsupported card with the engine's gap clause and handler in the coverage tooltip", async () => {
    saveDeck("Coverage Deck", {
      main: [{ name: "Arcane Adaptation", count: 2 }, { name: "Island", count: 58 }],
      sideboard: [],
    });

    const fullResult: DeckCompatibilityResult = {
      standard: { compatible: true, reasons: [] },
      commander: { compatible: false, reasons: [] },
      bo3_ready: false,
      unknown_cards: [],
      selected_format_compatible: true,
      selected_format_reasons: [],
      color_identity: ["U"],
      color_distribution: [],
      coverage: {
        total_unique: 2,
        supported_unique: 1,
        unsupported_cards: [{
          name: "Arcane Adaptation",
          gaps: ["Replacement:as_enters_projection"],
          copies: 2,
          gap_details: [{
            handler: "Replacement:as_enters_projection",
            source_text: "This permanent makes a choice as it enters (such as a creature type) and has static abilities that may write the chosen value into a characteristic (such as adding the chosen creature type to creatures you control, or a chosen colour's protection), a change the engine's entry projection cannot yet prove, so an entry consumer may see unprojected values (CR 614.12)",
          }],
        }],
      },
    };
    // The component requests a summary first (a cold summary carries no
    // coverage) and only then runs the full scan, which delivers each result
    // through onResult as well as the batch return.
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks, options) => {
      const name = decks[0]?.name ?? "Coverage Deck";
      if (options?.summaryOnly) {
        const summary: DeckCompatibilityResult = { ...fullResult };
        delete summary.coverage;
        return { [name]: summary };
      }
      options?.onResult?.(name, fullResult);
      return { [name]: fullResult };
    });

    render(
      <MyDecks
        mode="select"
        selectedFormat="Standard"
        activeDeckName="Coverage Deck"
        onSelectDeck={vi.fn()}
        onConfirmSelection={vi.fn()}
      />,
    );

    const tooltip = (await screen.findByTitle(/Unsupported \(1 unique, 2 copies\)/)).getAttribute("title") ?? "";
    expect(tooltip).toContain(
      "This permanent makes a choice as it enters (such as a creature type) and has static abilities that may write the chosen value into a characteristic (such as adding the chosen creature type to creatures you control, or a chosen colour's protection), a change the engine's entry projection cannot yet prove, so an entry consumer may see unprojected values (CR 614.12)",
    );
    expect(tooltip).toContain("[Replacement:as_enters_projection]");
    expect(tooltip).toContain("2x Arcane Adaptation");
    expect(tooltip).toContain("2 copies");
  });

  it("uses supported game formats as deck filters without offering BO3 as a format", async () => {
    saveDeck("PDH Ready", {
      main: [{ name: "Island", count: 99 }],
      sideboard: [],
      commander: ["Tatyova, Benthic Druid"],
    });
    saveDeck("Not PDH", {
      main: [{ name: "Lightning Bolt", count: 60 }],
      sideboard: [],
      commander: [],
    });

    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (_decks, options) => ({
      "PDH Ready": {
        standard: { compatible: false, reasons: [] },
        commander: { compatible: true, reasons: [] },
        bo3_ready: false,
        unknown_cards: [],
        selected_format_compatible: options?.selectedFormat === "PauperCommander" ? true : null,
        selected_format_reasons: [],
        color_identity: ["U", "G"],
        color_distribution: [],
      },
      "Not PDH": {
        standard: { compatible: true, reasons: [] },
        commander: { compatible: false, reasons: [] },
        bo3_ready: false,
        unknown_cards: [],
        selected_format_compatible: options?.selectedFormat === "PauperCommander" ? false : null,
        selected_format_reasons: [],
        color_identity: ["R"],
        color_distribution: [],
      },
    }));

    render(
      <MyDecks
        mode="manage"
        activeDeckName={null}
        onCreateDeck={vi.fn()}
        onEditDeck={vi.fn()}
      />,
    );

    expect(await screen.findByText("PDH Ready")).toBeInTheDocument();
    expect(screen.getByText("Not PDH")).toBeInTheDocument();

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Format" }));
    expect(screen.getByRole("option", { name: "Pauper Commander" })).toBeInTheDocument();
    expect(screen.queryByRole("option", { name: "BO3" })).not.toBeInTheDocument();
    await user.click(screen.getByRole("option", { name: "Pauper Commander" }));

    expect(await screen.findByText("Not PDH")).toBeInTheDocument();
    expect(screen.getByText("PDH Ready")).toBeInTheDocument();
    expect(vi.mocked(evaluateDeckCompatibilityBatch).mock.calls).toContainEqual([
      expect.any(Array),
      expect.objectContaining({
        selectedFormat: "PauperCommander",
        selectedMatchType: undefined,
      }),
    ]);
  });

  it("keeps the import tile available when a format has no decks", async () => {
    render(
      <MyDecks
        mode="manage"
        activeDeckName={null}
        onCreateDeck={vi.fn()}
        onEditDeck={vi.fn()}
      />,
    );

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Format" }));
    await user.click(screen.getByRole("option", { name: "Pioneer" }));

    expect(await screen.findByRole("button", { name: "Import Deck" })).toBeInTheDocument();
  });

  it("moves focus to deck search after deleting a folder in selection mode", async () => {
    saveDeck("Filed Deck", {
      main: [{ name: "Island", count: 60 }],
      sideboard: [],
    });
    const folder = createFolder(testSavedDeckTxn, "Archive");
    expect(folder).not.toBeNull();
    setDeckFolder(testSavedDeckTxn, "Filed Deck", folder!.id);
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({});

    render(
      <MyDecks
        mode="select"
        activeDeckName={null}
        onSelectDeck={vi.fn()}
      />,
    );

    expect(await screen.findByText("Archive")).toBeInTheDocument();
    const folderTrigger = screen.getByRole("button", { name: "Folder options" });
    fireEvent.click(folderTrigger);
    const deleteItem = screen.getByRole("menuitem", { name: "Delete" });
    deleteItem.focus();
    fireEvent.click(deleteItem);

    const confirmation = await screen.findByRole("alertdialog", {
      name: "Delete",
    });
    fireEvent.click(within(confirmation).getByRole("button", { name: "Delete" }));

    await waitFor(() => expect(confirmation).not.toBeInTheDocument());
    expect(screen.queryByText("Archive")).not.toBeInTheDocument();
    expect(screen.getByRole("textbox")).toHaveFocus();
  });

  it("uses trusted feed format metadata before background coverage filters unknown saved decks", async () => {
    saveDeck("Known Standard", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    saveDeck("Unknown User Deck", { main: [{ name: "Mountain", count: 60 }], sideboard: [] });
    saveDeckOrigins({ "Known Standard": "mtggoldfish-standard" });

    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (_decks, options) => ({
      "Unknown User Deck": {
        standard: { compatible: false, reasons: [] },
        commander: { compatible: false, reasons: [] },
        bo3_ready: false,
        unknown_cards: [],
        selected_format_compatible: options?.selectedFormat === "Standard" ? false : null,
        selected_format_reasons: options?.selectedFormat === "Standard" ? ["Not Standard legal"] : [],
        color_identity: ["R"],
        color_distribution: [],
      },
    }));

    render(
      <MyDecks
        mode="manage"
        activeDeckName={null}
        onCreateDeck={vi.fn()}
        onEditDeck={vi.fn()}
      />,
    );

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Format" }));
    await user.click(screen.getByRole("option", { name: "Standard" }));

    expect(await screen.findByText("Known Standard")).toBeInTheDocument();
    expect(screen.getByText("Unknown User Deck")).toBeInTheDocument();
    const standardCalls = vi.mocked(evaluateDeckCompatibilityBatch).mock.calls.filter(
      ([, options]) => options?.selectedFormat === "Standard",
    );
    expect(standardCalls.length).toBeGreaterThan(0);
  });

  it("offers an edit action in selection mode without selecting the deck", async () => {
    saveDeck("Selectable Deck", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({
      "Selectable Deck": {
        standard: { compatible: true, reasons: [] },
        commander: { compatible: false, reasons: [] },
        bo3_ready: false,
        unknown_cards: [],
        selected_format_compatible: null,
        selected_format_reasons: [],
        color_identity: ["U"],
        color_distribution: [],
      },
    });
    const onSelectDeck = vi.fn();
    const onEditDeck = vi.fn();

    render(
      <MyDecks
        mode="select"
        activeDeckName={null}
        onSelectDeck={onSelectDeck}
        onEditDeck={onEditDeck}
      />,
    );

    expect(await screen.findByText("Selectable Deck")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Edit Selectable Deck" }));

    expect(onEditDeck).toHaveBeenCalledWith("Selectable Deck");
    expect(onSelectDeck).not.toHaveBeenCalled();
  });

  it("shows legal precons in a newest-first load-more section and saves one when selected", async () => {
    const setSymbolResult = {
      src: "visual-pack://set/sos" as string | null,
      isLoading: false,
      advanceFailedSource: advanceSetSource,
    };
    useSetSymbol.mockReturnValue(setSymbolResult);
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      ...Object.fromEntries(Array.from({ length: 12 }, (_, i) => [`deck-${i}`, {
        code: `P${i}`,
        name: `Precon ${i}`,
        type: "Commander Deck",
        releaseDate: `2026-01-${String(i + 1).padStart(2, "0")}`,
        coveragePct: 100,
        mainBoard: [{ name: "Island", count: 99 }],
        sideBoard: [],
        commander: [{ name: "Zimone, Mystery Unraveler", count: 1 }],
      }])),
      secrets: {
        code: "SOS",
        name: "Secrets of Strixhaven",
        type: "Commander Deck",
        releaseDate: "2026-02-01",
        coveragePct: 100,
        mainBoard: [{ name: "Island", count: 99 }],
        sideBoard: [],
        commander: [{ name: "Zimone, Mystery Unraveler", count: 1 }],
      },
    });
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => {
      return Object.fromEntries(decks.map(({ name }) => [name, {
        standard: { compatible: false, reasons: [] },
        commander: { compatible: true, reasons: [] },
        bo3_ready: false,
        unknown_cards: [],
        selected_format_compatible: true,
        selected_format_reasons: [],
        color_identity: ["U"],
        color_distribution: [],
      }]));
    });
    const onSelectDeck = vi.fn();
    const onEditDeck = vi.fn();
    let activeDeckName: string | null = null;

    const renderDecks = () => (
      <MyDecks
        mode="select"
        selectedFormat="Commander"
        activeDeckName={activeDeckName}
        onSelectDeck={onSelectDeck}
        onEditDeck={onEditDeck}
      />
    );
    const { rerender } = render(renderDecks());

    expect(await screen.findByText("Secrets of Strixhaven (SOS)")).toBeInTheDocument();
    const installed = screen.getByAltText("SOS set icon");
    expect(installed).toHaveAttribute("src", "visual-pack://set/sos");
    fireEvent.error(installed);
    expect(advanceSetSource).toHaveBeenCalledWith("visual-pack://set/sos");

    setSymbolResult.src = "https://svgs.scryfall.io/sets/sos.svg";
    activeDeckName = "[Pre-built] Secrets of Strixhaven (SOS)";
    rerender(renderDecks());
    const remote = screen.getByAltText("SOS set icon");
    expect(remote).toHaveAttribute("src", "https://svgs.scryfall.io/sets/sos.svg");
    fireEvent.error(remote);
    expect(advanceSetSource).toHaveBeenLastCalledWith(
      "https://svgs.scryfall.io/sets/sos.svg",
    );

    setSymbolResult.src = null;
    activeDeckName = null;
    rerender(renderDecks());
    expect(screen.queryByAltText("SOS set icon")).not.toBeInTheDocument();
    expect(screen.getByTitle("SOS")).toHaveTextContent("SOS");

    expect(screen.queryByText("Precon 0 (P0)")).not.toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Load More" }));
    expect(await screen.findByText("Precon 0 (P0)")).toBeInTheDocument();

    await userEvent.click(screen.getByRole("button", { name: "Edit Secrets of Strixhaven (SOS)" }));
    expect(onEditDeck).toHaveBeenCalledWith("[Pre-built] Secrets of Strixhaven (SOS)");
    expect(localStorage.getItem(`${STORAGE_KEY_PREFIX}[Pre-built] Secrets of Strixhaven (SOS)`)).toBeNull();

    await userEvent.click(screen.getByText("Secrets of Strixhaven (SOS)"));

    expect(onSelectDeck).toHaveBeenCalledWith("[Pre-built] Secrets of Strixhaven (SOS)");
    expect(localStorage.getItem(`${STORAGE_KEY_PREFIX}[Pre-built] Secrets of Strixhaven (SOS)`)).toBeTruthy();
    expect(loadPreconDeckMap).toHaveBeenCalled();
  });

  it("lists each precon only under the format its product line is played in", async () => {
    const elves = {
      code: "DD1",
      name: "Elves",
      type: "Duel Deck",
      releaseDate: "2007-11-16",
      coveragePct: 100,
      mainBoard: [{ name: "Forest", count: 60 }],
    };
    vi.mocked(loadPreconDeckMap).mockResolvedValue({ ...commanderPrecon(), Elves_DD1: elves });
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({});
    const renderDecks = (format: "Commander" | "Freeform") => (
      <MyDecks mode="select" selectedFormat={format} activeDeckName={null} onSelectDeck={vi.fn()} />
    );

    const { rerender } = render(renderDecks("Commander"));
    expect(await screen.findByText("Secrets of Strixhaven (SOS)")).toBeInTheDocument();
    expect(screen.queryByText("Elves (DD1)")).not.toBeInTheDocument();

    rerender(renderDecks("Freeform"));
    expect(await screen.findByText("Elves (DD1)")).toBeInTheDocument();
    expect(screen.queryByText("Secrets of Strixhaven (SOS)")).not.toBeInTheDocument();
  });

  it("shows a Duel Deck's color identity from the engine, not from its basic lands", async () => {
    // Merfolk (DDT) runs only Islands beside the green-blue Cold-Eyed Selkie.
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      Merfolk_DDT: {
        code: "DDT",
        name: "Merfolk",
        type: "Duel Deck",
        coveragePct: 100,
        mainBoard: [{ name: "Cold-Eyed Selkie", count: 1 }, { name: "Island", count: 59 }],
      },
    });
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks, options) => {
      const result: DeckCompatibilityResult = {
        standard: { compatible: false, reasons: [] },
        commander: { compatible: false, reasons: [] },
        bo3_ready: false,
        unknown_cards: [],
        selected_format_compatible: true,
        selected_format_reasons: [],
        color_identity: ["U", "G"],
        color_distribution: [],
      };
      for (const { name } of decks) options?.onResult?.(name, result);
      return Object.fromEntries(decks.map(({ name }) => [name, result]));
    });
    render(<MyDecks mode="select" selectedFormat="Freeform" activeDeckName={null} onSelectDeck={vi.fn()} />);

    expect(await screen.findByText("Merfolk (DDT)")).toBeInTheDocument();
    expect(await screen.findByAltText("G")).toBeInTheDocument();
    expect(screen.getByAltText("U")).toBeInTheDocument();
  });

  it("reads a saved copy of a Duel Deck from the library, not from the published list", async () => {
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      Elves_DD1: {
        code: "DD1",
        name: "Elves",
        type: "Duel Deck",
        coveragePct: 100,
        mainBoard: [{ name: "Forest", count: 60 }],
      },
    });
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({});
    saveDeck("Elves (DD1)", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    render(<MyDecks mode="select" selectedFormat="Freeform" activeDeckName={null} onSelectDeck={vi.fn()} />);

    await waitFor(() => expect(vi.mocked(evaluateDeckCompatibilityBatch).mock.calls.flatMap(([batch]) => batch))
      .toContainEqual({
        name: "Elves (DD1)",
        deck: expect.objectContaining({ main: [expect.objectContaining({ name: "Island", count: 60 })] }),
      }));
    expect(screen.getAllByText("Elves (DD1)")).toHaveLength(1);
  });

  it("lists a deck its caller saved and selected while the format stayed the same", async () => {
    vi.mocked(loadPreconDeckMap).mockResolvedValue({});
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({});
    const renderDecks = (activeDeckName: string | null) => (
      <MyDecks
        mode="select"
        selectedFormat="Freeform"
        activeDeckName={activeDeckName}
        onSelectDeck={vi.fn()}
        onEditDeck={vi.fn()}
      />
    );
    saveDeck("Already Here", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    const { rerender } = render(renderDecks(null));
    expect(await screen.findByText("Already Here")).toBeInTheDocument();

    saveDeck("Saved By Caller", { main: [{ name: "Forest", count: 60 }], sideboard: [] });
    rerender(renderDecks("Saved By Caller"));

    expect(await screen.findByRole("button", { name: /Edit Saved By Caller/ })).toBeInTheDocument();
  });

  it("selecting a precon refused by a busy library shows the busy toast and does not select the deck", async () => {
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      secrets: {
        code: "SOS",
        name: "Secrets of Strixhaven",
        type: "Commander Deck",
        releaseDate: "2026-02-01",
        coveragePct: 100,
        mainBoard: [{ name: "Island", count: 99 }],
        sideBoard: [],
        commander: [{ name: "Zimone, Mystery Unraveler", count: 1 }],
      },
    });
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => {
      return Object.fromEntries(decks.map(({ name }) => [name, {
        standard: { compatible: false, reasons: [] },
        commander: { compatible: true, reasons: [] },
        bo3_ready: false,
        unknown_cards: [],
        selected_format_compatible: true,
        selected_format_reasons: [],
        color_identity: ["U"],
        color_distribution: [],
      }]));
    });
    const onSelectDeck = vi.fn();

    installFifoWebLocks();
    await resetSavedDeckLibraryForTests();
    useAppNotificationStore.setState({ notification: null, expiresAt: 0 });

    render(
      <MyDecks
        mode="select"
        selectedFormat="Commander"
        activeDeckName={null}
        onSelectDeck={onSelectDeck}
      />,
    );
    expect(await screen.findByText("Secrets of Strixhaven (SOS)")).toBeInTheDocument();

    let releaseHolder!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    setSavedDeckTxnLockWaitForTests(20);
    await userEvent.click(screen.getByText("Secrets of Strixhaven (SOS)"));

    await vi.waitFor(() => {
      expect(useAppNotificationStore.getState().notification?.title).toBe("Couldn't save deck");
    });
    expect(onSelectDeck).not.toHaveBeenCalled();

    setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
    releaseHolder();
    await holder;
    uninstallWebLocks();
  });

  it("a delete queued behind a transaction that replaces the deck leaves the replacement's data, metadata and active pointer", async () => {
    installFifoWebLocks();
    await resetSavedDeckLibraryForTests(); // clears localStorage; seed the deck after
    saveDeck("Deck Alpha", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    stampDeckMeta(testSavedDeckTxn, "Deck Alpha", 1000);
    localStorage.setItem(ACTIVE_DECK_KEY, "Deck Alpha");
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({});
    useAppNotificationStore.setState({ notification: null, expiresAt: 0 });

    render(<MyDecks mode="manage" activeDeckName={null} onCreateDeck={vi.fn()} onEditDeck={vi.fn()} />);
    expect(await screen.findByText("Deck Alpha")).toBeInTheDocument();

    let release!: () => void;
    const held = new Promise<void>((r) => { release = r; });
    const holder = withSavedDeckLibrary(async (txn) => {
      await held;
      removeSavedDeckData(txn, "Deck Alpha");
      removeDeckMeta(txn, "Deck Alpha");
      writeSavedDeckData(txn, "Deck Alpha", JSON.stringify({ main: [{ name: "Mountain", count: 60 }], sideboard: [] }));
      stampDeckMeta(txn, "Deck Alpha", 2000);
      toggleDeckStar(txn, "Deck Alpha");
      localStorage.setItem(ACTIVE_DECK_KEY, "Deck Alpha");
    });
    await vi.waitFor(async () => { expect((await navigator.locks.query()).held).toHaveLength(1); });

    await userEvent.click(screen.getByTitle("Delete deck"));
    await userEvent.click(screen.getByRole("button", { name: "Delete" }));
    await vi.waitFor(async () => { expect((await navigator.locks.query()).pending).toHaveLength(1); });

    release();
    await holder;
    await awaitSavedDeckLibraryIdle();

    expect(JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck Alpha") ?? "{}").main).toEqual([
      { name: "Mountain", count: 60 },
    ]);
    expect(getDeckMeta("Deck Alpha")).toEqual({ addedAt: 2000, starred: true });
    expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBe("Deck Alpha");
    expect(useAppNotificationStore.getState().notification).toEqual({
      title: "Couldn't delete deck",
      description: "This deck changed before your action ran, so nothing was changed. Check the deck and try again.",
    });
    uninstallWebLocks();
  });

  it("a delete queued behind a transaction that leaves the deck unchanged still deletes it", async () => {
    installFifoWebLocks();
    await resetSavedDeckLibraryForTests();
    saveDeck("Deck Alpha", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    stampDeckMeta(testSavedDeckTxn, "Deck Alpha", 1000);
    localStorage.setItem(ACTIVE_DECK_KEY, "Deck Alpha");
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({});
    useAppNotificationStore.setState({ notification: null, expiresAt: 0 });

    render(<MyDecks mode="manage" activeDeckName={null} onCreateDeck={vi.fn()} onEditDeck={vi.fn()} />);
    expect(await screen.findByText("Deck Alpha")).toBeInTheDocument();

    let release!: () => void;
    const held = new Promise<void>((r) => { release = r; });
    // The control: the same holder shape, minus the replacement — this queued action still
    // finds "Deck Alpha" unchanged and deletes it.
    const holder = withSavedDeckLibrary(async () => { await held; });
    await vi.waitFor(async () => { expect((await navigator.locks.query()).held).toHaveLength(1); });

    await userEvent.click(screen.getByTitle("Delete deck"));
    await userEvent.click(screen.getByRole("button", { name: "Delete" }));
    await vi.waitFor(async () => { expect((await navigator.locks.query()).pending).toHaveLength(1); });

    release();
    await holder;
    await awaitSavedDeckLibraryIdle();

    expect(localStorage.getItem(STORAGE_KEY_PREFIX + "Deck Alpha")).toBeNull();
    expect(getDeckMeta("Deck Alpha")).toBeNull();
    expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBeNull();
    expect(useAppNotificationStore.getState().notification).toBeNull();
    uninstallWebLocks();
  });

  it("deleting a precon tile that is not saved writes nothing and shows no toast", async () => {
    vi.mocked(loadPreconDeckMap).mockResolvedValue(commanderPrecon());
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({});
    useAppNotificationStore.setState({ notification: null, expiresAt: 0 });

    render(
      <MyDecks mode="manage" selectedFormat="Commander" activeDeckName={null} onCreateDeck={vi.fn()} onEditDeck={vi.fn()} />,
    );
    // Positive: the precon tile renders, so the click below reaches handleDeleteDeck. Scoped to
    // this tile — the bundled cEDH demo decks render "Delete deck" controls of their own.
    const tileText = await screen.findByText("Secrets of Strixhaven (SOS)");
    const tile = tileText.closest("[role=\"button\"]") as HTMLElement;
    await userEvent.click(within(tile).getByTitle("Delete deck"));
    await userEvent.click(screen.getByRole("button", { name: "Delete" }));

    expect(useAppNotificationStore.getState().notification).toBeNull();
    expect(localStorage.getItem(`${STORAGE_KEY_PREFIX}[Pre-built] Secrets of Strixhaven (SOS)`)).toBeNull();
  });

  it("deleting a deck refused by a busy library keeps the deck and shows the busy toast", async () => {
    installFifoWebLocks();
    await resetSavedDeckLibraryForTests(); // clears localStorage; seed the deck after
    saveDeck("Deck Alpha", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({});
    useAppNotificationStore.setState({ notification: null, expiresAt: 0 });

    render(
      <MyDecks
        mode="manage"
        activeDeckName={null}
        onCreateDeck={vi.fn()}
        onEditDeck={vi.fn()}
      />,
    );
    expect(await screen.findByText("Deck Alpha")).toBeInTheDocument();

    let releaseHolder!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    setSavedDeckTxnLockWaitForTests(20);
    await userEvent.click(screen.getByTitle("Delete deck"));
    await userEvent.click(screen.getByRole("button", { name: "Delete" }));

    await vi.waitFor(() => {
      expect(useAppNotificationStore.getState().notification?.title).toBe("Couldn't delete deck");
    });
    expect(screen.getByText("Deck Alpha")).toBeInTheDocument();
    expect(localStorage.getItem(`${STORAGE_KEY_PREFIX}Deck Alpha`)).toBeTruthy();

    setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
    releaseHolder();
    await holder;
    uninstallWebLocks();
  });

  it("adopting a feed deck refused by a busy library shows the busy toast and saves nothing", async () => {
    installFifoWebLocks();
    await resetSavedDeckLibraryForTests(); // clears localStorage; seed the feed deck after
    const feedDeck = {
      name: "Feed Deck",
      colors: ["U"],
      main: [{ name: "Island", count: 60 }],
      sideboard: [],
    };
    saveDeck("Feed Deck", { main: feedDeck.main, sideboard: [] });
    saveDeckOrigins({ "Feed Deck": "some-feed" });
    await setCachedFeed("some-feed", {
      id: "some-feed",
      name: "Some Feed",
      version: 1,
      updated: "2026-01-01T00:00:00Z",
      decks: [feedDeck],
    });
    saveFeedSubscriptions([{
      sourceId: "some-feed",
      url: "https://example.com/some-feed.json",
      type: "remote",
      subscribedAt: 1,
      lastRefreshedAt: 1,
      lastVersion: 1,
    }]);
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({});
    useAppNotificationStore.setState({ notification: null, expiresAt: 0 });
    vi.stubGlobal("prompt", vi.fn(() => "Feed Deck Copy"));

    render(
      <MyDecks
        mode="manage"
        activeDeckName={null}
        onCreateDeck={vi.fn()}
        onEditDeck={vi.fn()}
      />,
    );
    await userEvent.click(screen.getByRole("button", { name: "Subscriptions" }));
    expect(await screen.findByText("Feed Deck")).toBeInTheDocument();

    let releaseHolder!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    setSavedDeckTxnLockWaitForTests(20);
    await userEvent.click(screen.getByRole("button", { name: "Copy to My Decks" }));

    await vi.waitFor(() => {
      expect(useAppNotificationStore.getState().notification?.title).toBe("Couldn't save deck");
    });
    expect(localStorage.getItem(`${STORAGE_KEY_PREFIX}Feed Deck Copy`)).toBeNull();

    setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
    releaseHolder();
    await holder;
    uninstallWebLocks();
  });

  it("refreshing all feeds refused by a busy library shows the busy toast without an unhandled rejection", async () => {
    installFifoWebLocks();
    await resetSavedDeckLibraryForTests(); // clears localStorage; seed the subscription after
    await setCachedFeed("some-feed", {
      id: "some-feed",
      name: "Some Feed",
      version: 1,
      updated: "2026-01-01T00:00:00Z",
      decks: [{ name: "Some Feed Deck", colors: [], main: [{ name: "Island", count: 60 }], sideboard: [] }],
    });
    saveFeedSubscriptions([{
      sourceId: "some-feed",
      url: "https://example.com/some-feed.json",
      type: "remote",
      subscribedAt: 1,
      lastRefreshedAt: 1,
      lastVersion: 1,
    }]);
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({});
    useAppNotificationStore.setState({ notification: null, expiresAt: 0 });
    vi.stubGlobal("fetch", vi.fn().mockResolvedValue({
      ok: true,
      status: 200,
      statusText: "OK",
      json: () => Promise.resolve({
        id: "some-feed",
        name: "Some Feed",
        version: 2,
        updated: "2026-01-02T00:00:00Z",
        decks: [{ name: "Fresh Feed Deck", colors: [], main: [{ name: "Island", count: 60 }], sideboard: [] }],
      }),
    }));

    render(
      <MyDecks
        mode="manage"
        activeDeckName={null}
        onCreateDeck={vi.fn()}
        onEditDeck={vi.fn()}
      />,
    );
    await userEvent.click(screen.getByRole("button", { name: "Subscriptions" }));
    expect(await screen.findByText("Some Feed")).toBeInTheDocument();

    let releaseHolder!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    const holder = withSavedDeckLibrary(() => held);
    await vi.waitFor(async () => {
      expect((await navigator.locks.query()).held).toHaveLength(1);
    });

    setSavedDeckTxnLockWaitForTests(20);
    await userEvent.click(screen.getByRole("button", { name: "Refresh All" }));

    await vi.waitFor(() => {
      expect(useAppNotificationStore.getState().notification?.title).toBe("Couldn't update deck feeds");
    });
    expect(localStorage.getItem(`${STORAGE_KEY_PREFIX}Fresh Feed Deck`)).toBeNull();

    setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
    releaseHolder();
    await holder;
    uninstallWebLocks();
  });

  it("does not fall through to saved-deck art for a basic-only precon override", async () => {
    let resolvePrecons: (
      value: Awaited<ReturnType<typeof loadPreconDeckMap>>,
    ) => void = () => {};
    vi.mocked(loadPreconDeckMap).mockReturnValue(new Promise((resolve) => {
      resolvePrecons = resolve;
    }));

    render(
      <MyDecks
        mode="select"
        selectedFormat="Commander"
        activeDeckName={null}
        onSelectDeck={vi.fn()}
      />,
    );

    // The catalog already captured its saved-deck-name snapshot. Adding this
    // same-name deck now creates the exact hostile condition: a precon tile
    // exists, but an incorrect representative branch could still consult
    // local storage after finding no non-basic precon card.
    saveDeck("Basics Only (BAS)", {
      main: [{ name: "Saved Fallback", count: 1 }],
      sideboard: [],
    });
    resolvePrecons({
      basics: {
        code: "BAS",
        name: "Basics Only",
        type: "Commander Deck",
        releaseDate: "2026-02-01",
        coveragePct: 100,
        mainBoard: [{ name: "Forest", count: 100 }],
        sideBoard: [],
      },
    });

    expect(await screen.findByText("Basics Only (BAS)")).toBeInTheDocument();
    expect(useCardImage).toHaveBeenCalledWith("", {
      size: "art_crop",
      scryfallId: undefined,
      sourcePrinting: undefined,
    });
    expect(useCardImage).not.toHaveBeenCalledWith("Saved Fallback", expect.anything());
  });

  it("filters selection decks by source and precon set", async () => {
    saveDeck("User Commander", {
      main: [{ name: "Island", count: 99 }],
      sideboard: [],
      commander: ["Zimone, Mystery Unraveler"],
    });
    saveDeck("[Pre-built] Secrets of Strixhaven (SOS)", {
      main: [{ name: "Island", count: 99 }],
      sideboard: [],
      commander: ["Zimone, Mystery Unraveler"],
    });
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      sos: {
        code: "SOS",
        name: "Secrets of Strixhaven",
        type: "Commander Deck",
        releaseDate: "2026-02-01",
        coveragePct: 100,
        mainBoard: [{ name: "Island", count: 99 }],
        sideBoard: [],
        commander: [{ name: "Zimone, Mystery Unraveler", count: 1 }],
      },
      p0: {
        code: "P0",
        name: "Precon Zero",
        type: "Commander Deck",
        releaseDate: "2026-01-01",
        coveragePct: 100,
        mainBoard: [{ name: "Forest", count: 99 }],
        sideBoard: [],
        commander: [{ name: "Tatyova, Benthic Druid", count: 1 }],
      },
    });

    render(
      <MyDecks
        mode="select"
        selectedFormat="Commander"
        activeDeckName={null}
        onSelectDeck={vi.fn()}
      />,
    );

    expect(await screen.findByText("User Commander")).toBeInTheDocument();
    expect(await screen.findByText("Secrets of Strixhaven (SOS)")).toBeInTheDocument();

    const user = userEvent.setup();
    await user.click(screen.getByRole("button", { name: "Deck source" }));
    await user.click(screen.getByRole("option", { name: "My decks" }));

    expect(screen.getByText("User Commander")).toBeInTheDocument();
    expect(screen.queryByText("Secrets of Strixhaven (SOS)")).not.toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Deck source" }));
    await user.click(screen.getByRole("option", { name: "Precons" }));

    expect(screen.queryByText("User Commander")).not.toBeInTheDocument();
    expect(screen.getByText("Secrets of Strixhaven (SOS)")).toBeInTheDocument();

    await user.click(screen.getByRole("button", { name: "Precon set" }));
    await user.click(screen.getByRole("option", { name: "P0" }));

    expect(screen.queryByText("Secrets of Strixhaven (SOS)")).not.toBeInTheDocument();
    expect(screen.getByText("Precon Zero (P0)")).toBeInTheDocument();
  });

  it("random selection prefers exact-format feed decks over incompatible user decks", async () => {
    saveDeck("Known Standard", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    saveDeck("User Pauper", { main: [{ name: "Lightning Bolt", count: 60 }], sideboard: [] });
    saveDeckOrigins({ "Known Standard": "mtggoldfish-standard" });
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({
      "User Pauper": {
        standard: { compatible: false, reasons: [] },
        commander: { compatible: false, reasons: [] },
        bo3_ready: false,
        unknown_cards: [],
        selected_format_compatible: false,
        selected_format_reasons: ["Not Standard legal"],
        color_identity: ["R"],
        color_distribution: [],
      },
    });
    const onSelectDeck = vi.fn();

    render(
      <MyDecks
        mode="select"
        selectedFormat="Standard"
        activeDeckName={null}
        onSelectDeck={onSelectDeck}
      />,
    );

    expect(await screen.findByText("Known Standard")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Random Deck" }));

    await waitFor(() => expect(onSelectDeck).toHaveBeenCalledWith("Known Standard"));
    expect(onSelectDeck).not.toHaveBeenCalledWith("User Pauper");
  });

  it("falls back to a legal deck when the pool selection holds only an incompatible one", async () => {
    saveDeck("Known Standard", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    saveDeck("User Pauper", { main: [{ name: "Lightning Bolt", count: 60 }], sideboard: [] });
    saveDeckOrigins({ "Known Standard": "mtggoldfish-standard" });
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({
      "User Pauper": {
        standard: { compatible: false, reasons: [] },
        commander: { compatible: false, reasons: [] },
        bo3_ready: false,
        unknown_cards: [],
        selected_format_compatible: false,
        selected_format_reasons: ["Not Standard legal"],
        color_identity: ["R"],
        color_distribution: [],
      },
    });
    // The legal feed mirror is visible but unselected; only the unchecked
    // user deck is selected. The first click must discover the mismatch and
    // still serve the legal deck.
    const prefs = usePreferencesStore.getState();
    const restoreSelection = prefs.humanPoolSelection;
    act(() => {
      usePreferencesStore.setState({
        humanPoolSelection: setPoolDeckIncluded(
          {
            ...emptyPoolSelection(),
            excludedGroups: [UNFILED_POOL_GROUP, feedPoolGroup("mtggoldfish-standard")],
          },
          savedDeckCatalogId("User Pauper"),
          true,
        ),
      });
    });
    try {
      const onSelectDeck = vi.fn();
      render(
        <MyDecks
          mode="select"
          selectedFormat="Standard"
          activeDeckName={null}
          onSelectDeck={onSelectDeck}
        />,
      );

      expect(await screen.findByText("Known Standard")).toBeInTheDocument();
      await userEvent.click(screen.getByRole("button", { name: "Random Deck" }));

      await waitFor(() => expect(onSelectDeck).toHaveBeenCalledWith("Known Standard"));
      expect(onSelectDeck).not.toHaveBeenCalledWith("User Pauper");
    } finally {
      act(() => {
        usePreferencesStore.setState({ humanPoolSelection: restoreSelection });
      });
    }
  });

  it("keeps a legal curated user deck instead of falling back to an excluded known-format deck", async () => {
    saveDeck("Known Standard", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    saveDeck("User Standard", { main: [{ name: "Plains", count: 60 }], sideboard: [] });
    saveDeckOrigins({ "Known Standard": "mtggoldfish-standard" });
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => compatibleBatch(decks));
    // The known-format feed mirror is visible but excluded; only the
    // compatibility-confirmed user deck is selected. Tier 1 is fully legal,
    // so curation must hold — no fallback to the tier-0 mirror.
    const prefs = usePreferencesStore.getState();
    const restoreSelection = prefs.humanPoolSelection;
    act(() => {
      usePreferencesStore.setState({
        humanPoolSelection: setPoolDeckIncluded(
          {
            ...emptyPoolSelection(),
            excludedGroups: [UNFILED_POOL_GROUP, feedPoolGroup("mtggoldfish-standard")],
          },
          savedDeckCatalogId("User Standard"),
          true,
        ),
      });
    });
    try {
      const onSelectDeck = vi.fn();
      render(
        <MyDecks
          mode="select"
          selectedFormat="Standard"
          activeDeckName={null}
          onSelectDeck={onSelectDeck}
        />,
      );

      expect(await screen.findByText("Known Standard")).toBeInTheDocument();
      await userEvent.click(screen.getByRole("button", { name: "Random Deck" }));

      await waitFor(() => expect(onSelectDeck).toHaveBeenCalledWith("User Standard"));
      expect(onSelectDeck).not.toHaveBeenCalledWith("Known Standard");
    } finally {
      act(() => {
        usePreferencesStore.setState({ humanPoolSelection: restoreSelection });
      });
    }
  });

  it("clears a search-hidden explicit include when its folder is unselected", async () => {
    saveDeck("Alpha Aggro", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    saveDeck("Beta Beatdown", { main: [{ name: "Mountain", count: 60 }], sideboard: [] });
    localStorage.setItem(
      DECK_FOLDERS_KEY,
      JSON.stringify([{ id: "f1", name: "Battlebox", order: 0 }]),
    );
    localStorage.setItem(
      DECK_METADATA_KEY,
      JSON.stringify({
        "Alpha Aggro": { addedAt: 1, folderId: "f1" },
        "Beta Beatdown": { addedAt: 2, folderId: "f1" },
      }),
    );
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => compatibleBatch(decks));
    // Beta carries a pre-existing explicit include (rescued before searching).
    const prefs = usePreferencesStore.getState();
    const restoreSelection = prefs.humanPoolSelection;
    act(() => {
      usePreferencesStore.setState({
        humanPoolSelection: setPoolDeckIncluded(
          emptyPoolSelection(),
          savedDeckCatalogId("Beta Beatdown"),
          true,
        ),
      });
    });
    try {
      render(
        <MyDecks
          mode="select"
          selectedFormat="Standard"
          activeDeckName={null}
          onSelectDeck={vi.fn()}
        />,
      );

      await screen.findByText("Alpha Aggro");
      await screen.findByText("Beta Beatdown");
      await userEvent.type(screen.getByPlaceholderText(/Search decks/), "alpha");
      expect(screen.queryByText("Beta Beatdown")).not.toBeInTheDocument();

      await userEvent.click(screen.getByRole("button", { name: /Your random pool/ }));
      await userEvent.click(screen.getByRole("checkbox", { name: "Battlebox" }));

      const selection = usePreferencesStore.getState().humanPoolSelection;
      expect(selection.excludedGroups).toEqual([folderPoolGroup("f1")]);
      expect(selection.includedDecks).toEqual([]);
    } finally {
      act(() => {
        usePreferencesStore.setState({ humanPoolSelection: restoreSelection });
      });
    }
  });

  it("drops a deck moved to an excluded folder by a storage event from the random pool", async () => {
    saveDeck("Mover", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    saveDeck("Stayer", { main: [{ name: "Mountain", count: 60 }], sideboard: [] });
    localStorage.setItem(
      DECK_FOLDERS_KEY,
      JSON.stringify([
        { id: "f1", name: "Kept", order: 0 },
        { id: "f2", name: "Cut", order: 1 },
      ]),
    );
    localStorage.setItem(
      DECK_METADATA_KEY,
      JSON.stringify({
        Mover: { addedAt: 1, folderId: "f1" },
        Stayer: { addedAt: 2, folderId: "f1" },
      }),
    );
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => compatibleBatch(decks));
    // Both decks start included; Stayer never moves, so no fallback can mask
    // a stale membership memo.
    const prefs = usePreferencesStore.getState();
    const restoreSelection = prefs.humanPoolSelection;
    act(() => {
      usePreferencesStore.setState({
        humanPoolSelection: { ...emptyPoolSelection(), excludedGroups: [folderPoolGroup("f2")] },
      });
    });
    const randomSpy = vi.spyOn(Math, "random").mockReturnValue(0);
    try {
      const onSelectDeck = vi.fn();
      render(
        <MyDecks
          mode="select"
          selectedFormat="Standard"
          activeDeckName={null}
          onSelectDeck={onSelectDeck}
        />,
      );

      await screen.findByText("Mover");
      await screen.findByText("Stayer");

      // Another tab moves Mover into the excluded folder: same catalog, same
      // selection, only the folder assignment changes.
      localStorage.setItem(
        DECK_METADATA_KEY,
        JSON.stringify({
          Mover: { addedAt: 1, folderId: "f2" },
          Stayer: { addedAt: 2, folderId: "f1" },
        }),
      );
      act(() => {
        window.dispatchEvent(new Event("storage"));
      });
      await screen.findByRole("button", { name: /Your random pool 1 of 2/ });

      await userEvent.click(screen.getByRole("button", { name: "Random Deck" }));
      await waitFor(() => expect(onSelectDeck).toHaveBeenCalledWith("Stayer"));
      expect(onSelectDeck).not.toHaveBeenCalledWith("Mover");
    } finally {
      randomSpy.mockRestore();
      act(() => {
        usePreferencesStore.setState({ humanPoolSelection: restoreSelection });
      });
    }
  });

  it("can defer random selection without materializing a concrete deck", async () => {
    saveDeck("Known Standard", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    const onSelectDeck = vi.fn();

    render(
      <MyDecks
        mode="select"
        selectedFormat="Standard"
        activeDeckName={null}
        onSelectDeck={onSelectDeck}
        randomSelectionMode="defer"
      />,
    );

    expect(await screen.findByText("Known Standard")).toBeInTheDocument();
    await userEvent.click(screen.getByRole("button", { name: "Random Deck" }));

    expect(onSelectDeck).toHaveBeenCalledWith(RANDOM_DECK_SELECTION);
    expect(evaluateDeckCompatibilityBatch).not.toHaveBeenCalledWith(
      expect.any(Array),
      expect.objectContaining({ summaryOnly: true }),
    );
  });

  it("restricts the human pool preview by cedhMode even when every seat is Medium, ignoring search", async () => {
    saveDeck("Bracket Two", { main: [{ name: "Island", count: 99 }], sideboard: [], format: "Commander" } as ParsedDeck);
    saveDeck("Bracket Five", { main: [{ name: "Swamp", count: 99 }], sideboard: [], format: "Commander" } as ParsedDeck);
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => compatibleBatch(decks));
    const twoId = savedDeckCatalogId("Bracket Two");
    const fiveId = savedDeckCatalogId("Bracket Five");
    // cEDH is table-wide: the persisted seats keep their remembered Medium
    // difficulty while the toggle restricts the draw to bracket 5.
    const prefs = usePreferencesStore.getState();
    const restore = {
      aiSeats: prefs.aiSeats,
      cedhMode: prefs.cedhMode,
      aiBracketFilter: prefs.aiBracketFilter,
      humanPoolSelection: prefs.humanPoolSelection,
    };
    act(() => {
      usePreferencesStore.setState({
        aiSeats: [{ difficulty: "Medium", deckId: AI_DECK_RANDOM }],
        cedhMode: true,
        aiBracketFilter: [],
        // The simulated legal catalog holds only the two saved decks, so the
        // bundled precon demos never enter the deferred tree.
        humanPoolSelection: setPoolDeckIncluded(
          setPoolGroupIncluded(emptyPoolSelection(), UNFILED_POOL_GROUP, [twoId, fiveId], false),
          twoId,
          true,
        ),
      });
    });
    try {
      render(
        <MyDecks
          mode="select"
          selectedFormat="Commander"
          activeDeckName={null}
          onSelectDeck={vi.fn()}
          randomSelectionMode="defer"
          aiCatalog={{
            candidates: [legalCandidate("Bracket Two", 2), legalCandidate("Bracket Five", 5)],
            allCandidates: [legalCandidate("Bracket Two", 2), legalCandidate("Bracket Five", 5)],
          }}
        />,
      );

      await screen.findByText("Bracket Five");
      expect(screen.queryByText("Bracket Two")).not.toBeInTheDocument();
      expect(screen.getByRole("button", { name: /Your random pool 1 of 2.*0 playable/ })).toBeInTheDocument();
      // Both the tree warning and the seat-adjacent banner fire: the lone
      // bracket-2 pick cannot survive the cEDH bracket-5 draw base.
      expect(screen.getAllByText(/None of the 1 selected/)).toHaveLength(2);
      expect(within(screen.getByRole("status")).getByText(/your random deck/)).toBeInTheDocument();

      // Both legal decks are in the pool universe before the search …
      await userEvent.click(screen.getByRole("button", { name: /Your random pool/ }));
      await userEvent.click(screen.getByRole("button", { name: /Unfiled 1 of 2/ }));
      expect(screen.getByRole("checkbox", { name: "Bracket Two" })).toBeInTheDocument();
      expect(screen.getByRole("checkbox", { name: "Bracket Five" })).toBeInTheDocument();

      // Searching a single matching deck still leaves the deferred pool on
      // the full legal catalog, so the warning to the real bracket-5 base is
      // retained.
      await userEvent.type(screen.getByPlaceholderText(/Search decks/), "Bracket Five");
      expect(screen.getByRole("button", { name: "Bracket Five 99 cards" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Bracket Two 99 cards" })).not.toBeInTheDocument();
      expect(screen.getByRole("checkbox", { name: "Bracket Five" })).toBeInTheDocument();
      expect(screen.getByRole("button", { name: /Your random pool 1 of 2.*0 playable/ })).toBeInTheDocument();
      expect(screen.getAllByText(/None of the 1 selected/)).toHaveLength(2);
    } finally {
      act(() => {
        usePreferencesStore.setState(restore);
      });
    }
  });

  it("filters the deck grid and legal precons by the selected bracket filter", async () => {
    saveDeck("Core Deck", { main: [{ name: "Island", count: 99 }], sideboard: [], commander: ["Test Commander"], format: "Commander" } as ParsedDeck);
    saveDeck("Optimized Deck", { main: [{ name: "Swamp", count: 99 }], sideboard: [], commander: ["Test Commander"], format: "Commander" } as ParsedDeck);
    saveDeck("CEDH Deck", { main: [{ name: "Mountain", count: 99 }], sideboard: [], commander: ["Test Commander"], format: "Commander", bracket: 5 } as ParsedDeck);
    saveDeck("Estimated cEDH", { main: [{ name: "Plains", count: 99 }], sideboard: [], commander: ["Test Commander"], format: "Commander" } as ParsedDeck);
    saveDeck("Untagged Deck", { main: [{ name: "Forest", count: 99 }], sideboard: [], commander: ["Test Commander"], format: "Commander" } as ParsedDeck);
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => compatibleBatch(decks));
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      CorePrecon: {
        code: "COR",
        name: "Core Precon",
        type: "Commander Deck",
        coveragePct: 100,
        mainBoard: [{ name: "Island", count: 99 }],
        sideBoard: [],
        commander: [{ name: "Test Commander", count: 1 }],
      },
      OptimizedPrecon: {
        code: "OPT",
        name: "Optimized Precon",
        type: "Commander Deck",
        coveragePct: 100,
        mainBoard: [{ name: "Swamp", count: 99 }],
        sideBoard: [],
        commander: [{ name: "Test Commander", count: 1 }],
      },
      CEDHPrecon: {
        code: "CED",
        name: "CEDH Precon",
        type: "Commander Deck",
        coveragePct: 100,
        mainBoard: [{ name: "Mountain", count: 99 }],
        sideBoard: [],
        commander: [{ name: "Test Commander", count: 1 }],
      },
    });
    const corePrecon = legalCandidate("Core Precon (COR)", 2);
    const optimizedPrecon = legalCandidate("Optimized Precon (OPT)", 4);
    const cedhPrecon = legalCandidate("CEDH Precon (CED)", 5);
    const estimatedCedh = {
      ...legalCandidate("Estimated cEDH", 5),
      declaredBracket: null,
    };
    const prefs = usePreferencesStore.getState();
    const restoreBracketFilter = prefs.aiBracketFilter;
    const restoreCedhMode = prefs.cedhMode;
    act(() => {
      usePreferencesStore.setState({ aiBracketFilter: [], cedhMode: false });
    });
    try {
      render(
        <MyDecks
          mode="select"
          selectedFormat="Commander"
          activeDeckName={null}
          onSelectDeck={vi.fn()}
          randomSelectionMode="defer"
          aiCatalog={{
            candidates: [
              legalCandidate("Core Deck", 2),
              legalCandidate("Optimized Deck", 4),
              legalCandidate("CEDH Deck", 5),
              estimatedCedh,
              legalCandidate("Untagged Deck", null),
              { ...corePrecon, id: "precon:CorePrecon" },
              { ...optimizedPrecon, id: "precon:OptimizedPrecon" },
              { ...cedhPrecon, id: "precon:CEDHPrecon" },
            ],
            allCandidates: [],
          }}
        />,
      );

      await screen.findByText("Core Deck");
      await screen.findByText("Optimized Deck");
      await screen.findByText("CEDH Deck");
      await screen.findByText("Estimated cEDH");
      await screen.findByText("Untagged Deck");
      await screen.findByText("Core Precon (COR)");
      await screen.findByText("Optimized Precon (OPT)");
      await screen.findByText("CEDH Precon (CED)");

      await userEvent.click(screen.getByRole("button", { name: /^2 / }));

      expect(usePreferencesStore.getState().aiBracketFilter).toEqual([2]);
      expect(screen.getByText("Core Deck")).toBeInTheDocument();
      expect(screen.getByText("Core Precon (COR)")).toBeInTheDocument();
      expect(screen.queryByText("Optimized Deck")).not.toBeInTheDocument();
      expect(screen.queryByText("CEDH Deck")).not.toBeInTheDocument();
      expect(screen.queryByText("Estimated cEDH")).not.toBeInTheDocument();
      expect(screen.queryByText("Untagged Deck")).not.toBeInTheDocument();
      expect(screen.queryByText("Optimized Precon (OPT)")).not.toBeInTheDocument();
      expect(screen.queryByText("CEDH Precon (CED)")).not.toBeInTheDocument();

      // Multiple selected brackets show the union, still excluding untagged decks.
      await userEvent.click(screen.getByRole("button", { name: /^4 / }));
      expect(usePreferencesStore.getState().aiBracketFilter).toEqual([2, 4]);
      expect(screen.getByText("Core Deck")).toBeInTheDocument();
      expect(screen.getByText("Optimized Deck")).toBeInTheDocument();
      expect(screen.getByText("Core Precon (COR)")).toBeInTheDocument();
      expect(screen.getByText("Optimized Precon (OPT)")).toBeInTheDocument();
      expect(screen.queryByText("CEDH Deck")).not.toBeInTheDocument();
      expect(screen.queryByText("Estimated cEDH")).not.toBeInTheDocument();
      expect(screen.queryByText("Untagged Deck")).not.toBeInTheDocument();
      expect(screen.queryByText("CEDH Precon (CED)")).not.toBeInTheDocument();

      await userEvent.click(screen.getByRole("button", { name: /^2 / }));
      await userEvent.click(screen.getByRole("button", { name: /^4 / }));
      expect(usePreferencesStore.getState().aiBracketFilter).toEqual([]);
      expect(await screen.findByText("Untagged Deck")).toBeInTheDocument();
      expect(await screen.findByText("Optimized Precon (OPT)")).toBeInTheDocument();

      // cEDH wins over a stale manual bracket selection and follows the
      // declared tag, not an estimate, matching the random-pool authority.
      await userEvent.click(screen.getByRole("button", { name: /^2 / }));
      act(() => {
        usePreferencesStore.setState({ cedhMode: true });
      });
      expect(usePreferencesStore.getState().aiBracketFilter).toEqual([2]);
      expect(screen.getByText("CEDH Deck")).toBeInTheDocument();
      expect(screen.getByText("CEDH Precon (CED)")).toBeInTheDocument();
      expect(screen.queryByText("Estimated cEDH")).not.toBeInTheDocument();
      expect(screen.queryByText("Core Deck")).not.toBeInTheDocument();
      expect(screen.queryByText("Optimized Deck")).not.toBeInTheDocument();
      expect(screen.queryByText("Untagged Deck")).not.toBeInTheDocument();
      expect(screen.queryByText("Core Precon (COR)")).not.toBeInTheDocument();
      expect(screen.queryByText("Optimized Precon (OPT)")).not.toBeInTheDocument();
    } finally {
      act(() => {
        usePreferencesStore.setState({
          aiBracketFilter: restoreBracketFilter,
          cedhMode: restoreCedhMode,
        });
      });
    }
  });

  it("keeps Random selection and bracket controls available when the bracket filter hides every tile", async () => {
    saveDeck("Core Deck", { main: [{ name: "Island", count: 99 }], sideboard: [], commander: ["Test Commander"], format: "Commander" } as ParsedDeck);
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => compatibleBatch(decks));
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      CorePrecon: {
        code: "COR",
        name: "Core Precon",
        type: "Commander Deck",
        coveragePct: 100,
        mainBoard: [{ name: "Island", count: 99 }],
        sideBoard: [],
        commander: [{ name: "Test Commander", count: 1 }],
      },
    });
    const corePrecon = { ...legalCandidate("Core Precon (COR)", 2), id: "precon:CorePrecon" };
    const prefs = usePreferencesStore.getState();
    const restoreBracketFilter = prefs.aiBracketFilter;
    const restoreCedhMode = prefs.cedhMode;
    act(() => {
      usePreferencesStore.setState({ aiBracketFilter: [], cedhMode: false });
    });
    try {
      const onSelectDeck = vi.fn();
      render(
        <MyDecks
          mode="select"
          selectedFormat="Commander"
          activeDeckName={null}
          onSelectDeck={onSelectDeck}
          randomSelectionMode="defer"
          aiCatalog={{
            candidates: [legalCandidate("Core Deck", 2), corePrecon],
            allCandidates: [legalCandidate("Core Deck", 2), corePrecon],
          }}
        />,
      );

      await screen.findByText("Core Deck");
      await screen.findByText("Core Precon (COR)");
      await userEvent.click(screen.getByRole("button", { name: /^1 / }));

      expect(screen.queryByText("Core Deck")).not.toBeInTheDocument();
      expect(screen.queryByText("Core Precon (COR)")).not.toBeInTheDocument();
      expect(await screen.findByRole("button", { name: "Random Deck" })).toBeEnabled();

      await userEvent.click(screen.getByRole("button", { name: "Random Deck" }));
      expect(onSelectDeck).toHaveBeenCalledWith(RANDOM_DECK_SELECTION);

      await userEvent.click(screen.getByRole("button", { name: /^1 / }));
      expect(await screen.findByText("Core Deck")).toBeInTheDocument();
      expect(await screen.findByText("Core Precon (COR)")).toBeInTheDocument();
    } finally {
      act(() => {
        usePreferencesStore.setState({
          aiBracketFilter: restoreBracketFilter,
          cedhMode: restoreCedhMode,
        });
      });
    }
  });

  it("keeps a freshly picked precon visible under its prior bracket and declared tag", async () => {
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      CedhPrecon_CED: {
        code: "CED",
        name: "Cedh Precon",
        type: "Commander Deck",
        coveragePct: 100,
        mainBoard: [{ name: "Island", count: 99 }],
        sideBoard: [],
        commander: [{ name: "Test Commander", count: 1 }],
      },
    });
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => compatibleBatch(decks));
    const precon: AiDeckCandidate = {
      ...preconCandidate("CedhPrecon_CED", "Cedh Precon (CED)"),
      source: { type: "precon", deckId: "CedhPrecon_CED", code: "CED" },
      bracket: 5,
      declaredBracket: 5,
    };
    const savedCopy: AiDeckCandidate = {
      ...legalCandidate("[Pre-built] Cedh Precon (CED)", null),
      bracket: 2,
    };
    const prefs = usePreferencesStore.getState();
    const restoreBracketFilter = prefs.aiBracketFilter;
    const restoreCedhMode = prefs.cedhMode;
    act(() => {
      usePreferencesStore.setState({ aiBracketFilter: [2], cedhMode: true });
    });
    try {
      const onSelectDeck = vi.fn();
      const renderDecks = (candidates: AiDeckCandidate[]) => (
        <MyDecks
          mode="select"
          selectedFormat="Commander"
          activeDeckName={null}
          onSelectDeck={onSelectDeck}
          randomSelectionMode="defer"
          aiCatalog={{ candidates, allCandidates: candidates }}
        />
      );
      const { rerender } = render(renderDecks([precon]));

      expect(await screen.findByText("Cedh Precon (CED)")).toBeInTheDocument();
      await userEvent.click(screen.getByText("Cedh Precon (CED)"));
      await waitFor(() => expect(onSelectDeck).toHaveBeenCalledWith("[Pre-built] Cedh Precon (CED)"));
      // The refreshed catalog carries the saved copy's own (lower) estimate
      // without its declared tag; the precon's declared bracket must win.
      rerender(renderDecks([precon, savedCopy]));
      expect(screen.getByText("Cedh Precon (CED)")).toBeInTheDocument();

      // The preserved precon bracket also keeps it visible under a manual filter.
      act(() => {
        usePreferencesStore.setState({ aiBracketFilter: [5], cedhMode: false });
      });
      expect(screen.getByText("Cedh Precon (CED)")).toBeInTheDocument();
    } finally {
      act(() => {
        usePreferencesStore.setState({
          aiBracketFilter: restoreBracketFilter,
          cedhMode: restoreCedhMode,
        });
      });
    }
  });

  it("hides illegal precons from a filtered cEDH grid while keeping legal ones pickable", async () => {
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => compatibleBatch(decks));
    // Stands in for a legal bracket 5 precon by being in the legal catalog
    // below. The real list also has Mana Crypt, and no bundled one is legal.
    const legalCedu: AiDeckCandidate = {
      ...preconCandidate("BundledCedh_InallaThoracle_Demo", "cEDH Demo - Inalla Thoracle Combo (BCDI)"),
      source: { type: "precon", deckId: "BundledCedh_InallaThoracle_Demo", code: "BCDI" },
      bracket: 5,
      declaredBracket: 5,
    };
    const prefs = usePreferencesStore.getState();
    const restoreBracketFilter = prefs.aiBracketFilter;
    const restoreCedhMode = prefs.cedhMode;
    act(() => {
      usePreferencesStore.setState({ aiBracketFilter: [], cedhMode: true });
    });
    try {
      const onSelectDeck = vi.fn();
      render(
        <MyDecks
          mode="select"
          selectedFormat="Commander"
          activeDeckName={null}
          onSelectDeck={onSelectDeck}
          randomSelectionMode="defer"
          aiCatalog={{
            candidates: [legalCedu],
            allCandidates: [legalCedu],
          }}
        />,
      );

      expect(await screen.findByText("cEDH Demo - Inalla Thoracle Combo (BCDI)")).toBeInTheDocument();
      // Present in the raw bundled catalog (bracket 5) but absent from the legal
      // catalog because Mana Crypt is banned in Commander.
      expect(screen.queryByText("cEDH Demo - Heliod Combo (BCDH)")).not.toBeInTheDocument();

      await userEvent.click(screen.getByText("cEDH Demo - Inalla Thoracle Combo (BCDI)"));
      await waitFor(() =>
        expect(onSelectDeck).toHaveBeenCalledWith("[Pre-built] cEDH Demo - Inalla Thoracle Combo (BCDI)"),
      );
    } finally {
      act(() => {
        usePreferencesStore.setState({
          aiBracketFilter: restoreBracketFilter,
          cedhMode: restoreCedhMode,
        });
      });
    }
  });

  it.each(["bundled", "saved"])("keeps the set of a %s precon selected when a bracket with no matches is toggled on and off", async (kind) => {
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => compatibleBatch(decks));
    let setPrecon: AiDeckCandidate;
    if (kind === "saved") {
      saveDeck("[Pre-built] Set Precon (SET)", { main: [{ name: "Island", count: 99 }], sideboard: [], commander: ["Test Commander"], format: "Commander" } as ParsedDeck);
      vi.mocked(loadPreconDeckMap).mockResolvedValue({});
      setPrecon = legalCandidate("[Pre-built] Set Precon (SET)", 2);
    } else {
      vi.mocked(loadPreconDeckMap).mockResolvedValue({
        SetPrecon: {
          code: "SET",
          name: "Set Precon",
          type: "Commander Deck",
          coveragePct: 100,
          mainBoard: [{ name: "Island", count: 99 }],
          sideBoard: [],
          commander: [{ name: "Test Commander", count: 1 }],
        },
      });
      setPrecon = { ...preconCandidate("SetPrecon", "Set Precon (SET)"), bracket: 2 };
    }
    const prefs = usePreferencesStore.getState();
    const restore = { aiBracketFilter: prefs.aiBracketFilter, cedhMode: prefs.cedhMode };
    act(() => {
      usePreferencesStore.setState({ aiBracketFilter: [], cedhMode: false });
    });
    try {
      render(
        <MyDecks
          mode="select"
          selectedFormat="Commander"
          activeDeckName={null}
          onSelectDeck={vi.fn()}
          randomSelectionMode="defer"
          aiCatalog={{ candidates: [setPrecon], allCandidates: [setPrecon] }}
        />,
      );

      await screen.findByText("Set Precon (SET)");
      await userEvent.click(screen.getByRole("button", { name: "Deck source" }));
      await userEvent.click(screen.getByRole("option", { name: "Precons" }));
      await userEvent.click(screen.getByRole("button", { name: "Precon set" }));
      await userEvent.click(screen.getByRole("option", { name: "SET" }));

      await userEvent.click(screen.getByRole("button", { name: /^1 / }));
      expect(screen.queryByText("Set Precon (SET)")).not.toBeInTheDocument();
      await userEvent.click(screen.getByRole("button", { name: /^1 / }));

      expect(await screen.findByText("Set Precon (SET)")).toBeInTheDocument();
      expect(screen.getByRole("button", { name: "Precon set" })).toHaveTextContent("SET");
    } finally {
      act(() => {
        usePreferencesStore.setState(restore);
      });
    }
  });

  it("keeps the random-pool tree mounted and focused when a no-match bracket empties the grid", async () => {
    saveDeck("Core Deck", { main: [{ name: "Island", count: 99 }], sideboard: [], commander: ["Test Commander"], format: "Commander" } as ParsedDeck);
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => compatibleBatch(decks));
    const prefs = usePreferencesStore.getState();
    const restoreBracketFilter = prefs.aiBracketFilter;
    const restoreCedhMode = prefs.cedhMode;
    act(() => {
      usePreferencesStore.setState({ aiBracketFilter: [], cedhMode: false });
    });
    try {
      render(
        <MyDecks
          mode="select"
          selectedFormat="Commander"
          activeDeckName={null}
          onSelectDeck={vi.fn()}
          randomSelectionMode="defer"
          aiCatalog={{
            candidates: [legalCandidate("Core Deck", 2)],
            allCandidates: [legalCandidate("Core Deck", 2)],
          }}
        />,
      );

      await screen.findByText("Core Deck");
      await userEvent.click(screen.getByRole("button", { name: /Your random pool/ }));
      await userEvent.click(screen.getByRole("button", { name: /Unfiled/ }));
      const bracketButton = screen.getByRole("button", { name: /^1 / });
      bracketButton.focus();

      await userEvent.keyboard(" ");
      expect(usePreferencesStore.getState().aiBracketFilter).toEqual([1]);
      expect(document.activeElement).toBe(bracketButton);
      expect(screen.getByRole("checkbox", { name: "Core Deck" })).toBeInTheDocument();
      expect(screen.queryByRole("button", { name: "Core Deck 99 cards" })).not.toBeInTheDocument();

      await userEvent.keyboard(" ");
      expect(usePreferencesStore.getState().aiBracketFilter).toEqual([]);
      expect(document.activeElement).toBe(bracketButton);
      expect(await screen.findByText("Core Deck", { selector: "p" })).toBeInTheDocument();
    } finally {
      act(() => {
        usePreferencesStore.setState({
          aiBracketFilter: restoreBracketFilter,
          cedhMode: restoreCedhMode,
        });
      });
    }
  });

  it("warns zero selected when the only selected deck is absent from the legal catalog", async () => {
    saveDeck("Pauper Deck", { main: [{ name: "Lightning Bolt", count: 60 }], sideboard: [] });
    saveDeck("Standard Deck", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    // Only the Standard deck has scanned: the Pauper deck stays visible (the
    // display retains unscanned user decks) but the completed legal catalog
    // finished without it, so game start cannot draw it.
    vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) =>
      compatibleBatch(decks.filter((deck) => deck.name === "Standard Deck")),
    );
    const pauperId = savedDeckCatalogId("Pauper Deck");
    const standardId = savedDeckCatalogId("Standard Deck");
    const prefs = usePreferencesStore.getState();
    const restoreSelection = prefs.humanPoolSelection;
    act(() => {
      usePreferencesStore.setState({
        humanPoolSelection: setPoolDeckIncluded(
          setPoolGroupIncluded(emptyPoolSelection(), UNFILED_POOL_GROUP, [pauperId, standardId], false),
          pauperId,
          true,
        ),
      });
    });
    try {
      render(
        <MyDecks
          mode="select"
          selectedFormat="Standard"
          activeDeckName={null}
          onSelectDeck={vi.fn()}
          randomSelectionMode="defer"
          aiCatalog={{
            candidates: [legalCandidate("Standard Deck", null)],
            allCandidates: [legalCandidate("Pauper Deck", null), legalCandidate("Standard Deck", null)],
          }}
        />,
      );

      // The display universe is untouched: both tiles still show.
      await screen.findByText("Pauper Deck");
      await screen.findByText("Standard Deck");
      // But the deferred preview counts the legal universe, where the
      // selection matches nothing: the zero-selection fallback warning fires.
      expect(screen.getByRole("button", { name: /Your random pool 0 of 1/ })).toBeInTheDocument();
      expect(screen.getByText(/Everything is excluded/)).toBeInTheDocument();
    } finally {
      act(() => {
        usePreferencesStore.setState({ humanPoolSelection: restoreSelection });
      });
    }
  });

  it("clears a hidden cross-format override when its folder is unselected", async () => {
    saveDeck("Standard Deck", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    saveDeck("Commander Deck", { main: [{ name: "Sol Ring", count: 60 }], sideboard: [] });
    const commanderId = savedDeckCatalogId("Commander Deck");
    const prefs = usePreferencesStore.getState();
    const restoreSelection = prefs.humanPoolSelection;
    act(() => {
      usePreferencesStore.setState({
        // The Commander deck was excluded while browsing Commander; switching
        // the setup to Standard hides it from the legal display universe, but
        // the per-deck override persists in the format-global curation.
        humanPoolSelection: setPoolDeckIncluded(emptyPoolSelection(), commanderId, false),
      });
    });
    try {
      render(
        <MyDecks
          mode="select"
          selectedFormat="Standard"
          activeDeckName={null}
          onSelectDeck={vi.fn()}
          randomSelectionMode="defer"
          aiCatalog={{
            candidates: [legalCandidate("Standard Deck", null)],
            allCandidates: [
              legalCandidate("Standard Deck", null),
              { ...legalCandidate("Commander Deck", null), knownFormat: "Commander" },
            ],
          }}
        />,
      );

      // Display stays legal-only: the Commander deck has no tree checkbox …
      await screen.findByText("Standard Deck");
      await userEvent.click(screen.getByRole("button", { name: /Your random pool/ }));
      await userEvent.click(screen.getByRole("button", { name: /Unfiled/ }));
      expect(screen.getByRole("checkbox", { name: "Standard Deck" })).toBeInTheDocument();
      expect(screen.queryByRole("checkbox", { name: "Commander Deck" })).not.toBeInTheDocument();

      // … but the folder toggle covers the raw universe: unselecting Unfiled
      // clears the hidden override instead of letting it linger invisibly.
      await userEvent.click(screen.getByRole("checkbox", { name: "Unfiled" }));
      const selection = usePreferencesStore.getState().humanPoolSelection;
      expect(selection.excludedGroups).toContain(UNFILED_POOL_GROUP);
      expect(selection.excludedDecks).not.toContain(commanderId);
    } finally {
      act(() => {
        usePreferencesStore.setState({ humanPoolSelection: restoreSelection });
      });
    }
  });

  it("moves an adopted feed mirror from its feed group into its folder on catalog refresh", async () => {
    saveDeck("Mirror Deck", { main: [{ name: "Island", count: 60 }], sideboard: [] });
    saveDeck("User C", { main: [{ name: "Plains", count: 60 }], sideboard: [] });
    const folder = createFolder(testSavedDeckTxn, "F");
    expect(folder).not.toBeNull();
    setDeckFolder(testSavedDeckTxn, "Mirror Deck", folder!.id);
    const folderGroup = folderPoolGroup(folder!.id);
    const prefs = usePreferencesStore.getState();
    const restoreSelection = prefs.humanPoolSelection;
    act(() => {
      usePreferencesStore.setState({
        // Feed group included, folder F excluded: the mirror's grouping
        // decides its eligibility.
        humanPoolSelection: { ...emptyPoolSelection(), excludedGroups: [folderGroup] },
      });
    });
    // Adopting removes the origin without renaming: same id and bracket,
    // only the source provenance changes.
    const feedOwned: AiDeckCandidate = {
      ...legalCandidate("Mirror Deck", null),
      source: { type: "saved", feedId: "mtggoldfish-standard" },
    };
    const adopted = legalCandidate("Mirror Deck", null);
    const deckC = legalCandidate("User C", null);
    const renderDecks = (mirror: AiDeckCandidate) => (
      <MyDecks
        mode="select"
        selectedFormat="Standard"
        activeDeckName={null}
        onSelectDeck={vi.fn()}
        randomSelectionMode="defer"
        aiCatalog={{ candidates: [mirror, deckC], allCandidates: [mirror, deckC] }}
      />
    );
    try {
      const { rerender } = render(renderDecks(feedOwned));

      // Feed-owned: the mirror sits in its feed group, included …
      await screen.findByText("Mirror Deck");
      await userEvent.click(screen.getByRole("button", { name: /Your random pool/ }));
      expect(screen.getByRole("checkbox", { name: "Standard Meta" })).toBeInTheDocument();
      await userEvent.click(screen.getByRole("button", { name: /Standard Meta/ }));
      expect(screen.getByRole("checkbox", { name: "Mirror Deck" })).toBeChecked();

      // … adopting it regroups the same id into excluded folder F.
      rerender(renderDecks(adopted));
      expect(screen.queryByRole("checkbox", { name: "Standard Meta" })).not.toBeInTheDocument();
      await userEvent.click(screen.getByRole("button", { name: /F 0 of 1/ }));
      expect(screen.getByRole("checkbox", { name: "Mirror Deck" })).not.toBeChecked();
      expect(screen.getByRole("button", { name: /Your random pool 1 of 2/ })).toBeInTheDocument();
    } finally {
      act(() => {
        usePreferencesStore.setState({ humanPoolSelection: restoreSelection });
      });
    }
  });

  it("clears a saved-duplicate precon's explicit include when the Precons group is unselected", async () => {
    saveDeck("[Pre-built] P", { main: [{ name: "Island", count: 99 }], sideboard: [] });
    saveDeck("User C", { main: [{ name: "Plains", count: 60 }], sideboard: [] });
    const preconP = preconCandidate("P", "P");
    const preconQ = preconCandidate("Q", "Q");
    const savedCopy = legalCandidate("[Pre-built] P", null);
    const deckC = legalCandidate("User C", null);
    const prefs = usePreferencesStore.getState();
    const restoreSelection = prefs.humanPoolSelection;
    act(() => {
      usePreferencesStore.setState({
        humanPoolSelection: setPoolDeckIncluded(emptyPoolSelection(), preconP.id, true),
      });
    });
    try {
      render(
        <MyDecks
          mode="select"
          selectedFormat="Commander"
          activeDeckName={null}
          onSelectDeck={vi.fn()}
          randomSelectionMode="defer"
          aiCatalog={{
            candidates: [preconP, preconQ, savedCopy, deckC],
            allCandidates: [preconP, preconQ, savedCopy, deckC],
          }}
        />,
      );

      await screen.findByText("User C");
      expect(screen.getByRole("button", { name: /Your random pool 4 of 4/ })).toBeInTheDocument();
      await userEvent.click(screen.getByRole("button", { name: /Your random pool/ }));
      // The catalog precon is listed even though its saved copy exists …
      await userEvent.click(screen.getByRole("button", { name: /Precons 2 of 2/ }));
      expect(screen.getByRole("checkbox", { name: "P" })).toBeInTheDocument();

      // … and unselecting the group clears its explicit include.
      await userEvent.click(screen.getByRole("checkbox", { name: "Precons" }));
      const selection = usePreferencesStore.getState().humanPoolSelection;
      expect(selection.excludedGroups).toContain(PRECON_POOL_GROUP);
      expect(selection.includedDecks).not.toContain(preconP.id);
      // P is no longer eligible; C keeps the pool non-empty so fallback
      // cannot explain the count.
      expect(screen.getByRole("checkbox", { name: "P" })).not.toBeChecked();
      expect(screen.getByRole("button", { name: /Your random pool 2 of 4/ })).toBeInTheDocument();
    } finally {
      act(() => {
        usePreferencesStore.setState({ humanPoolSelection: restoreSelection });
      });
    }
  });

  it("preserves saved cover printing identity and advances the installed art crop", async () => {
    const advanceFailedSource = vi.fn();
    useCardImage.mockReturnValue({
      src: "visual-pack://installed/deck-art",
      isLoading: false,
      advanceFailedSource,
    });
    saveDeck("Printed Deck", {
      main: [
        { name: "Island", count: 20 },
        {
          name: "Opt",
          count: 4,
          sourcePrinting: { setCode: "DAR", collectorNumber: "60" },
        },
      ],
      sideboard: [],
    });
    vi.mocked(evaluateDeckCompatibilityBatch).mockResolvedValue({
      "Printed Deck": {
        standard: { compatible: true, reasons: [] },
        commander: { compatible: false, reasons: [] },
        bo3_ready: false,
        unknown_cards: [],
        selected_format_compatible: true,
        selected_format_reasons: [],
        color_identity: ["U"],
        color_distribution: [],
      },
    });

    const { container } = render(
      <MyDecks
        mode="select"
        selectedFormat="Standard"
        activeDeckName={null}
        onSelectDeck={vi.fn()}
      />,
    );

    expect(await screen.findByText("Printed Deck")).toBeInTheDocument();
    expect(useCardImage).toHaveBeenCalledWith("Opt", {
      size: "art_crop",
      scryfallId: undefined,
      sourcePrinting: { setCode: "DAR", collectorNumber: "60" },
    });
    const image = container.querySelector('img[src="visual-pack://installed/deck-art"]');
    expect(image).not.toBeNull();
    fireEvent.error(image!);
    expect(advanceFailedSource).toHaveBeenCalledWith("visual-pack://installed/deck-art");
  });

  describe("a newer choice supersedes one still saving or checking compatibility", () => {
    beforeEach(async () => {
      installFifoWebLocks();
      await resetSavedDeckLibraryForTests();
    });
    afterEach(() => uninstallWebLocks());

    it("a precon whose save finishes after the user picks another deck does not replace that pick", async () => {
      saveDeck("Mine", { main: [{ name: "Island", count: 99 }], sideboard: [], format: "Commander", commander: ["Zimone, Mystery Unraveler"] } as ParsedDeck);
      vi.mocked(loadPreconDeckMap).mockResolvedValue(commanderPrecon());
      vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => compatibleBatch(decks));
      const onSelectDeck = vi.fn();

      render(<MyDecks mode="select" selectedFormat="Commander" activeDeckName={null} onSelectDeck={onSelectDeck} />);
      await screen.findByText("Secrets of Strixhaven (SOS)");
      await screen.findByText("Mine");

      let release!: () => void;
      const held = new Promise<void>((r) => { release = r; });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => { expect((await navigator.locks.query()).held).toHaveLength(1); });

      await userEvent.click(screen.getByText("Secrets of Strixhaven (SOS)"));
      await vi.waitFor(async () => { expect((await navigator.locks.query()).pending).toHaveLength(1); });
      await userEvent.click(screen.getByText("Mine"));

      release();
      await holder;
      await awaitSavedDeckLibraryIdle();

      expect(onSelectDeck.mock.calls).toEqual([["Mine"]]);
    });

    it("a random pick whose compatibility check finishes after the user picks a deck does not replace that pick", async () => {
      saveDeck("Mine", { main: [{ name: "Island", count: 60 }], sideboard: [] });
      saveDeck("Other", { main: [{ name: "Mountain", count: 60 }], sideboard: [] });
      let release!: (v: Record<string, ReturnType<typeof compatibleBatch>[string]>) => void;
      vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(
        () => new Promise((r) => { release = r; }),
      );
      const onSelectDeck = vi.fn();

      render(<MyDecks mode="select" selectedFormat="Standard" activeDeckName={null} onSelectDeck={onSelectDeck} />);
      await screen.findByText("Mine");

      await userEvent.click(screen.getByRole("button", { name: "Random Deck" }));
      await vi.waitFor(() => expect(vi.mocked(evaluateDeckCompatibilityBatch)).toHaveBeenCalled());
      await userEvent.click(screen.getByText("Mine"));

      release({});
      await waitFor(() => expect(screen.getByRole("button", { name: "Random Deck" })).toBeEnabled());

      expect(onSelectDeck.mock.calls).toEqual([["Mine"]]);
    });
  });

  describe("an import selected through the Preconstructed catalog modal", () => {
    const catalogDecks: DeckMap = {
      aggro: {
        code: "SET",
        name: "Aggro Deck",
        type: "Commander Deck",
        releaseDate: "2026-01-01",
        coveragePct: 100,
        mainBoard: [{ name: "Mountain", count: 40 }],
        sideBoard: [],
        commander: [{ name: "Krenko", count: 1 }],
      },
    };

    beforeEach(async () => {
      installFifoWebLocks();
      await resetSavedDeckLibraryForTests();
      vi.mocked(useDecks).mockReturnValue({ decks: catalogDecks, status: "success", missing: null });
      // A different deck from a different catalog: it keeps MyDecks' own legal-precon
      // listing (and hence the "Preconstructed" CTA) non-empty without also
      // rendering "Aggro Deck" outside the modal under test.
      vi.mocked(loadPreconDeckMap).mockResolvedValue(commanderPrecon());
      vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => compatibleBatch(decks));
    });
    afterEach(() => {
      uninstallWebLocks();
      vi.mocked(useDecks).mockReturnValue({ decks: null, status: "loading", missing: "loading" });
    });

    it("a precon imported after its modal was dismissed is listed but not selected", async () => {
      vi.stubGlobal("prompt", vi.fn(() => "Aggro Deck (SET)"));
      const onSelectDeck = vi.fn();

      render(<MyDecks mode="select" selectedFormat="Commander" activeDeckName={null} onSelectDeck={onSelectDeck} />);
      await screen.findByText("Secrets of Strixhaven (SOS)");
      await userEvent.click(screen.getByRole("button", { name: "Preconstructed" }));

      let release!: () => void;
      const held = new Promise<void>((r) => { release = r; });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => { expect((await navigator.locks.query()).held).toHaveLength(1); });

      await userEvent.click(screen.getByRole("button", { name: /^Aggro Deck/ }));
      await vi.waitFor(async () => { expect((await navigator.locks.query()).pending).toHaveLength(1); });

      await userEvent.keyboard("{Escape}");
      release();
      await holder;
      await awaitSavedDeckLibraryIdle();

      expect(onSelectDeck).not.toHaveBeenCalled();
      expect(await screen.findByText("Aggro Deck (SET)")).toBeInTheDocument();
    });

    it("a precon imported while its modal stays open is selected (paired positive)", async () => {
      vi.stubGlobal("prompt", vi.fn(() => "Aggro Deck (SET)"));
      const onSelectDeck = vi.fn();

      render(<MyDecks mode="select" selectedFormat="Commander" activeDeckName={null} onSelectDeck={onSelectDeck} />);
      await screen.findByText("Secrets of Strixhaven (SOS)");
      await userEvent.click(screen.getByRole("button", { name: "Preconstructed" }));

      let release!: () => void;
      const held = new Promise<void>((r) => { release = r; });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => { expect((await navigator.locks.query()).held).toHaveLength(1); });

      await userEvent.click(screen.getByRole("button", { name: /^Aggro Deck/ }));
      await vi.waitFor(async () => { expect((await navigator.locks.query()).pending).toHaveLength(1); });

      release();
      await holder;

      await vi.waitFor(() => expect(onSelectDeck).toHaveBeenCalledWith("Aggro Deck (SET)"));
    });

    it("an import selected while a random pick is pending is not replaced by that pick", async () => {
      // No `format`, matching "random selection prefers exact-format feed decks…" above:
      // an explicit format would resolve `knownFormat` synchronously and skip the batch call.
      saveDeck("Mine", { main: [{ name: "Island", count: 99 }], sideboard: [] });
      saveDeck("Other", { main: [{ name: "Mountain", count: 99 }], sideboard: [] });
      vi.stubGlobal("prompt", vi.fn(() => "Aggro Deck (SET)"));
      let releaseRandom!: (v: Record<string, ReturnType<typeof compatibleBatch>[string]>) => void;
      vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation((decks, opts) => {
        // The background coverage scan also passes `summaryOnly: true` but drives
        // its result through `onResult`/`onStatus`; the random pick's own call
        // awaits the returned promise directly with neither — that is the one to hold.
        if (opts?.summaryOnly && !opts.onResult && !opts.onStatus) {
          return new Promise((r) => { releaseRandom = r; });
        }
        return Promise.resolve(compatibleBatch(decks));
      });
      const onSelectDeck = vi.fn();

      render(<MyDecks mode="select" selectedFormat="Commander" activeDeckName={null} onSelectDeck={onSelectDeck} />);
      await screen.findByText("Mine");

      await userEvent.click(screen.getByRole("button", { name: "Random Deck" }));
      await vi.waitFor(() => expect(releaseRandom).toBeDefined());

      await userEvent.click(screen.getByRole("button", { name: "Preconstructed" }));
      await userEvent.click(screen.getByRole("button", { name: /^Aggro Deck/ }));
      await vi.waitFor(() => expect(onSelectDeck).toHaveBeenCalledWith("Aggro Deck (SET)"));

      releaseRandom({});
      await waitFor(() => expect(screen.getByRole("button", { name: "Random Deck" })).toBeEnabled());
      // The button re-enables (`finally` clears `isPickingRandomDeck`) before
      // `handleTileClick`'s own precon save settles the library lock; wait for
      // that too, or a stale `selectionRequest` bump race goes undetected.
      await awaitSavedDeckLibraryIdle();

      expect(onSelectDeck.mock.calls).toEqual([["Aggro Deck (SET)"]]);
    });
  });

  describe("MyDecks unmounts while a select-mode choice waits", () => {
    beforeEach(async () => {
      installFifoWebLocks();
      await resetSavedDeckLibraryForTests();
    });
    afterEach(() => uninstallWebLocks());

    it("a precon pick whose save finishes after MyDecks unmounts does not select", async () => {
      vi.mocked(loadPreconDeckMap).mockResolvedValue({
        secrets: {
          code: "SOS",
          name: "Secrets of Strixhaven",
          type: "Commander Deck",
          releaseDate: "2026-02-01",
          coveragePct: 100,
          mainBoard: [{ name: "Island", count: 99 }],
          sideBoard: [],
          commander: [{ name: "Zimone, Mystery Unraveler", count: 1 }],
        },
      });
      vi.mocked(evaluateDeckCompatibilityBatch).mockImplementation(async (decks) => compatibleBatch(decks));
      const onSelectDeck = vi.fn();

      const r = render(<MyDecks mode="select" selectedFormat="Commander" activeDeckName={null} onSelectDeck={onSelectDeck} />);
      await screen.findByText("Secrets of Strixhaven (SOS)");

      let release!: () => void;
      const held = new Promise<void>((res) => { release = res; });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => { expect((await navigator.locks.query()).held).toHaveLength(1); });

      await userEvent.click(screen.getByText("Secrets of Strixhaven (SOS)"));
      await vi.waitFor(async () => { expect((await navigator.locks.query()).pending).toHaveLength(1); });

      r.unmount();
      release();
      await holder;
      await awaitSavedDeckLibraryIdle();

      expect(onSelectDeck).not.toHaveBeenCalled();
    });
  });

  describe("a folder created for a deck does not undo a move made while it waits", () => {
    beforeEach(async () => {
      installFifoWebLocks();
      await resetSavedDeckLibraryForTests();
    });
    afterEach(() => uninstallWebLocks());

    it("New folder… on a deck that is then moved to another folder before the create completes keeps both", async () => {
      saveDeck("Mine", { main: [{ name: "Island", count: 60 }], sideboard: [] });
      const folderG = createFolder(testSavedDeckTxn, "G");
      expect(folderG).not.toBeNull();

      render(<MyDecks mode="manage" activeDeckName={null} />);
      await screen.findByText("Mine");

      let release!: () => void;
      const held = new Promise<void>((r) => { release = r; });
      const holder = withSavedDeckLibrary(() => held);
      await vi.waitFor(async () => { expect((await navigator.locks.query()).held).toHaveLength(1); });

      await userEvent.click(screen.getByRole("button", { name: "Deck options" }));
      await userEvent.click(await screen.findByRole("menuitem", { name: "New folder…" }));
      await userEvent.type(await screen.findByLabelText("Folder name:"), "F");
      await userEvent.click(screen.getByRole("button", { name: "Create" }));

      await userEvent.click(screen.getByRole("button", { name: "Deck options" }));
      await userEvent.click(await screen.findByRole("menuitemradio", { name: /^G/ }));

      await vi.waitFor(async () => { expect((await navigator.locks.query()).pending).toHaveLength(2); });
      release();
      await holder;
      await awaitSavedDeckLibraryIdle();

      await vi.waitFor(() => {
        expect(listFolders().map((f) => f.name)).toContain("F");
        expect(getDeckMeta("Mine")?.folderId).toBe(folderG!.id);
      });
    });

    it("New folder… moves the deck into the new folder", async () => {
      saveDeck("Mine", { main: [{ name: "Island", count: 60 }], sideboard: [] });

      render(<MyDecks mode="manage" activeDeckName={null} />);
      await screen.findByText("Mine");

      await userEvent.click(screen.getByRole("button", { name: "Deck options" }));
      await userEvent.click(await screen.findByRole("menuitem", { name: "New folder…" }));
      await userEvent.type(await screen.findByLabelText("Folder name:"), "F");
      await userEvent.click(screen.getByRole("button", { name: "Create" }));

      await waitFor(() => {
        const folder = listFolders().find((f) => f.name === "F");
        expect(folder).toBeDefined();
        expect(getDeckMeta("Mine")?.folderId).toBe(folder!.id);
      });
    });
  });
});
