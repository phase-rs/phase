/**
 * From picking a Duel Decks matchup to the decks and match type the engine is given.
 *
 * Runs the real deck catalog, seat resolver, GamePage and GameProvider. The engine is
 * stubbed: its compatibility check here applies its best-of-three sideboard rule
 * (`deck_validation.rs::evaluate_deck_compatibility_summary`) and accepts everything else.
 * The deck grid (`MyDecks`), which also disables Start for an incompatible player deck, is
 * stubbed out, as are the catalog download and artwork.
 */
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { EngineAdapter, MatchType } from "../../adapter/types";
import { ACTIVE_DECK_KEY, STORAGE_KEY_PREFIX } from "../../constants/storage";
import type { ParsedDeck } from "../../services/deckParser";
import { useGameStore } from "../../stores/gameStore";
import { AI_DECK_RANDOM, usePreferencesStore } from "../../stores/preferencesStore";
import {
  installFifoWebLocks,
  resetSavedDeckLibraryForTests,
  uninstallWebLocks,
} from "../../test/helpers/webLocks";
import { GamePage } from "../GamePage";
import { GameSetupPage } from "../GameSetupPage";

const adapter = vi.hoisted(() => ({
  initialize: vi.fn(async () => undefined),
  initializeGame: vi.fn(async (..._args: Parameters<EngineAdapter["initializeGame"]>) => ({})),
  getSnapshot: vi.fn(() => new Promise(() => {})),
  warmCardDatabase: vi.fn(async () => undefined),
  getCardFaceData: vi.fn(async () => null),
  canonicalCardNames: vi.fn(async (names: string[]) => names),
  query: vi.fn(async () => []),
  checkDeckPrintingsBounds: vi.fn(async () => undefined),
  resolveDeckPrintingFinishes: vi.fn(async () => []),
}));

vi.mock("../../adapter/wasm-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../adapter/wasm-adapter")>(),
  getSharedAdapter: () => adapter,
}));
vi.mock("../../services/engineRuntime", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/engineRuntime")>(),
  bestOfThreeCeilingForFormat: vi.fn(async () => "Bo3"),
  deckSupplyForFormat: vi.fn(async () => "PlayerBuilt"),
}));
vi.mock("../../services/deckCompatibility", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/deckCompatibility")>(),
  evaluateDeckCompatibility: vi.fn(async (deck: ParsedDeck, options: { selectedMatchType?: MatchType | null }) => ({
    selected_format_compatible: options.selectedMatchType !== "Bo3" || deck.sideboard.length > 0,
    selected_format_reasons: [],
  })),
}));
vi.mock("../../components/menu/MenuParticles", () => ({ MenuParticles: () => null }));
vi.mock("../../hooks/useCardImage", () => ({ useCardImage: () => ({ src: null, isLoading: false }) }));
vi.mock("../../components/menu/MyDecks", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../components/menu/MyDecks")>(),
  MyDecks: () => null,
}));

const half = (name: string, card: string) => ({
  code: "DD1",
  name,
  type: "Duel Deck",
  // Below the coverage floor set here: a Random opponent is never the published list,
  // so an AI seat that plays it can only have resolved the picked id.
  coveragePct: 50,
  mainBoard: [{ name: card, count: 60 }],
});

function saveFreeformDeck(name: string, card: string) {
  localStorage.setItem(STORAGE_KEY_PREFIX + name, JSON.stringify({
    main: [{ name: card, count: 60 }],
    sideboard: [{ name: card, count: 15 }],
    format: "Freeform",
  }));
}

const sixty = (card: string) => Array.from({ length: 60 }, () => card);

/** Picks Elves in the setup page, starts the match, and returns what the engine was given. */
async function launchElves() {
  const user = userEvent.setup();
  render(
    <MemoryRouter initialEntries={["/setup"]}>
      <Routes>
        <Route path="/setup" element={<GameSetupPage />} />
        <Route path="/game/:id" element={<GamePage />} />
      </Routes>
    </MemoryRouter>,
  );
  await user.click(await screen.findByRole("button", { name: /^Format:/ }));
  await user.click(await screen.findByRole("button", { name: /^Duel Decks/ }));
  await user.click(await screen.findByRole("button", { name: /^Play Elves/ }));
  await waitFor(() => expect(localStorage.getItem(ACTIVE_DECK_KEY)).not.toBeNull());
  const start = await screen.findByRole("button", { name: /^Start Match/ });
  await waitFor(() => expect(start).toBeEnabled());
  await user.click(start);
  await waitFor(() => expect(adapter.initializeGame).toHaveBeenCalledOnce());
  const [decks, format, , match] = adapter.initializeGame.mock.calls[0];
  return {
    decks: decks as { player: { main_deck: string[] }; opponent: { main_deck: string[] }; ai_decks: unknown[] },
    format,
    match,
  };
}

beforeEach(async () => {
  localStorage.clear();
  installFifoWebLocks();
  await resetSavedDeckLibraryForTests();
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    if (url === "/set-list.json") {
      return new Response(JSON.stringify({ DD1: { code: "DD1", name: "Duel Decks: Elves vs. Goblins", isOnlineOnly: false } }));
    }
    return url === "/decks.json"
      ? new Response(JSON.stringify({ Elves_DD1: half("Elves", "Forest"), Goblins_DD1: half("Goblins", "Mountain") }))
      : new Response("", { status: 404 });
  }));
  usePreferencesStore.setState({
    aiSeats: [{ difficulty: "Medium", deckId: AI_DECK_RANDOM }],
    aiArchetypeFilter: "Any",
    aiCoverageFloor: 90,
    cedhMode: false,
    nativeEngineEnabled: false,
    artChain: [],
    artOverrides: {},
    lastFormat: "Freeform",
    lastPlayerCount: 2,
    lastMatchType: "Bo1",
  });
});

afterEach(() => {
  cleanup();
  uninstallWebLocks();
  vi.unstubAllGlobals();
  adapter.initializeGame.mockClear();
  useGameStore.setState({ adapter: null, gameId: null });
});

describe("a Duel Decks matchup at game start", () => {
  it("is best of one with both published lists after a remembered best of three", async () => {
    usePreferencesStore.setState({ lastMatchType: "Bo3" });
    // The only deck here that is legal in best of three.
    saveFreeformDeck("Rival", "Swamp");

    const { decks, format, match } = await launchElves();

    expect(match).toMatchObject({ match_type: "Bo1" });
    expect(format).toMatchObject({ format: "Freeform" });
    expect(decks.player.main_deck).toEqual(sixty("Forest"));
    expect(decks.opponent.main_deck).toEqual(sixty("Mountain"));
    expect(decks.ai_decks).toEqual([]);
  });

  it("gives the AI the published half, not a same-named edited copy or another legal deck", async () => {
    saveFreeformDeck("Elves vs. Goblins - Goblins (DD1)", "Island");
    saveFreeformDeck("Rival", "Swamp");

    const { decks } = await launchElves();

    expect(decks.opponent.main_deck).toEqual(sixty("Mountain"));
    expect(decks.player.main_deck).toEqual(sixty("Forest"));
  });
});
