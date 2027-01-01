import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes, useLocation, useNavigate } from "react-router";

import type { EngineAdapter } from "../../adapter/types";
import { ACTIVE_DECK_KEY, ACTIVE_GAME_KEY, STORAGE_KEY_PREFIX } from "../../constants/storage";
import { detectAndParseDeck } from "../../services/deckParser";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { DeckBuilder } from "../../components/deck-builder/DeckBuilder";
import { installFifoWebLocks, resetSavedDeckLibraryForTests, uninstallWebLocks } from "../../test/helpers/webLocks";
import * as persistence from "../../services/gamePersistence";
import * as native from "../../services/nativeEngine";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { GamePage } from "../GamePage";
import { GameSetupPage } from "../GameSetupPage";

const name = "The Wandering Minstrel";
const oracleId = "e6e6e3d2-f2fb-46a1-8798-13a2f2efe8cc";
const gandalf = "Gandalf the Grey";
const gandalfOracle = "dfd12e3c-2b2a-4461-a08d-09d4e6c4626e";
const adapter = vi.hoisted(() => ({
  initialize: vi.fn(async () => undefined),
  resetGameState: vi.fn(async () => undefined),
  initializeGame: vi.fn(async (..._args: Parameters<EngineAdapter["initializeGame"]>) => ({})),
  getSnapshot: vi.fn(() => new Promise(() => {})),
  warmCardDatabase: vi.fn(async () => undefined),
  getCardFaceData: vi.fn(),
  canonicalCardNames: vi.fn(async (names: string[]) => names),
  query: vi.fn(async (method: string, card: unknown) => {
    switch (method) {
      case "isCardCommanderEligibleForFormat": return card === "Gandalf the Grey";
      case "maxDeckCopies": return { type: "Unlimited" };
      case "sideboardPolicyForFormat": return { type: "Forbidden" };
      case "signatureSpellSelectionPolicy": return { type: "None" };
      default: return [];
    }
  }),
  checkDeckPrintingsBounds: vi.fn(async () => undefined),
  resolveDeckPrintingFinishes: vi.fn(async () => [{ foil: "standard" }]),
}));

const startNative = vi.hoisted(() => vi.fn(async () => ({})));
vi.mock("../../adapter/ws-adapter", async (original) => ({
  ...await original<typeof import("../../adapter/ws-adapter")>(),
  WebSocketAdapter: class {
    initialize = vi.fn();
    initializeGame = startNative;
    getSnapshot = adapter.getSnapshot;
    onEvent = () => () => {};
    dispose = vi.fn();
  },
}));
vi.mock("../../adapter/wasm-adapter", async (original) => ({
  ...await original<typeof import("../../adapter/wasm-adapter")>(),
  getSharedAdapter: () => adapter,
}));
vi.mock("../../services/scryfall", async (original) => {
  const actual = await original<typeof import("../../services/scryfall")>();
  return {
  ...actual,
  resolveOracleIdSync: (card: string) => card === gandalf ? gandalfOracle : actual.resolveOracleIdSync(card),
  getCardPrintings: (id: string) => Promise.resolve(id === oracleId ? [{
    id: "f39b9892-9b82-4dea-bae0-e1735618341e", set: "fin", collector_number: "403",
    finishes: ["nonfoil", "foil"], games: ["paper", "mtgo"],
  }] : id === gandalfOracle ? [{
    id: "d0ff7dea-1ed2-4987-b42a-6d1d8c493f5a", set: "ltr", collector_number: "322",
    finishes: ["nonfoil", "foil"], games: ["paper", "mtgo"],
  }] : []),
  getCanonicalFinishPrinting: async () => undefined,
  };
});
vi.mock("../../services/aiDeckCatalog", async (original) => ({
  ...await original<typeof import("../../services/aiDeckCatalog")>(),
  buildLegalAiDeckCatalog: async () => ({
    candidates: [{
      id: "saved:Opponent", kind: "saved", source: { type: "saved", deckName: "Opponent" }, name: "Opponent",
      deck: { main: [{ count: 99, name: "Forest" }], sideboard: [], commander: ["Wilson, Refined Grizzly"] },
      coveragePct: 100, playerBracket: null, bracket: null,
    }],
  }),
}));
vi.mock("../../components/menu/MenuParticles", () => ({ MenuParticles: () => null }));
vi.mock("../../components/menu/MyDecks", async (original) => ({
  ...await original<typeof import("../../components/menu/MyDecks")>(),
  MyDecks: () => null,
}));
vi.mock("../../components/menu/AiOpponentConfig", () => ({
  AiOpponentConfig: ({ onCandidateCountChange }: { onCandidateCountChange: (count: number) => void }) => {
    onCandidateCountChange(1);
    return null;
  },
}));
vi.mock("../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: null, isLoading: false }),
}));

function GameDestination() {
  const location = useLocation();
  return <><output data-testid="game-route">{location.pathname + location.search}</output><GamePage /></>;
}

beforeEach(resetSavedDeckLibraryForTests);

afterEach(() => {
  cleanup();
  uninstallWebLocks();
  vi.restoreAllMocks();
  startNative.mockClear();
  adapter.initializeGame.mockClear();
  useMultiplayerStore.setState({ serverInfo: null });
  localStorage.clear();
  useGameStore.setState({ adapter: null, gameId: null });
});

it.each([
  { label: "imported FIN 403 foil", card: name, oracle: oracleId, set: "fin", collector: "403" },
  { label: "editor-promoted LTR 322 foil from List", card: gandalf, oracle: gandalfOracle, set: "ltr", collector: "322" },
  { label: "editor-promoted LTR 322 foil from Stack", card: gandalf, oracle: gandalfOracle, set: "ltr", collector: "322", stack: true },
])("launches the saved $label commander from Start Match", async ({ card, oracle, set, collector, stack }) => {
  usePreferencesStore.setState({ nativeEngineEnabled: false, artOverrides: {}, artChain: [], cedhMode: false });
  adapter.getCardFaceData.mockImplementation(async (query: string) => query === card
    ? { name: card, round_trip_name: card, scryfall_oracle_id: oracle }
    : null);
  const title = "Saved setup commander";
  const key = STORAGE_KEY_PREFIX + title;
  if (card === gandalf) {
    installFifoWebLocks();
    const main = detectAndParseDeck(`Deck\n1 ${gandalf} (LTR) 207\n1 ${gandalf} (LTR) 322\n50 Island\n49 Mountain`);
    localStorage.setItem(key, JSON.stringify({ ...main, format: "Commander" }));
    const mountEditor = () => render(
      <MemoryRouter>
        <DeckBuilder
          format="Commander" onFormatChange={() => {}} initialDeckName={title}
          searchFilters={{ text: "", colors: [], type: "", sets: [], browseFormat: "all" }}
          onSearchFiltersChange={() => {}} onResetSearch={() => {}}
        />
      </MemoryRouter>,
    );
    const editor = mountEditor();
    if (stack) fireEvent.click(screen.getByRole("button", { name: "Stack view" }));
    fireEvent.click(await screen.findByRole("button", { name: /Make Gandalf the Grey .*LTR 322.* the commander/i }));
    const row = document.querySelector<HTMLElement>("[data-commander-row]")!;
    expect(within(row).getByText("LTR 322")).toBeVisible();
    const competing = screen.getByRole("button", { name: /^remove one Gandalf the Grey$/i });
    // After checking the exact decrement, remove the competing card to launch a legal singleton deck.
    fireEvent.click(competing);
    const changeFinish = async (label: string) => {
      fireEvent.contextMenu(row);
      const menu = screen.getByRole("menu", { name: card });
      fireEvent.click(await within(menu).findByRole("menuitemradio", { name: label }));
    };
    await changeFinish("Foil");
    await changeFinish("Normal");
    expect(within(row).getByText("LTR 322")).toBeVisible();
    await changeFinish("Foil");
    fireEvent.click(within(row).getByRole("button", { name: /remove .* as commander/i }));
    expect(row).not.toBeInTheDocument();
    fireEvent.click(await screen.findByRole("button", { name: /Make Gandalf the Grey .*LTR 322.*Foil.* the commander/i }));
    expect(await screen.findByText("LTR 322 · Foil")).toBeVisible();
    fireEvent.click(screen.getByRole("button", { name: "Save" }));
    await screen.findByRole("button", { name: /^Saved/ });
    const persisted = JSON.parse(localStorage.getItem(key)!);
    expect(persisted.main.map((entry: { sourcePrinting?: { collectorNumber: string } }) => entry.sourcePrinting?.collectorNumber))
      .toEqual([undefined, undefined]);
    editor.unmount();
    const reopened = mountEditor();
    expect(await screen.findByText("LTR 322 · Foil")).toBeVisible();
    reopened.unmount();
  } else {
    const deck = detectAndParseDeck(`[Commander]\n1 ${card} (FIN) 403 *F*\n[Main]\n50 Forest\n49 Island`);
    localStorage.setItem(key, JSON.stringify({ ...deck, format: "Commander" }));
  }
  localStorage.setItem(ACTIVE_DECK_KEY, title);

  render(
    <MemoryRouter initialEntries={["/setup?format=commander"]}>
      <Routes>
        <Route path="/setup" element={<GameSetupPage />} />
        <Route path="/game/:id" element={<GameDestination />} />
      </Routes>
    </MemoryRouter>,
  );
  const start = await screen.findByRole("button", { name: /Start Match/i });
  await waitFor(() => expect(start).toBeEnabled());
  await userEvent.setup().click(start);
  // A failed checkpoint read can briefly mount the game route and return
  // to setup. Check that the engine actually accepted the launch first.
  await waitFor(() => expect(adapter.initializeGame).toHaveBeenCalledOnce());
  const route = screen.getByTestId("game-route");
  const run = JSON.parse(localStorage.getItem(ACTIVE_GAME_KEY)!);
  expect(route).toHaveTextContent(`/game/${run.id}?`);
  expect(route).toHaveTextContent("mode=ai");
  expect(run.formatConfig.format).toBe("Commander");
  expect(adapter.initialize).toHaveBeenCalled();
  expect(adapter.initializeGame).toHaveBeenCalledWith(
    expect.objectContaining({ player: expect.objectContaining({ commander: [card] }) }),
    expect.objectContaining({ format: "Commander" }), expect.anything(), expect.anything(), undefined, expect.any(Function),
  );
  const [deckData, , , , , admit] = adapter.initializeGame.mock.calls[0];
  expect(admit?.()).toBe(true);
  const payload = deckData as {
    player: { printings: unknown[] };
  };
  expect(payload.player.printings).toEqual([{
    section: "commander", name: card, count: 1,
    printing: { set_code: set, collector_number: collector, finish: { foil: "standard" } },
  }]);
});

it("starts a fresh native match with unreadable checkpoints but protects the same URL on reload", async () => {
  usePreferencesStore.setState({ nativeEngineEnabled: true, artOverrides: {}, artChain: [], cedhMode: false });
  vi.spyOn(native, "canAttemptNativeEngine").mockReturnValue(true);
  vi.spyOn(native, "nativeEngineKeyForCurrentOrigin").mockReturnValue({ release: { version: "test" } });
  const ready = vi.spyOn(native, "ensureNativeEngine").mockResolvedValue({ port: 9375 });
  const read = vi.spyOn(persistence, "loadGameStrict").mockRejectedValue(new Error("Database unavailable"));
  const title = "Fresh native";
  const deck = detectAndParseDeck(`[Commander]\n1 ${name} (FIN) 403 *F*\n[Main]\n50 Forest\n49 Island`);
  localStorage.setItem(STORAGE_KEY_PREFIX + title, JSON.stringify({ ...deck, format: "Commander" }));
  localStorage.setItem(ACTIVE_DECK_KEY, title);
  adapter.getCardFaceData.mockImplementation(async (query: string) => query === name
    ? { name, round_trip_name: name, scryfall_oracle_id: oracleId } : null);
  const routes = <Routes>
    <Route path="/setup" element={<GameSetupPage />} />
    <Route path="/game/:id" element={<GameDestination />} />
  </Routes>;
  const first = render(<MemoryRouter initialEntries={["/setup?format=commander"]}>{routes}</MemoryRouter>);
  const start = await screen.findByRole("button", { name: /Start Match/i });
  await waitFor(() => expect(start).toBeEnabled());
  await userEvent.setup().click(start);
  await waitFor(() => expect(startNative).toHaveBeenCalledOnce());
  expect(ready).toHaveBeenCalledOnce();
  expect(read).not.toHaveBeenCalled();
  expect(adapter.initializeGame).not.toHaveBeenCalled();
  const url = new URL(screen.getByTestId("game-route").textContent!, window.location.href);
  const id = url.pathname.split("/").at(-1)!;
  first.unmount();

  // Browser history retains router state across reload, but the navigation is POP.
  const saved = buildGameState({ turn_number: 6 });
  await persistence.saveResumableGameStrict(id, saved);
  render(<MemoryRouter initialEntries={[{
    pathname: url.pathname, search: url.search, state: { freshAiGameId: id },
  }]}>{routes}</MemoryRouter>);
  await waitFor(() => expect(read).toHaveBeenCalledTimes(2));
  expect(startNative).toHaveBeenCalledOnce();
  expect(ready).toHaveBeenCalledOnce();
  expect(adapter.initializeGame).not.toHaveBeenCalled();
  read.mockRestore();
  expect(await persistence.loadGameStrict(id)).toEqual(saved);
});

it("Back from a deck-backed launch does not initialize a fresh game under the conceded ID", async () => {
  usePreferencesStore.setState({ nativeEngineEnabled: false, artOverrides: {}, artChain: [], cedhMode: false });
  selectCommander();
  let navigate!: ReturnType<typeof useNavigate>;
  function RouterControls() {
    navigate = useNavigate();
    return null;
  }
  render(<MemoryRouter initialEntries={["/setup?format=commander"]}>
    <RouterControls />
    <Routes>
      <Route path="/setup" element={<GameSetupPage />} />
      <Route path="/game/:id" element={<GameDestination />} />
      <Route path="/" element={<output data-testid="home-route" />} />
    </Routes>
  </MemoryRouter>);
  const start = await screen.findByRole("button", { name: /Start Match/i });
  await waitFor(() => expect(start).toBeEnabled());
  await userEvent.setup().click(start);
  await waitFor(() => expect(adapter.initializeGame).toHaveBeenCalledOnce());
  const id = JSON.parse(localStorage.getItem(ACTIVE_GAME_KEY)!).id;
  await persistence.saveResumableGameStrict(id, buildGameState({ turn_number: 5 }));
  await persistence.markConceded(id);
  await persistence.clearGameStrict(id);
  await act(async () => { await navigate("/"); });
  await screen.findByTestId("home-route");
  await act(async () => { await navigate(-1); });
  await waitFor(() => expect(
    screen.queryByTestId("home-route") !== null || adapter.initializeGame.mock.calls.length > 1,
  ).toBe(true));
  expect(adapter.initializeGame).toHaveBeenCalledOnce();
  expect(localStorage.getItem(ACTIVE_GAME_KEY)).toBeNull();
});

function selectCommander() {
  const title = "Local commander";
  const deck = detectAndParseDeck(`[Commander]\n1 ${name} (FIN) 403 *F*\n[Main]\n50 Forest\n49 Island`);
  localStorage.setItem(STORAGE_KEY_PREFIX + title, JSON.stringify({ ...deck, format: "Commander" }));
  localStorage.setItem(ACTIVE_DECK_KEY, title);
  adapter.getCardFaceData.mockImplementation(async (query: string) => query === name
    ? { name, round_trip_name: name, scryfall_oracle_id: oracleId } : null);
}

it("keeps the Start Match installation and checkpoint after a late LobbyOnly handshake", async () => {
  usePreferencesStore.setState({ nativeEngineEnabled: false, artOverrides: {}, artChain: [], cedhMode: false });
  selectCommander();
  render(<MemoryRouter initialEntries={["/setup?format=commander"]}>
    <Routes>
      <Route path="/setup" element={<GameSetupPage />} />
      <Route path="/game/:id" element={<GameDestination />} />
    </Routes>
  </MemoryRouter>);
  const start = await screen.findByRole("button", { name: /Start Match/i });
  await waitFor(() => expect(start).toBeEnabled());
  await userEvent.setup().click(start);
  await waitFor(() => expect(adapter.initializeGame).toHaveBeenCalledOnce());
  const admit = adapter.initializeGame.mock.calls[0][5]!;
  const id = JSON.parse(localStorage.getItem(ACTIVE_GAME_KEY)!).id;
  const progress = buildGameState({ turn_number: 7 });
  await persistence.saveResumableGameStrict(id, progress);
  expect(admit()).toBe(true);
  await act(async () => {
    useMultiplayerStore.getState().setServerInfo({
      mode: "LobbyOnly", version: "test", buildCommit: "test", protocolVersion: 1,
    });
  });
  expect(admit()).toBe(true);
  expect(adapter.initializeGame).toHaveBeenCalledOnce();
  expect(await persistence.loadGameStrict(id)).toEqual(progress);
});
