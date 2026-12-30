/**
 * GameSetupPage: the Duel Decks picker recovers from a failed deck catalog.
 *
 * Uses the real `useDecks` loader over a stubbed `fetch`. The page's other catalog
 * readers are stubbed, so the first request is the picker's.
 */
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { ACTIVE_DECK_KEY } from "../../constants/storage";
import { usePreferencesStore } from "../../stores/preferencesStore";
import {
  installFifoWebLocks,
  resetSavedDeckLibraryForTests,
  uninstallWebLocks,
} from "../../test/helpers/webLocks";
import { GameSetupPage } from "../GameSetupPage";

vi.mock("../../components/menu/MenuParticles", () => ({ MenuParticles: () => null }));
vi.mock("../../hooks/useCardImage", () => ({ useCardImage: () => ({ src: null, isLoading: false }) }));
vi.mock("../../audio/useAudioContext", () => ({ useAudioContext: () => undefined }));
vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ warmCardDatabase: () => Promise.resolve() }),
}));
vi.mock("../../services/engineRuntime", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/engineRuntime")>(),
  bestOfThreeCeilingForFormat: vi.fn(async () => "Bo3"),
  deckSupplyForFormat: vi.fn(async () => "PlayerBuilt"),
}));
vi.mock("../../services/aiDeckCatalog", async (importOriginal) => {
  const catalog = { candidates: [], allCandidates: [], loading: true, error: null, requestKey: null };
  return {
    ...await importOriginal<typeof import("../../services/aiDeckCatalog")>(),
    useAiDeckCatalog: () => catalog,
  };
});
vi.mock("../../components/menu/MyDecks", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../components/menu/MyDecks")>(),
  MyDecks: () => null,
}));

const half = (name: string, card: string) => ({
  code: "DD1",
  name,
  type: "Duel Deck",
  coveragePct: 100,
  mainBoard: [{ name: card, count: 60 }],
});

beforeEach(async () => {
  localStorage.clear();
  installFifoWebLocks();
  await resetSavedDeckLibraryForTests();
  usePreferencesStore.setState({ lastFormat: "Commander" });
});

afterEach(() => {
  cleanup();
  uninstallWebLocks();
  vi.unstubAllGlobals();
});

it("lets the player reopen Duel Decks and pick a matchup after the catalog failed to load", async () => {
  const user = userEvent.setup();
  let catalogRequests = 0;
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    if (url === "/set-list.json") {
      return new Response(JSON.stringify({ DD1: { code: "DD1", name: "Duel Decks: Elves vs. Goblins", isOnlineOnly: false } }));
    }
    if (url !== "/decks.json") return new Response("", { status: 404 });
    catalogRequests += 1;
    return catalogRequests === 1
      ? new Response("", { status: 503 })
      : new Response(JSON.stringify({ Elves_DD1: half("Elves", "Forest"), Goblins_DD1: half("Goblins", "Mountain") }));
  }));
  const openDuelDecks = async () => {
    await user.click(await screen.findByRole("button", { name: /^Format:/ }));
    await user.click(await screen.findByRole("button", { name: /^Duel Decks/ }));
  };
  render(<MemoryRouter initialEntries={["/setup"]}><GameSetupPage /></MemoryRouter>);

  await openDuelDecks();
  expect(await screen.findByText(/Could not load the preconstructed deck catalog/)).toBeInTheDocument();
  await user.keyboard("{Escape}");
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

  await openDuelDecks();
  await user.click(await screen.findByRole("button", { name: /^Play Elves/ }));

  await waitFor(() =>
    expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBe("[Pre-built] Elves vs. Goblins - Elves (DD1)"));
  expect(catalogRequests).toBe(2);
});
