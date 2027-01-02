import { beforeEach, describe, expect, it, vi, afterEach } from "vitest";
import { useEffect, useState } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import { DeckBuilder } from "../DeckBuilder";
import type { CardSearchFilters } from "../CardSearch";
import { deckEntryKey, type ParsedDeck } from "../../../services/deckParser";
import type { GameFormat, ManaColor } from "../../../adapter/types";
import type { ScryfallCard } from "../../../services/scryfall";
import type { DeckCompatibilityResult } from "../../../services/deckCompatibility";
import { STORAGE_KEY_PREFIX } from "../../../constants/storage";
import {
  installFifoWebLocks,
  resetSavedDeckLibraryForTests,
  uninstallWebLocks,
} from "../../../test/helpers/webLocks";

const { cardImageMock } = vi.hoisted(() => ({ cardImageMock: vi.fn() }));
vi.mock("../../../hooks/useCardImage", () => ({ useCardImage: cardImageMock }));

const { staleCalls } = vi.hoisted(() => ({ staleCalls: [] as [string | undefined, string][] }));
vi.mock("../searchFilters", async (original) => {
  const actual = await original<typeof import("../searchFilters")>();
  return {
    ...actual,
    isStaleResultScope: (renderedScope: string | undefined, currentScope: string) => {
      staleCalls.push([renderedScope, currentScope]);
      return actual.isStaleResultScope(renderedScope, currentScope);
    },
  };
});

vi.mock("../../../hooks/useIsMobile", () => ({
  useIsMobile: vi.fn(() => false),
}));

const { cardDataCacheMock, cacheCardsMock } = vi.hoisted(() => ({
  cardDataCacheMock: new Map(),
  cacheCardsMock: vi.fn(),
}));
vi.mock("../../../hooks/useDeckCardData", () => ({
  useDeckCardData: () => ({ cardDataCache: cardDataCacheMock, cacheCards: cacheCardsMock }),
}));

vi.mock("../../../hooks/useDecks", () => ({
  loadPreconDeckMap: vi.fn(async () => ({})),
}));

vi.mock("../../../services/commanderResolution", () => ({
  resolveCommander: vi.fn(async (deck: ParsedDeck) => deck),
}));

vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ canonicalCardNames: vi.fn(async (names: string[]) => names) }),
}));

const { engineMocks } = vi.hoisted(() => ({
  engineMocks: {
    searchCards: vi.fn(),
    commanderCandidates: vi.fn(),
    commanderPartnerCandidates: vi.fn(),
    companionCandidates: vi.fn(),
    isCardCommanderEligibleForFormat: vi.fn(),
    signatureSpellSelectionPolicy: vi.fn(),
    maxDeckCopies: vi.fn(),
    sideboardPolicyForFormat: vi.fn(),
    evaluateDeckLegality: vi.fn(),
    getCardLegality: vi.fn(),
    loadCardDatabase: vi.fn(),
  },
}));

vi.mock("../../../services/engineRuntime", async (original) => {
  const actual = await original<typeof import("../../../services/engineRuntime")>();
  return {
    ...actual,
    searchCards: (...args: unknown[]) => (engineMocks.searchCards as (...a: unknown[]) => unknown)(...args),
    commanderCandidates: (...args: unknown[]) =>
      (engineMocks.commanderCandidates as (...a: unknown[]) => unknown)(...args),
    commanderPartnerCandidates: (...args: unknown[]) =>
      (engineMocks.commanderPartnerCandidates as (...a: unknown[]) => unknown)(...args),
    companionCandidates: (...args: unknown[]) =>
      (engineMocks.companionCandidates as (...a: unknown[]) => unknown)(...args),
    isCardCommanderEligibleForFormat: (...args: unknown[]) =>
      (engineMocks.isCardCommanderEligibleForFormat as (...a: unknown[]) => unknown)(...args),
    signatureSpellSelectionPolicy: (...args: unknown[]) =>
      (engineMocks.signatureSpellSelectionPolicy as (...a: unknown[]) => unknown)(...args),
    maxDeckCopies: (...args: unknown[]) =>
      (engineMocks.maxDeckCopies as (...a: unknown[]) => unknown)(...args),
    sideboardPolicyForFormat: (...args: unknown[]) =>
      (engineMocks.sideboardPolicyForFormat as (...a: unknown[]) => unknown)(...args),
    evaluateDeckLegality: (...args: unknown[]) =>
      (engineMocks.evaluateDeckLegality as (...a: unknown[]) => unknown)(...args),
    getCardLegality: (...args: unknown[]) =>
      (engineMocks.getCardLegality as (...a: unknown[]) => unknown)(...args),
    loadCardDatabase: (...args: unknown[]) =>
      (engineMocks.loadCardDatabase as (...a: unknown[]) => unknown)(...args),
  };
});

const { compatMock } = vi.hoisted(() => ({ compatMock: vi.fn() }));
vi.mock("../../../services/deckCompatibility", () => ({
  evaluateDeckCompatibility: (...args: unknown[]) =>
    (compatMock as (...a: unknown[]) => unknown)(...args),
}));

vi.mock("../DeckStack", () => ({
  DeckStack: () => <div>Deck Stack</div>,
}));

vi.mock("../DeckList", () => ({
  DeckList: ({ deck, commanders = [] }: { deck: ParsedDeck; commanders?: string[] }) => (
    <div aria-label="List surface">
      <div>Deck List</div>
      {commanders.map((name, index) => (
        <div key={index}>{name}</div>
      ))}
      {deck.main.map((entry) => (
        <div key={deckEntryKey(entry)}>
          {entry.count} {entry.name}
        </div>
      ))}
    </div>
  ),
}));

vi.mock("../ManaCurve", () => ({
  ManaCurve: () => <div>Mana Curve</div>,
}));

vi.mock("../FormatFilter", () => ({
  FormatFilter: () => <div>Format Filter</div>,
}));

vi.mock("../CommanderPanel", () => ({
  CommanderPanel: () => <div>Commander Panel</div>,
}));

vi.mock("../SupplementaryDeckEditor", () => ({
  SupplementaryDeckEditor: () => <div>Supplementary</div>,
}));

const { navigateMock } = vi.hoisted(() => ({ navigateMock: vi.fn() }));
vi.mock("react-router", () => ({
  useNavigate: () => navigateMock,
}));

function scryfallCard(name: string, colorIdentity: ManaColor[]): ScryfallCard {
  return {
    id: `id-${name}`,
    oracle_id: `oracle-${name}`,
    name,
    mana_cost: "",
    cmc: 1,
    type_line: "Creature",
    color_identity: colorIdentity,
    legalities: { commander: "legal" },
  };
}

const REGAL_FORCE = scryfallCard("Regal Force", ["Green"]);
const BRAINSTORM = scryfallCard("Brainstorm", ["Blue"]);

function spentChoiceAnswer(identity: ManaColor[]): DeckCompatibilityResult {
  return {
    standard: { compatible: true, reasons: [] },
    commander: { compatible: true, reasons: [] },
    bo3_ready: true,
    unknown_cards: [],
    selected_format_reasons: [],
    color_identity: [],
    commander_color_identity: identity,
    commander_has_open_color_choice: false,
    commander_search_wildcards: 0,
    // A spent Piper choice: the identity was fixed by the starting deck, so
    // the old scope must not survive a deck change.
    commander_has_pregame_color_choice: true,
    color_distribution: [],
  } as unknown as DeckCompatibilityResult;
}

function fixedNoChoiceAnswer(identity: ManaColor[]): DeckCompatibilityResult {
  return {
    ...spentChoiceAnswer(identity),
    // Krenko fixes red by himself: no choice exists, the identity is stable.
    commander_has_pregame_color_choice: false,
  } as unknown as DeckCompatibilityResult;
}

const setFiltersRef: { current: null | ((updater: (filters: CardSearchFilters) => CardSearchFilters) => void) } = {
  current: null,
};
const setFormatRef: { current: null | ((format: GameFormat) => void) } = {
  current: null,
};

function Harness({
  initialDeckName,
  initialFilters,
  initialFormat = "Commander",
}: {
  initialDeckName: string;
  initialFilters: CardSearchFilters;
  initialFormat?: GameFormat;
}) {
  const [filters, setFilters] = useState(initialFilters);
  const [format, setFormat] = useState<GameFormat>(initialFormat);
  useEffect(() => {
    setFiltersRef.current = (updater) => setFilters((prev) => updater(prev));
    setFormatRef.current = (next) => setFormat(next);
  }, []);
  return (
    <DeckBuilder
      format={format}
      onFormatChange={(next) => setFormat(next)}
      initialDeckName={initialDeckName}
      searchFilters={filters}
      onSearchFiltersChange={setFilters}
      onResetSearch={() =>
        setFilters({ text: "", colors: [], type: "", sets: [], browseFormat: "Commander" })
      }
    />
  );
}

function seedDeck(
  name: string,
  main: { name: string; count: number }[],
  commander: string[],
  format: GameFormat = "Commander",
) {
  localStorage.setItem(
    STORAGE_KEY_PREFIX + name,
    JSON.stringify({ main, sideboard: [], format, commander }),
  );
}

// The hidden CardSearch owner renders the same status strings inside an
// aria-hidden container. Header assertions must only see the visible copy.
async function findVisibleText(
  text: string | RegExp,
  waitOptions?: { timeout?: number },
) {
  const matches = await screen.findAllByText(text, undefined, waitOptions);
  const visible = matches.filter((el) => !el.closest('[aria-hidden="true"]'));
  expect(visible).toHaveLength(1);
  return visible[0];
}

function queryVisibleText(text: string | RegExp) {
  return screen
    .queryAllByText(text)
    .filter((el) => !el.closest('[aria-hidden="true"]'));
}

function mainNames(request: unknown): string[] {
  return (((request as { main?: { name?: string }[] }).main ?? []).map((entry) => entry?.name ?? ""));
}

describe("DeckBuilder scope transitions", () => {
  beforeEach(async () => {
    installFifoWebLocks();
    await resetSavedDeckLibraryForTests();
    cardImageMock.mockReturnValue({ src: null, isLoading: false, advanceFailedSource: vi.fn() });
    engineMocks.commanderCandidates.mockImplementation(
      async (request: { main_deck: string[]; commander: string[] }) =>
        [...new Set(request.main_deck)].filter((name) => !request.commander.includes(name)),
    );
    engineMocks.commanderPartnerCandidates.mockResolvedValue([]);
    engineMocks.companionCandidates.mockResolvedValue([]);
    engineMocks.isCardCommanderEligibleForFormat.mockResolvedValue(true);
    engineMocks.signatureSpellSelectionPolicy.mockResolvedValue({ type: "None" });
    engineMocks.maxDeckCopies.mockResolvedValue({ type: "UpTo", data: 4 });
    engineMocks.sideboardPolicyForFormat.mockResolvedValue({ type: "Forbidden" });
    engineMocks.evaluateDeckLegality.mockResolvedValue({ legal: true, reasons: [] });
    engineMocks.getCardLegality.mockResolvedValue({ legal: true, status: "legal" });
    engineMocks.loadCardDatabase.mockResolvedValue(undefined);
  });

  afterEach(() => {
    cleanup();
    uninstallWebLocks();
    localStorage.clear();
    vi.clearAllMocks();
    setFiltersRef.current = null;
    setFormatRef.current = null;
    staleCalls.length = 0;
  });

  it("a spent Piper scope cannot add after loading a new deck", async () => {
    // F1: Piper Green shows Regal Force (green scope). Loading Piper Red must
    // not leave that tile addable: the new deck fixes red, and the old batch
    // reports the green scope while Legal already moved on.
    const user = userEvent.setup();
    seedDeck(
      "Piper Green",
      [
        { name: "Forest", count: 10 },
        { name: "The Prismatic Piper", count: 1 },
      ],
      ["The Prismatic Piper"],
    );
    seedDeck(
      "Piper Red",
      [
        { name: "Mountain", count: 10 },
        { name: "The Prismatic Piper", count: 1 },
      ],
      ["The Prismatic Piper"],
    );
    compatMock.mockImplementation(async (request: unknown) =>
      mainNames(request).includes("Mountain")
        ? spentChoiceAnswer(["Red"])
        : spentChoiceAnswer(["Green"]),
    );
    engineMocks.searchCards.mockImplementation(async (query: {
      colorIdentityWithin?: ManaColor[];
    }) => {
      const within = query.colorIdentityWithin ?? [];
      return within.includes("Green") && !within.includes("Red")
        ? { cards: [REGAL_FORCE], total: 1 }
        : { cards: [], total: 0 };
    });

    render(
      <Harness
        initialDeckName="Piper Green"
        initialFilters={{ text: "regal", colors: [], type: "", sets: [], browseFormat: "Commander" }}
      />,
    );
    // Compat debounce (300ms) + search debounce (300ms) on top of the
    // initial load: allow headroom for slow CI.
    await screen.findByRole("button", { name: /Regal Force/ }, { timeout: 8000 });

    // Hold the post-load compatibility answer so the stale tile is still
    // mounted when clicked — exactly the window the scope stamp must cover.
    let resolveCompat!: (value: DeckCompatibilityResult) => void;
    compatMock.mockImplementationOnce(
      () =>
        new Promise<DeckCompatibilityResult>((resolve) => {
          resolveCompat = resolve;
        }),
    );
    await user.click(screen.getByRole("button", { name: "Load deck..." }));
    await user.click(screen.getByRole("option", { name: "Piper Red" }));
    await screen.findByDisplayValue("Piper Red", undefined, { timeout: 8000 });

    // The green tile is stale (Legal already moved to the pending scope):
    // clicking it must not add Regal Force.
    fireEvent.click(screen.getByRole("button", { name: /Regal Force/ }));

    // The post-load evaluation fires after the debounce — wait for it to
    // take the held response before resolving.
    await waitFor(() => {
      const sawMountainEval = compatMock.mock.calls.some(([request]) =>
        mainNames(request).includes("Mountain"),
      );
      expect(sawMountainEval).toBe(true);
    });
    act(() => {
      resolveCompat(spentChoiceAnswer(["Red"]));
    });
    await waitFor(() => {
      expect(engineMocks.searchCards).toHaveBeenCalledWith(
        expect.objectContaining({ colorIdentityWithin: ["Red"] }),
      );
    });
    // The red replacement batch is empty: the tile is gone.
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: /Regal Force/ })).toBeNull();
    });

    // Back to the deck: Mountains, and no Regal Force was added.
    act(() => {
      setFiltersRef.current!(() => ({ text: "", colors: [], type: "", sets: [], browseFormat: "Commander" }));
    });
    const listSurface = await screen.findByLabelText("List surface");
    await waitFor(() => {
      expect(within(listSurface).getByText("10 Mountain")).toBeInTheDocument();
    });
    expect(within(listSurface).queryByText(/Regal Force/)).toBeNull();
  });

  it("an All-cards tile cannot add after switching to Legal", async () => {
    // F2: Brainstorm is shown under All cards. Switching to Legal (Krenko:
    // fixed red, no choice) while the Legal replacement is still hanging must
    // not leave that tile addable.
    seedDeck("Krenko Deck", [{ name: "Mountain", count: 1 }], ["Krenko, Mob Boss"]);
    compatMock.mockResolvedValue(fixedNoChoiceAnswer(["Red"]));
    engineMocks.searchCards.mockImplementation(async (query: { legalFormat?: string }) =>
      query.legalFormat === undefined ? { cards: [BRAINSTORM], total: 1 } : { cards: [], total: 0 },
    );

    render(
      <Harness
        initialDeckName="Krenko Deck"
        initialFilters={{ text: "brain", colors: [], type: "", sets: [], browseFormat: "all" }}
      />,
    );
    const tile = await screen.findByRole("button", { name: /Brainstorm/ }, { timeout: 8000 });

    // Control: under the still-current All scope the tile adds.
    fireEvent.click(tile);

    // Hold the Legal replacement, then switch while it hangs.
    let resolveLegal!: (value: { cards: ScryfallCard[]; total: number }) => void;
    engineMocks.searchCards.mockImplementationOnce(
      () =>
        new Promise<{ cards: ScryfallCard[]; total: number }>((resolve) => {
          resolveLegal = resolve;
        }),
    );
    act(() => {
      setFiltersRef.current!((prev) => ({ ...prev, browseFormat: "Commander" as GameFormat }));
    });

    // The All tile is stale (Legal already moved on): it must not add.
    fireEvent.click(screen.getByRole("button", { name: /Brainstorm/ }));

    // The Legal replacement fires after the debounce: wait for it to take
    // the held response before resolving.
    await waitFor(() => {
      expect(engineMocks.searchCards).toHaveBeenCalledWith(
        expect.objectContaining({ legalFormat: "commander" }),
      );
    });
    act(() => {
      resolveLegal({ cards: [], total: 0 });
    });
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: /Brainstorm/ })).toBeNull();
    });

    // Back to the deck: exactly the one control copy, not two.
    act(() => {
      setFiltersRef.current!(() => ({ text: "", colors: [], type: "", sets: [], browseFormat: "all" }));
    });
    const listSurface = await screen.findByLabelText("List surface");
    await waitFor(() => {
      expect(within(listSurface).getByText("1 Brainstorm")).toBeInTheDocument();
    });
    expect(within(listSurface).queryByText("2 Brainstorm")).toBeNull();
  });

  it("a pinned format-only tile cannot add after loading another deck in Legal", async () => {
    // Review round-4 F1: pinned Commander browsing under an active Modern
    // deck stamps Commander|Modern||ready. Loading a Commander Mountains deck
    // with the replacement compat held moves Legal to pending
    // Commander|Commander, so
    // the exiting format-only Regal Force tile must not add — even though
    // both stamps share the Commander browse segment. The control click
    // first proves the same tile adds in its original format-only scope.
    const user = userEvent.setup();
    seedDeck(
      "Piper Green",
      [
        { name: "Forest", count: 99 },
        { name: "The Prismatic Piper", count: 1 },
      ],
      ["The Prismatic Piper"],
    );
    seedDeck(
      "Piper Red",
      [
        { name: "Mountain", count: 99 },
        { name: "The Prismatic Piper", count: 1 },
      ],
      ["The Prismatic Piper"],
    );
    // Hold compatibility from here on: the format switch, the control add,
    // and the deck load must all leave the last resolved answer (green,
    // Commander) in place, so the post-load scope is genuinely stale.
    // Only the load's evaluation is resolved at the end; the earlier held
    // requests are superseded and left pending.
    const heldCompatResolvers: ((value: DeckCompatibilityResult) => void)[] = [];
    let holdCompat = false;
    compatMock.mockImplementation(async (request: unknown) => {
      if (holdCompat) {
        return new Promise<DeckCompatibilityResult>((resolve) => {
          heldCompatResolvers.push(resolve);
        });
      }
      return mainNames(request).includes("Mountain")
        ? spentChoiceAnswer(["Red"])
        : spentChoiceAnswer(["Green"]);
    });
    engineMocks.searchCards.mockImplementation(async (query: {
      colorIdentityWithin?: ManaColor[];
    }) => {
      const within = query.colorIdentityWithin ?? [];
      return within.includes("Red")
        ? { cards: [], total: 0 }
        : { cards: [REGAL_FORCE], total: 1 };
    });

    render(
      <Harness
        initialDeckName="Piper Green"
        initialFilters={{ text: "regal", colors: [], type: "", sets: [], browseFormat: "Commander" }}
      />,
    );
    await screen.findByRole("button", { name: /Regal Force/ }, { timeout: 8000 });

    // Pin Commander browsing, then switch the active deck to Modern: the
    // format-only search still returns Regal Force under a new stamp.
    holdCompat = true;
    const searchesBeforeSwitch = engineMocks.searchCards.mock.calls.length;
    act(() => {
      setFormatRef.current!("Modern");
    });
    // Wait for the format-only replacement batch (no identity filter), then
    // for the old Legal tile's exit to finish so exactly the new tile
    // remains — the click below must hit the new scope's tile.
    await waitFor(() => {
      const fresh = engineMocks.searchCards.mock.calls.slice(searchesBeforeSwitch);
      expect(
        fresh.some(
          ([query]) =>
            (query as { legalFormat?: string }).legalFormat === "commander" &&
            (query as { colorIdentityWithin?: ManaColor[] }).colorIdentityWithin === undefined,
        ),
      ).toBe(true);
    });
    await waitFor(
      () => {
        expect(screen.getAllByRole("button", { name: /Regal Force/ })).toHaveLength(1);
      },
      { timeout: 5000 },
    );

    // Control: in its original format-only scope the tile adds.
    fireEvent.click(screen.getByRole("button", { name: /Regal Force/ }));
    act(() => {
      setFiltersRef.current!(() => ({ text: "", colors: [], type: "", sets: [], browseFormat: "Commander" }));
    });
    const listAfterControl = await screen.findByLabelText("List surface");
    await waitFor(() => {
      expect(within(listAfterControl).getByText("1 Regal Force")).toBeInTheDocument();
    });

    // Back to the pinned format-only search for the stale-click phase.
    act(() => {
      setFiltersRef.current!(() => ({ text: "regal", colors: [], type: "", sets: [], browseFormat: "Commander" }));
    });
    await screen.findByRole("button", { name: /Regal Force/ }, { timeout: 8000 });

    // Load the Mountains deck. The control click dirtied the deck, so
    // discard through the unsaved dialog; the load flips the active format
    // back to Commander while the replacement compat stays held.
    await user.click(screen.getByRole("button", { name: "Load deck..." }));
    await user.click(screen.getByRole("option", { name: "Piper Red" }));
    await user.click(await screen.findByRole("button", { name: "Discard" }));
    await screen.findByDisplayValue("Piper Red", undefined, { timeout: 8000 });

    // The exiting format-only tile (ready Commander|Modern) no longer
    // matches Legal under the new deck (pending Commander|Commander): the
    // guard must see exactly that mismatch and refuse the add.
    staleCalls.length = 0;
    fireEvent.click(screen.getByRole("button", { name: /Regal Force/ }));
    expect(staleCalls.at(-1)).toEqual([
      "Commander|Modern|||ready",
      "Commander|Commander|||pending",
    ]);

    // The post-load evaluation fires after the debounce — wait for it to
    // take the held response before resolving with the red scope.
    await waitFor(() => {
      const sawMountainEval = compatMock.mock.calls.some(([request]) =>
        mainNames(request).includes("Mountain"),
      );
      expect(sawMountainEval).toBe(true);
    });
    act(() => {
      heldCompatResolvers.at(-1)!(spentChoiceAnswer(["Red"]));
    });
    await waitFor(() => {
      expect(engineMocks.searchCards).toHaveBeenCalledWith(
        expect.objectContaining({ colorIdentityWithin: ["Red"] }),
      );
    });
    await waitFor(() => {
      expect(screen.queryByRole("button", { name: /Regal Force/ })).toBeNull();
    });

    // Back to the deck: Mountains, and no Regal Force was added.
    act(() => {
      setFiltersRef.current!(() => ({ text: "", colors: [], type: "", sets: [], browseFormat: "Commander" }));
    });
    const listSurface = await screen.findByLabelText("List surface");
    await waitFor(() => {
      expect(within(listSurface).getByText("99 Mountain")).toBeInTheDocument();
    });
    expect(within(listSurface).queryByText(/Regal Force/)).toBeNull();
  });

  it("the results header distinguishes checking, failed, and empty with the panel closed", async () => {
    // F2 (round-5): the filter panel is closed, so CardSearch's own states
    // are invisible — the visible results header must surface them.
    seedDeck("Krenko Deck", [{ name: "Mountain", count: 1 }], ["Krenko, Mob Boss"]);
    engineMocks.searchCards.mockImplementation(async () => ({ cards: [], total: 0 }));
    // Hold the initial compatibility evaluation: identity stays pending.
    let resolveCompat!: (value: DeckCompatibilityResult) => void;
    compatMock.mockImplementationOnce(
      () =>
        new Promise<DeckCompatibilityResult>((resolve) => {
          resolveCompat = resolve;
        }),
    );
    render(
      <Harness
        initialDeckName="Krenko Deck"
        initialFilters={{ text: "bolt", colors: [], type: "", sets: [], browseFormat: "Commander" }}
      />,
    );

    // Pending: the header checks instead of reporting a zero count.
    await findVisibleText("Searching...");
    expect(queryVisibleText("0 results")).toHaveLength(0);

    // The compatibility evaluation fires after its debounce: wait for it to
    // take the held response before resolving.
    await waitFor(() => {
      expect(compatMock).toHaveBeenCalled();
    });
    // Resolved with a fixed red identity and an empty batch: zero count.
    act(() => {
      resolveCompat(fixedNoChoiceAnswer(["Red"]));
    });
    await findVisibleText("0 results");
    expect(queryVisibleText("Searching...")).toHaveLength(0);
  }, 30000);

  it("the results header surfaces a failed compatibility check with the panel closed", async () => {
    seedDeck("Krenko Deck", [{ name: "Mountain", count: 1 }], ["Krenko, Mob Boss"]);
    engineMocks.searchCards.mockImplementation(async () => ({ cards: [], total: 0 }));
    compatMock.mockRejectedValue(new Error("card database unavailable"));
    render(
      <Harness
        initialDeckName="Krenko Deck"
        initialFilters={{ text: "bolt", colors: [], type: "", sets: [], browseFormat: "Commander" }}
      />,
    );

    // Failed after bounded retries: the header reports the failure, not a
    // zero count. Retries take ~3.5s alone but slower under a full-file run,
    // so allow headroom for slow CI.
    await findVisibleText("Search failed", { timeout: 25000 });
    expect(queryVisibleText("0 results")).toHaveLength(0);
  }, 30000);

  it("a pinned restricted result stays actionable without a client predicate", async () => {
    // F3: pin Vintage browsing under an active Modern deck. The engine
    // admits restricted Brainstorm; the tile must add (engine membership is
    // authoritative) while the badge keeps showing Restricted as display.
    const restrictedBrainstorm: ScryfallCard = {
      ...BRAINSTORM,
      legalities: { vintage: "restricted" },
    };
    seedDeck("Modern Deck", [{ name: "Mountain", count: 1 }], [], "Modern");
    compatMock.mockResolvedValue(fixedNoChoiceAnswer([]));
    engineMocks.searchCards.mockImplementation(async (query: { legalFormat?: string }) =>
      query.legalFormat === "vintage" ? { cards: [restrictedBrainstorm], total: 1 } : { cards: [], total: 0 },
    );
    render(
      <Harness
        initialDeckName="Modern Deck"
        initialFormat="Modern"
        initialFilters={{ text: "brain", colors: [], type: "", sets: [], browseFormat: "Vintage" }}
      />,
    );

    const tile = await screen.findByRole("button", { name: /Brainstorm/ }, { timeout: 8000 });
    expect(tile).not.toBeDisabled();
    expect(screen.getByText("Restricted")).toBeInTheDocument();

    fireEvent.click(tile);
    act(() => {
      setFiltersRef.current!(() => ({ text: "", colors: [], type: "", sets: [], browseFormat: "all" }));
    });
    const listSurface = await screen.findByLabelText("List surface");
    await waitFor(() => {
      expect(within(listSurface).getByText("1 Brainstorm")).toBeInTheDocument();
    });
  });

  it("a ready colorless result cannot add while Legal is pending after loading another deck in the same format", async () => {
    // F1 (round-6): both decks are Commander — the format never changes — so
    // the refusal must come from the readiness transition (ready → pending),
    // not from a deck-format segment. Karn fixes colorless with no remaining
    // choice, so the pre-load batch stamps Commander|Commander||0|ready and
    // the post-load pending scope stamps Commander|Commander||0|pending:
    // every segment matches except readiness.
    const user = userEvent.setup();
    const SOL_RING = scryfallCard("Sol Ring", []);
    seedDeck("Karn Deck", [{ name: "Wastes", count: 60 }], ["Karn, Silver Golem"]);
    seedDeck("Piper Mountains", [{ name: "Mountain", count: 99 }], ["The Prismatic Piper"]);
    compatMock.mockResolvedValue(fixedNoChoiceAnswer([]));
    engineMocks.searchCards.mockImplementation(async () => ({ cards: [SOL_RING], total: 1 }));

    render(
      <Harness
        initialDeckName="Karn Deck"
        initialFilters={{ text: "sol", colors: [], type: "", sets: [], browseFormat: "Commander" }}
      />,
    );
    await screen.findByRole("button", { name: /Sol Ring/ }, { timeout: 8000 });

    // Control: the ready tile adds in its original scope.
    fireEvent.click(screen.getByRole("button", { name: /Sol Ring/ }));
    act(() => {
      setFiltersRef.current!(() => ({ text: "", colors: [], type: "", sets: [], browseFormat: "Commander" }));
    });
    const listAfterControl = await screen.findByLabelText("List surface");
    await waitFor(() => {
      expect(within(listAfterControl).getByText("1 Sol Ring")).toBeInTheDocument();
    });

    // Hold compatibility from here on; the load's evaluation stays pending.
    const heldCompatResolvers: ((value: DeckCompatibilityResult) => void)[] = [];
    let holdCompat = false;
    compatMock.mockImplementation(async () => {
      if (holdCompat) {
        return new Promise<DeckCompatibilityResult>((resolve) => {
          heldCompatResolvers.push(resolve);
        });
      }
      return fixedNoChoiceAnswer([]);
    });
    holdCompat = true;

    // Back to the search, then load the Piper deck (Discard the dirty deck).
    act(() => {
      setFiltersRef.current!(() => ({ text: "sol", colors: [], type: "", sets: [], browseFormat: "Commander" }));
    });
    await screen.findByRole("button", { name: /Sol Ring/ }, { timeout: 8000 });
    await user.click(screen.getByRole("button", { name: "Load deck..." }));
    await user.click(screen.getByRole("option", { name: "Piper Mountains" }));
    await user.click(await screen.findByRole("button", { name: "Discard" }));
    await screen.findByDisplayValue("Piper Mountains", undefined, { timeout: 8000 });

    // The exiting ready tile no longer matches Legal under the pending Piper
    // scope: the guard must see exactly that readiness mismatch and refuse.
    staleCalls.length = 0;
    fireEvent.click(screen.getByRole("button", { name: /Sol Ring/ }));
    expect(staleCalls.at(-1)).toEqual([
      "Commander|Commander||0|ready",
      "Commander|Commander||0|pending",
    ]);

    // The post-load evaluation fires after the debounce — wait for it to take
    // the held response before resolving with the spent red scope.
    await waitFor(() => {
      const sawMountainEval = compatMock.mock.calls.some(([request]) =>
        mainNames(request).includes("Mountain"),
      );
      expect(sawMountainEval).toBe(true);
    });
    act(() => {
      heldCompatResolvers.at(-1)!(spentChoiceAnswer(["Red"]));
    });
    await waitFor(() => {
      expect(engineMocks.searchCards).toHaveBeenCalledWith(
        expect.objectContaining({ colorIdentityWithin: ["Red"] }),
      );
    });

    // Back to the deck: the loaded Mountains list never received Sol Ring —
    // the control copy lived in the discarded Karn deck, and the stale click
    // added nothing.
    act(() => {
      setFiltersRef.current!(() => ({ text: "", colors: [], type: "", sets: [], browseFormat: "Commander" }));
    });
    const listSurface = await screen.findByLabelText("List surface");
    await waitFor(() => {
      expect(within(listSurface).getByText("99 Mountain")).toBeInTheDocument();
    });
    expect(within(listSurface).queryByText(/Sol Ring/)).toBeNull();
  }, 30000);

  it("the results header shows search progress until the empty batch lands with the panel closed", async () => {
    // F2 (round-6): resolving compatibility is not enough — the fresh query
    // is still debounced/in flight after the scope change clears the old
    // results. The header must not report "0 results" until the empty batch
    // for the live scope arrives. Compat-failure coverage stays in the
    // neighboring test.
    seedDeck("Krenko Deck", [{ name: "Mountain", count: 1 }], ["Krenko, Mob Boss"]);
    // Hold the real query: the first searchCards call stays pending until
    // released; any later call resolves empty at once.
    let resolveQuery!: (value: { cards: ScryfallCard[]; total: number }) => void;
    engineMocks.searchCards
      .mockImplementationOnce(
        () =>
          new Promise<{ cards: ScryfallCard[]; total: number }>((resolve) => {
            resolveQuery = resolve;
          }),
      )
      .mockImplementation(async () => ({ cards: [], total: 0 }));
    compatMock.mockResolvedValue(fixedNoChoiceAnswer(["Red"]));
    render(
      <Harness
        initialDeckName="Krenko Deck"
        initialFilters={{ text: "zzz-no-match", colors: [], type: "", sets: [], browseFormat: "Commander" }}
      />,
    );

    // Compatibility resolves quickly but the query stays held: the header
    // checks instead of reporting a zero count.
    await waitFor(
      () => {
        expect(engineMocks.searchCards).toHaveBeenCalled();
      },
      { timeout: 10000 },
    );
    await findVisibleText("Searching...");
    expect(queryVisibleText("0 results")).toHaveLength(0);

    // Releasing the empty batch flips the header to the zero count.
    act(() => {
      resolveQuery({ cards: [], total: 0 });
    });
    await findVisibleText("0 results", { timeout: 8000 });
    expect(queryVisibleText("Searching...")).toHaveLength(0);
  }, 30000);

  it("the results header shows progress for a same-scope follow-up query with the panel closed", async () => {
    // F1 (round-7): with compatibility ready and an empty result settled,
    // changing only the search text keeps the scope (text is not a scope
    // segment), so the stored stamp still matches the live key — but a
    // second query is pending. The header must show progress until it
    // resolves. The panel closes mid-query, so the hidden owner picks up
    // the request.
    const user = userEvent.setup();
    seedDeck("Krenko Deck", [{ name: "Mountain", count: 1 }], ["Krenko, Mob Boss"]);
    // Only the new-text query stays pending; every other query resolves
    // empty at once. The visible owner fires the first new-text query and the
    // hidden owner (mounted by closing the panel) fires a replacement, so
    // every held resolver is released together.
    const followUpResolvers: ((value: { cards: ScryfallCard[]; total: number }) => void)[] = [];
    engineMocks.searchCards.mockImplementation(async (query: { text?: string }) => {
      if (query.text !== "zzz-no-match-2") return { cards: [], total: 0 };
      return new Promise<{ cards: ScryfallCard[]; total: number }>((resolve) => {
        followUpResolvers.push(resolve);
      });
    });
    compatMock.mockResolvedValue(fixedNoChoiceAnswer(["Red"]));
    render(
      <Harness
        initialDeckName="Krenko Deck"
        initialFilters={{ text: "zzz-no-match", colors: [], type: "", sets: [], browseFormat: "Commander" }}
      />,
    );

    // Settle the first (empty) search with the panel closed.
    await findVisibleText("0 results", { timeout: 8000 });
    expect(queryVisibleText("Searching...")).toHaveLength(0);

    // Open the panel, change only the text, then close the panel while the
    // follow-up query is pending.
    await user.click(screen.getByRole("button", { name: "Search" }));
    act(() => {
      setFiltersRef.current!((filters) => ({ ...filters, text: "zzz-no-match-2" }));
    });
    await waitFor(
      () => {
        expect(engineMocks.searchCards).toHaveBeenCalledWith(
          expect.objectContaining({ text: "zzz-no-match-2" }),
        );
      },
      { timeout: 10000 },
    );
    await user.click(screen.getByRole("button", { name: "Search" }));
    // Wait for the hidden owner's replacement query too: the visible
    // owner's request is aborted by the unmount, so only the replacement
    // batch can settle the header.
    await waitFor(
      () => {
        const followUps = engineMocks.searchCards.mock.calls.filter(
          ([query]) => (query as { text?: string }).text === "zzz-no-match-2",
        );
        expect(followUps).toHaveLength(2);
      },
      { timeout: 10000 },
    );
    await findVisibleText("Searching...");
    expect(queryVisibleText("0 results")).toHaveLength(0);

    // Releasing the follow-up batches flips the header to the zero count
    // (the aborted visible request's release is ignored).
    act(() => {
      followUpResolvers.forEach((resolve) => resolve({ cards: [], total: 0 }));
    });
    await findVisibleText("0 results", { timeout: 8000 });
    expect(queryVisibleText("Searching...")).toHaveLength(0);
  }, 30000);

  it("a superseded text query cannot mark its replacement complete during debounce", async () => {
    // F1 (round-8): with the panel open and compatibility ready, query A is
    // in flight when a text-only edit schedules query B under the same legal
    // scope. Scheduling B aborts A, so A's completion during B's debounce is
    // ignored and the header shows progress until B's own batch settles.
    // Pre-fix, A stayed live until B dispatched, and its batch cleared the
    // pending flag mid-debounce.
    const user = userEvent.setup();
    seedDeck("Krenko Deck", [{ name: "Mountain", count: 1 }], ["Krenko, Mob Boss"]);
    const resolvers: ((value: { cards: ScryfallCard[]; total: number }) => void)[] = [];
    engineMocks.searchCards.mockImplementation(
      async () =>
        new Promise<{ cards: ScryfallCard[]; total: number }>((resolve) => {
          resolvers.push(resolve);
        }),
    );
    compatMock.mockResolvedValue(fixedNoChoiceAnswer(["Red"]));
    render(
      <Harness
        initialDeckName="Krenko Deck"
        initialFilters={{ text: "zzz-no-match", colors: [], type: "", sets: [], browseFormat: "Commander" }}
      />,
    );

    // Open the panel immediately: the visible owner schedules and dispatches
    // query A (the hidden owner's pending timer is cleared on unmount).
    await user.click(screen.getByRole("button", { name: "Search" }));
    await waitFor(
      () => {
        expect(engineMocks.searchCards).toHaveBeenCalled();
      },
      { timeout: 10000 },
    );
    const inFlight = engineMocks.searchCards.mock.calls.length;

    // Edit only the text: same legal scope, so B is scheduled while A is
    // still in flight. Releasing every held query lands A's completion
    // inside B's debounce window.
    act(() => {
      setFiltersRef.current!((filters) => ({ ...filters, text: "zzz-no-match-2" }));
    });
    await act(async () => {
      resolvers.forEach((resolve) => resolve({ cards: [], total: 0 }));
    });

    // A's stale batch must not settle the header: B is still outstanding.
    // (The open panel renders its own progress text alongside the header,
    // so presence — not an exact count — is asserted here.)
    await waitFor(
      () => {
        expect(queryVisibleText("Searching...").length).toBeGreaterThanOrEqual(1);
      },
      { timeout: 8000 },
    );
    expect(queryVisibleText("0 results")).toHaveLength(0);

    // B dispatches after the debounce and settles the header on release.
    await waitFor(
      () => {
        expect(engineMocks.searchCards).toHaveBeenCalledTimes(inFlight + 1);
      },
      { timeout: 10000 },
    );
    await act(async () => {
      resolvers[resolvers.length - 1]!({ cards: [], total: 0 });
    });
    await waitFor(
      () => {
        expect(queryVisibleText("0 results").length).toBeGreaterThanOrEqual(1);
      },
      { timeout: 8000 },
    );
    expect(queryVisibleText("Searching...")).toHaveLength(0);
  }, 30000);
});
