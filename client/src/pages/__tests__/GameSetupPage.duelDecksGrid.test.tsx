/**
 * The setup page's deck grid (`MyDecks`) and the published decks.
 *
 * Runs the real grid, deck catalog and catalog loader. The engine is stubbed: its
 * compatibility check here applies its best-of-three sideboard rule
 * (`deck_validation.rs::evaluate_deck_compatibility_summary`) and accepts everything else.
 */
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, expect, it, vi } from "vitest";

import { STORAGE_KEY_PREFIX, listSavedDeckNames } from "../../constants/storage";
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
vi.mock("../../services/deckCompatibility", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/deckCompatibility")>(),
  ...await import("../../test/helpers/sideboardRuleEngine"),
}));

const half = (name: string, card: string) => ({
  code: "DDF",
  name,
  type: "Duel Deck",
  coveragePct: 100,
  mainBoard: [{ name: card, count: 60 }],
});

const user = userEvent.setup();
let catalogOnline: boolean;

const elspeth = () => screen.queryByText("Elspeth vs. Tezzeret - Elspeth (DDF)");

async function renderSetup() {
  // The loader keeps a loaded catalog for the page's lifetime; each test starts without one.
  vi.resetModules();
  const { GameSetupPage } = await import("../GameSetupPage");
  const { usePreferencesStore } = await import("../../stores/preferencesStore");
  usePreferencesStore.setState({ lastFormat: "Freeform", lastPlayerCount: 2, lastMatchType: "Bo1" });
  render(<MemoryRouter initialEntries={["/setup"]}><GameSetupPage /></MemoryRouter>);
}

beforeEach(async () => {
  localStorage.clear();
  installFifoWebLocks();
  await resetSavedDeckLibraryForTests();
  catalogOnline = true;
  vi.stubGlobal("fetch", vi.fn(async (url: string) => {
    if (url === "/set-list.json") {
      return new Response(JSON.stringify({
        DDF: { code: "DDF", name: "Duel Decks: Elspeth vs. Tezzeret", isOnlineOnly: false },
        XXX: { code: "XXX", name: "Duel Decks: Fixture", isOnlineOnly: false },
      }));
    }
    return url === "/decks.json" && catalogOnline
      ? new Response(JSON.stringify({
        Elspeth_DDF: half("Elspeth", "Plains"),
        Tezzeret_DDF: half("Tezzeret", "Island"),
        // No published Duel Deck has a sideboard; this one shows what the engine accepts is listed.
        Sideboarded_XXX: { ...half("Sideboarded", "Swamp"), code: "XXX", sideBoard: [{ name: "Swamp", count: 15 }] },
      }))
      : new Response("", { status: 503 });
  }));
});

afterEach(() => {
  cleanup();
  uninstallWebLocks();
  vi.unstubAllGlobals();
});

it("offers a published half in best of one and not in best of three", async () => {
  localStorage.setItem(STORAGE_KEY_PREFIX + "Rival", JSON.stringify({
    main: [{ name: "Swamp", count: 60 }],
    sideboard: [{ name: "Swamp", count: 15 }],
    format: "Freeform",
  }));
  await renderSetup();
  await waitFor(() => expect(elspeth()).toBeInTheDocument());

  const bestOfThree = screen.getByRole("button", { name: "BO3" });
  await waitFor(() => expect(bestOfThree).toBeEnabled());
  await user.click(bestOfThree);
  await waitFor(() => expect(elspeth()).not.toBeInTheDocument());
  // The one published deck with a sideboard comes back once the engine has answered.
  await waitFor(() => expect(screen.getByText("Fixture - Sideboarded (XXX)")).toBeInTheDocument());
  expect(elspeth()).not.toBeInTheDocument();
  expect(screen.getAllByText("Rival").length).toBeGreaterThan(0);

  await user.click(screen.getByRole("button", { name: "BO1" }));
  await waitFor(() => expect(elspeth()).toBeInTheDocument());
});

it("fills the mounted grid once the catalog loads after a failure", async () => {
  catalogOnline = false;
  await renderSetup();
  const search = await screen.findByPlaceholderText(/search/i);
  const openDuelDecks = async () => {
    await user.click(await screen.findByRole("button", { name: /^Format:/ }));
    await user.click(await screen.findByRole("button", { name: /^Duel Decks/ }));
  };
  await openDuelDecks();
  expect(await screen.findByText(/Could not load the preconstructed deck catalog/)).toBeInTheDocument();
  await user.keyboard("{Escape}");
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
  expect(elspeth()).not.toBeInTheDocument();

  catalogOnline = true;
  await openDuelDecks();
  await screen.findByRole("button", { name: /^Play Elspeth/ });
  await user.keyboard("{Escape}");
  await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

  await waitFor(() => expect(elspeth()).toBeInTheDocument());
  // The same grid, with nothing saved.
  expect(search).toBeInTheDocument();
  expect(listSavedDeckNames()).toEqual([]);
});
