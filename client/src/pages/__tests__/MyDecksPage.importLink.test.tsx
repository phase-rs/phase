import { StrictMode } from "react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation, useNavigate, type NavigateFunction } from "react-router";

import i18n from "../../i18n";
import germanMenu from "../../i18n/locales/de/menu.json";
import { ACTIVE_DECK_KEY, STORAGE_KEY_PREFIX, listSavedDeckNames } from "../../constants/storage";
import { launchAiGame } from "../../services/aiGameLaunch";
import type { DeckCatalogCandidate } from "../../services/deckCatalog";
import type { DeckCompatibilityResult } from "../../services/deckCompatibility";
import { loadActiveGame, saveActiveGame } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { UNDECLARED_COMBO } from "../../types/bracketEstimate";
import { MyDecksPage } from "../MyDecksPage";

const mocks = vi.hoisted(() => ({
  formatGate: vi.fn(),
  buildDeckCatalog: vi.fn(),
}));

vi.mock("../../components/menu/MenuParticles", () => ({
  MenuParticles: () => null,
}));

vi.mock("../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: null, isLoading: false }),
}));

vi.mock("../../hooks/useBracketEstimate", () => ({
  useBracketEstimate: () => ({ estimate: null, loading: false, unsupported: false }),
}));

vi.mock("../../services/deckCompatibility", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../services/deckCompatibility")>()),
  evaluateDeckCompatibilityBatch: vi.fn().mockResolvedValue({}),
  evaluateDeckCompatibility: vi.fn().mockResolvedValue(legalSummary()),
}));

vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({
    warmCardDatabase: vi.fn().mockResolvedValue(undefined),
    canonicalCardNames: vi.fn(async (names: string[]) => names.map(() => null)),
    evaluateDeckFormatGate: mocks.formatGate,
  }),
}));

vi.mock("../../services/engineRuntime", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../services/engineRuntime")>()),
  inferCommander: vi.fn().mockResolvedValue(null),
}));

vi.mock("../../services/deckCatalog", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../services/deckCatalog")>()),
  buildDeckCatalog: mocks.buildDeckCatalog,
}));

vi.mock("../../services/aiGameLaunch", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../services/aiGameLaunch")>();
  return { ...actual, launchAiGame: vi.fn(actual.launchAiGame) };
});

function legalSummary(): DeckCompatibilityResult {
  return {
    standard: { compatible: true, reasons: [] },
    commander: { compatible: true, reasons: [] },
    bo3_ready: true,
    unknown_cards: [],
    selected_format_compatible: true,
    selected_format_reasons: [],
    color_identity: [],
    color_distribution: [],
    coverage: { total_unique: 10, supported_unique: 9, unsupported_cards: [] },
  };
}

function candidate(name: string): DeckCatalogCandidate {
  return {
    id: `saved:${name}`,
    name,
    source: { type: "saved" },
    deck: { main: [{ name: "Lightning Bolt", count: 4 }, { name: "Mountain", count: 56 }], sideboard: [] },
    bracket: null,
    comboDeclaration: UNDECLARED_COMBO,
  };
}

const BOLT_LIST = "4 Lightning Bolt\n20 Mountain";
const OTHER_LIST = "4 Counterspell\n20 Island";
const BOLT_ROWS = [{ name: "Lightning Bolt", count: 4 }, { name: "Mountain", count: 20 }];
const SEED_SEATS = [{ difficulty: "VeryEasy" as const, deckId: "saved:Other" }];
const NO_CARDS = "Couldn't find any cards. Paste a deck in MTGA or .dck format.";

function LocationProbe() {
  const location = useLocation();
  return <div data-testid="location">{`${location.pathname}${location.search}|${location.hash}`}</div>;
}

let navigateInRouter: NavigateFunction;

/** Navigates inside the rendered router, so `MyDecksPage` sees a new location without remounting. */
function NavigateProbe() {
  navigateInRouter = useNavigate();
  return null;
}

function GameRoute() {
  return <div data-testid="game-route">{JSON.stringify(useLocation().state)}</div>;
}

function renderAt(hash: string, { strict = false } = {}) {
  const tree = (
    <MemoryRouter initialEntries={[`/my-decks${hash}`]}>
      <LocationProbe />
      <NavigateProbe />
      <Routes>
        <Route path="/my-decks" element={<MyDecksPage />} />
        <Route path="/game/:id" element={<GameRoute />} />
      </Routes>
    </MemoryRouter>
  );
  return render(strict ? <StrictMode>{tree}</StrictMode> : tree);
}

function storedDeckKeys(): string[] {
  return Object.keys(localStorage).filter((key) => key.startsWith(STORAGE_KEY_PREFIX)).sort();
}

async function routeState() {
  return JSON.parse((await screen.findByTestId("game-route")).textContent ?? "null");
}

describe("MyDecksPage import link", () => {
  let seededKeys: string[];

  beforeEach(() => {
    localStorage.clear();
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Test Deck",
      JSON.stringify({ main: [{ name: "Island", count: 60 }], sideboard: [] }),
    );
    localStorage.setItem(ACTIVE_DECK_KEY, "Other Deck");
    seededKeys = storedDeckKeys();
    usePreferencesStore.setState({ aiSeats: SEED_SEATS });
    mocks.formatGate.mockReset().mockResolvedValue({ compatible: true, reasons: [] });
    mocks.buildDeckCatalog.mockReset().mockResolvedValue([candidate("Alpha")]);
    vi.mocked(launchAiGame).mockClear();
  });

  afterEach(async () => {
    cleanup();
    await i18n.changeLanguage("en");
  });

  it("opens the prefilled import dialog once and clears the hash", async () => {
    renderAt(`#import=${encodeURIComponent(BOLT_LIST)}`);

    expect(await screen.findByPlaceholderText(/Paste deck list here/i)).toHaveValue(BOLT_LIST);
    expect(screen.getByRole("button", { name: "Import" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Play without saving" })).toBeNull();
    await waitFor(() => expect(screen.getByTestId("location")).toHaveTextContent(/^\/my-decks\|$/));
  });

  it("opens no dialog for an empty list and still clears the hash", async () => {
    renderAt("#import=");

    await waitFor(() => expect(screen.getByTestId("location")).toHaveTextContent(/^\/my-decks\|$/));
    expect(screen.getByRole("button", { name: "Create New" })).toBeInTheDocument();
    expect(screen.queryByPlaceholderText(/Paste deck list here/i)).toBeNull();
  });

  it("plays a dialog link into the game without saving", async () => {
    const user = userEvent.setup();
    renderAt(`#import=${encodeURIComponent(BOLT_LIST)}&play=ai&difficulty=Hard`);

    await user.click(await screen.findByRole("button", { name: "Play without saving" }));
    await waitFor(() => expect(screen.getByRole("button", { name: "Start game" })).toBeEnabled());
    await user.click(screen.getByRole("button", { name: "Start game" }));

    const state = await routeState();
    expect(state.launchDeck.name).toBeNull();
    expect(state.launchDeck.parsedDeck.main).toEqual(BOLT_ROWS);
    expect(loadActiveGame()?.aiSeats).toEqual([{ difficulty: "Hard", deckId: null }]);
    expect(listSavedDeckNames()).toEqual(["Test Deck"]);
  });

  it("launches a start=now link once, without saving", async () => {
    renderAt(`#import=${encodeURIComponent(BOLT_LIST)}&play=ai&difficulty=Hard&start=now`, { strict: true });

    const state = await routeState();
    expect(launchAiGame).toHaveBeenCalledOnce();
    expect(loadActiveGame()?.aiSeats).toEqual([{ difficulty: "Hard", deckId: null }]);
    expect(loadActiveGame()?.formatConfig?.format).toBe("Standard");
    expect(state.launchDeck.name).toBeNull();
    expect(state.launchDeck.parsedDeck.main).toEqual(BOLT_ROWS);
    expect(storedDeckKeys()).toEqual(seededKeys);
    expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBe("Other Deck");
    expect(usePreferencesStore.getState().aiSeats).toEqual(SEED_SEATS);
  });

  it("falls back to the dialog when a start=now list has no cards", async () => {
    renderAt("#import=%2F%2F%20none&play=ai&start=now");

    expect(await screen.findByText(NO_CARDS)).toBeInTheDocument();
    expect(screen.getByPlaceholderText(/Paste deck list here/i)).toHaveValue("// none");
    expect(screen.getByTestId("location")).toHaveTextContent(/^\/my-decks\|$/);
    expect(launchAiGame).not.toHaveBeenCalled();
  });

  it("never re-runs a settled start=now link when the language changes", async () => {
    const user = userEvent.setup();
    renderAt("#import=%2F%2F%20none&play=ai&start=now");
    expect(await screen.findByText(NO_CARDS)).toBeInTheDocument();
    await user.click(screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(screen.queryByPlaceholderText(/Paste deck list here/i)).toBeNull());

    await act(async () => {
      await i18n.changeLanguage("de");
    });
    expect(await screen.findByText(germanMenu.myDecksPage.description)).toBeInTheDocument();
    await act(async () => {
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    expect(screen.queryByPlaceholderText(/Paste deck list here/i)).toBeNull();
    expect(launchAiGame).not.toHaveBeenCalled();
  });

  it("falls back to the dialog when a start=now preparation fails", async () => {
    mocks.formatGate.mockRejectedValue(new Error("card database unavailable"));
    renderAt(`#import=${encodeURIComponent(BOLT_LIST)}&play=ai&start=now`);

    expect(await screen.findByText("Failed to import deck.")).toBeInTheDocument();
    expect(screen.getByPlaceholderText(/Paste deck list here/i)).toHaveValue(BOLT_LIST);
    expect(launchAiGame).not.toHaveBeenCalled();
  });

  it("launches a start=now link in its explicit format without asking the gate", async () => {
    renderAt(`#import=${encodeURIComponent(BOLT_LIST)}&play=ai&format=Commander&start=now`);

    await screen.findByTestId("game-route");
    expect(loadActiveGame()?.formatConfig?.format).toBe("Commander");
    expect(mocks.formatGate).not.toHaveBeenCalled();
  });

  it("opens the dialog for a link that arrives after the page mounted", async () => {
    renderAt("");
    expect(await screen.findByRole("button", { name: "Create New" })).toBeInTheDocument();
    expect(screen.queryByPlaceholderText(/Paste deck list here/i)).toBeNull();

    act(() => {
      void navigateInRouter(`/my-decks#import=${encodeURIComponent(BOLT_LIST)}`);
    });

    expect(await screen.findByPlaceholderText(/Paste deck list here/i)).toHaveValue(BOLT_LIST);
    await waitFor(() => expect(screen.getByTestId("location")).toHaveTextContent(/^\/my-decks\|$/));
  });

  it("shows a second link's list when it arrives while the first link's dialog is open", async () => {
    renderAt(`#import=${encodeURIComponent(BOLT_LIST)}`);
    expect(await screen.findByPlaceholderText(/Paste deck list here/i)).toHaveValue(BOLT_LIST);

    act(() => {
      void navigateInRouter(`/my-decks#import=${encodeURIComponent(OTHER_LIST)}`);
    });

    await waitFor(() => expect(screen.getByPlaceholderText(/Paste deck list here/i)).toHaveValue(OTHER_LIST));
    expect(screen.getAllByPlaceholderText(/Paste deck list here/i)).toHaveLength(1);
    await waitFor(() => expect(screen.getByTestId("location")).toHaveTextContent(/^\/my-decks\|$/));
  });

  it("cancels a preparing start=now launch when a later link opens its dialog", async () => {
    let releaseGate!: (verdict: { compatible: boolean; reasons: string[] }) => void;
    mocks.formatGate.mockReturnValue(new Promise((resolve) => { releaseGate = resolve; }));
    renderAt(`#import=${encodeURIComponent(BOLT_LIST)}&play=ai&start=now`);
    await waitFor(() => expect(mocks.formatGate).toHaveBeenCalledOnce());

    act(() => {
      void navigateInRouter(`/my-decks#import=${encodeURIComponent(OTHER_LIST)}`);
    });
    expect(await screen.findByPlaceholderText(/Paste deck list here/i)).toHaveValue(OTHER_LIST);
    await act(async () => {
      releaseGate({ compatible: true, reasons: [] });
      await new Promise((resolve) => setTimeout(resolve, 0));
    });

    expect(launchAiGame).not.toHaveBeenCalled();
    expect(screen.queryByTestId("game-route")).toBeNull();
    expect(screen.getByPlaceholderText(/Paste deck list here/i)).toHaveValue(OTHER_LIST);
    expect(screen.getByTestId("location")).toHaveTextContent(/^\/my-decks\|$/);
  });

  it("launches a start=now link that arrives after the page mounted, once", async () => {
    renderAt("", { strict: true });
    expect(await screen.findByRole("button", { name: "Create New" })).toBeInTheDocument();

    act(() => {
      void navigateInRouter(`/my-decks#import=${encodeURIComponent(BOLT_LIST)}&play=ai&start=now`);
    });

    const state = await routeState();
    expect(launchAiGame).toHaveBeenCalledOnce();
    expect(state.launchDeck.parsedDeck.main).toEqual(BOLT_ROWS);
  });

  it("asks before a start=now link replaces a resumable game", async () => {
    const pointer = { id: "in-progress", mode: "ai" as const, difficulty: "Medium" };
    saveActiveGame(pointer);
    renderAt(`#import=${encodeURIComponent(BOLT_LIST)}&play=ai&start=now`, { strict: true });

    expect(await screen.findByRole("button", { name: "Play without saving" })).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Import & Play" })).toBeInTheDocument();
    expect(screen.getByPlaceholderText(/Paste deck list here/i)).toHaveValue(BOLT_LIST);
    expect(screen.queryByText("Failed to import deck.")).toBeNull();
    expect(screen.queryByText(NO_CARDS)).toBeNull();
    await waitFor(() => expect(screen.getByTestId("location")).toHaveTextContent(/^\/my-decks\|$/));
    expect(launchAiGame).not.toHaveBeenCalled();
    expect(loadActiveGame()).toEqual(pointer);
  });

  it("asks before launching when a game becomes resumable while a start=now link prepares", async () => {
    let releaseGate!: (verdict: { compatible: boolean; reasons: string[] }) => void;
    mocks.formatGate.mockReturnValue(new Promise((resolve) => { releaseGate = resolve; }));
    renderAt(`#import=${encodeURIComponent(BOLT_LIST)}&play=ai&start=now`);
    await waitFor(() => expect(mocks.formatGate).toHaveBeenCalledOnce());

    const pointer = { id: "other-tab", mode: "ai" as const, difficulty: "Medium" };
    saveActiveGame(pointer);
    await act(async () => {
      releaseGate({ compatible: true, reasons: [] });
    });

    expect(await screen.findByRole("button", { name: "Play without saving" })).toBeInTheDocument();
    expect(launchAiGame).not.toHaveBeenCalled();
    expect(loadActiveGame()).toEqual(pointer);
  });

  it("ignores an oversized link and clears the hash", async () => {
    renderAt(`#import=${"a".repeat(8193)}&play=ai&start=now`);

    await waitFor(() => expect(screen.getByTestId("location")).toHaveTextContent(/^\/my-decks\|$/));
    expect(screen.getByRole("button", { name: "Create New" })).toBeInTheDocument();
    expect(screen.queryByPlaceholderText(/Paste deck list here/i)).toBeNull();
    expect(launchAiGame).not.toHaveBeenCalled();
  });
});
