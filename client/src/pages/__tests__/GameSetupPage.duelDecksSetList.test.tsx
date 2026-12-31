/**
 * GameSetupPage: a Duel Deck keeps the name its saved copy is found by when the set list,
 * which its title comes from, fails to load or does not name its set yet.
 *
 * Uses the real `useDecks` and set-list loaders over a stubbed `fetch`.
 */
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { ACTIVE_DECK_KEY, STORAGE_KEY_PREFIX, listSavedDeckNames } from "../../constants/storage";
import {
  installFifoWebLocks,
  resetSavedDeckLibraryForTests,
  uninstallWebLocks,
} from "../../test/helpers/webLocks";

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
  code: "DDU",
  name,
  type: "Duel Deck",
  coveragePct: 100,
  mainBoard: [{ name: card, count: 60 }],
});

beforeEach(async () => {
  localStorage.clear();
  installFifoWebLocks();
  await resetSavedDeckLibraryForTests();
});

afterEach(() => {
  cleanup();
  uninstallWebLocks();
  vi.unstubAllGlobals();
});

it.each([
  ["failed to load", () => new Response("", { status: 503 })],
  ["did not name the set", () => new Response(JSON.stringify({
    DD1: { code: "DD1", name: "Duel Decks: Elves vs. Goblins", isOnlineOnly: false },
  }))],
])("finds and reuses an edited copy after the set list %s the first time", async (_when, failure) => {
  const user = userEvent.setup();
  const name = "[Pre-built] Elves vs. Inventors - Woodland Warriors (DDU)";
  const edited = JSON.stringify({ main: [{ name: "Island", count: 60 }], sideboard: [], format: "Freeform" });
  localStorage.setItem(STORAGE_KEY_PREFIX + name, edited);
  const requests: string[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    requests.push(url);
    if (url === "/set-list.json") {
      return requests.filter((request) => request === url).length === 1
        ? failure()
        : new Response(JSON.stringify({ DDU: { code: "DDU", name: "Duel Decks: Elves vs. Inventors", isOnlineOnly: false } }));
    }
    return url === "/decks.json"
      ? new Response(JSON.stringify({
        IngeniousMachinists_DDU: half("Ingenious Machinists", "Swamp"),
        WoodlandWarriors_DDU: half("Woodland Warriors", "Forest"),
      }))
      : new Response("", { status: 404 });
  }));
  const openDuelDecks = async () => {
    await user.click(await screen.findByRole("button", { name: /^Format:/ }));
    await user.click(await screen.findByRole("button", { name: /^Duel Decks/ }));
  };
  // The loaders keep what they loaded for the page's lifetime; each case starts without it.
  vi.resetModules();
  const { GameSetupPage } = await import("../GameSetupPage");
  const { usePreferencesStore } = await import("../../stores/preferencesStore");
  usePreferencesStore.setState({ lastFormat: "Commander" });
  render(<MemoryRouter initialEntries={["/setup"]}><GameSetupPage /></MemoryRouter>);

  // Untitled, a half would be looked up and saved under another name, so none is offered.
  await openDuelDecks();
  expect(await screen.findByText(/Could not load the preconstructed deck catalog/)).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: /^Play / })).not.toBeInTheDocument();
  await user.keyboard("{Escape}");
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

  await openDuelDecks();
  const play = await screen.findByRole("button", { name: /^Play Woodland Warriors/ });
  expect(play).toHaveAccessibleDescription(/Uses the copy saved in your decks/);
  await user.click(play);

  await waitFor(() => expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBe(name));
  expect(localStorage.getItem(STORAGE_KEY_PREFIX + name)).toBe(edited);
  expect(listSavedDeckNames()).toEqual([name]);
  expect(requests.filter((url) => url === "/decks.json")).toHaveLength(1);
});
