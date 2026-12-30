/**
 * GameSetupPage: the Duel Decks tile sets up one half against the other.
 *
 * Asserts on what a started game reads: the active deck, the format in the URL and
 * the AI seat in the resume pointer.
 */
import { cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter, Route, Routes, useLocation } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { ACTIVE_DECK_KEY, STORAGE_KEY_PREFIX } from "../../constants/storage";
import type { DeckMap } from "../../hooks/useDecks";
import { loadActiveGame } from "../../services/gamePersistence";
import { withSavedDeckLibrary } from "../../services/savedDeckTransaction";
import { AI_DECK_RANDOM, usePreferencesStore } from "../../stores/preferencesStore";
import {
  installFifoWebLocks,
  resetSavedDeckLibraryForTests,
  uninstallWebLocks,
} from "../../test/helpers/webLocks";
import { GameSetupPage } from "../GameSetupPage";

const decks: DeckMap = {
  Elves_DD1: {
    code: "DD1",
    name: "Elves",
    product: "Elves vs. Goblins",
    type: "Duel Deck",
    releaseDate: "2007-11-16",
    coveragePct: 100,
    mainBoard: [{ name: "Forest", count: 60 }],
  },
  Goblins_DD1: {
    code: "DD1",
    name: "Goblins",
    product: "Elves vs. Goblins",
    type: "Duel Deck",
    releaseDate: "2007-11-16",
    coveragePct: 98,
    mainBoard: [{ name: "Mountain", count: 60 }],
  },
};

vi.mock("../../hooks/useDecks", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../hooks/useDecks")>(),
  useDecks: () => ({ decks, status: "success" as const }),
}));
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

function LocationProbe() {
  return <div data-testid="game-route">{useLocation().search}</div>;
}

function renderSetup() {
  return render(
    <MemoryRouter initialEntries={["/setup"]}>
      <Routes>
        <Route path="/setup" element={<GameSetupPage />} />
        <Route path="/game/:id" element={<LocationProbe />} />
      </Routes>
    </MemoryRouter>,
  );
}

const user = userEvent.setup();

async function openDuelDecks() {
  await user.click(await screen.findByRole("button", { name: /^Format:/ }));
  await user.click(await screen.findByRole("button", { name: /^Duel Decks/ }));
  expect(await screen.findByRole("dialog", { name: "Duel Decks" })).toHaveTextContent(/^Match Setup/);
}

async function pick(name: string) {
  await openDuelDecks();
  await user.click(screen.getByRole("button", { name: new RegExp(`^Play ${name}`) }));
}

beforeEach(async () => {
  localStorage.clear();
  installFifoWebLocks();
  await resetSavedDeckLibraryForTests();
  usePreferencesStore.setState({
    aiSeats: [{ difficulty: "Medium", deckId: AI_DECK_RANDOM }],
    cedhMode: false,
    lastFormat: "Commander",
    lastPlayerCount: 4,
    lastMatchType: "Bo1",
  });
});

afterEach(() => {
  cleanup();
  uninstallWebLocks();
});

describe("GameSetupPage Duel Decks", () => {
  it("starts the picked half against the other half, two players, Freeform", async () => {
    renderSetup();
    await pick("Elves");

    await screen.findByRole("button", { name: /^Format: Freeform/ });
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());
    expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBe("[Pre-built] Elves vs. Goblins - Elves (DD1)");
    expect(JSON.parse(localStorage.getItem(`${STORAGE_KEY_PREFIX}[Pre-built] Elves vs. Goblins - Elves (DD1)`) ?? "{}").main)
      .toEqual([{ name: "Forest", count: 60 }]);

    await user.click(screen.getByRole("button", { name: /^Start Match/ }));
    const search = (await screen.findByTestId("game-route")).textContent;
    expect(search).toContain("format=Freeform");
    expect(search).toContain("players=2");
    expect(loadActiveGame()?.aiSeats).toEqual([{ difficulty: "Medium", deckId: "precon:Goblins_DD1" }]);
  });

  it("swaps sides when the other half is picked next", async () => {
    renderSetup();
    await pick("Elves");
    await waitFor(() => expect(usePreferencesStore.getState().aiSeats[0].deckId).toBe("precon:Goblins_DD1"));
    await waitFor(() => expect(screen.queryByRole("dialog")).not.toBeInTheDocument());

    await pick("Goblins");

    await waitFor(() => expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBe("[Pre-built] Elves vs. Goblins - Goblins (DD1)"));
    expect(usePreferencesStore.getState().aiSeats[0].deckId).toBe("precon:Elves_DD1");
  });

  it("pins the AI to the published list even when the player holds a copy of that half", async () => {
    localStorage.setItem(
      `${STORAGE_KEY_PREFIX}Elves vs. Goblins - Goblins (DD1)`,
      JSON.stringify({ main: [{ name: "Island", count: 60 }], sideboard: [], format: "Standard" }),
    );
    renderSetup();
    await pick("Elves");

    await waitFor(() => expect(usePreferencesStore.getState().aiSeats[0].deckId).toBe("precon:Goblins_DD1"));
  });

  it("plays the player's edited copy of a deck picked before, and says so in the picker", async () => {
    const key = `${STORAGE_KEY_PREFIX}[Pre-built] Elves vs. Goblins - Elves (DD1)`;
    const edited = JSON.stringify({ main: [{ name: "Island", count: 60 }], sideboard: [] });
    localStorage.setItem(key, edited);
    renderSetup();
    await openDuelDecks();
    const play = screen.getByRole("button", { name: /^Play Elves/ });
    expect(play).toHaveAccessibleDescription(/Uses the copy saved in your decks, with any changes you made/);
    await user.click(play);

    await waitFor(() => expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBe("[Pre-built] Elves vs. Goblins - Elves (DD1)"));
    expect(localStorage.getItem(key)).toBe(edited);
  });

  it("shows a copy saved while the pick waited, and plays it only once picked again", async () => {
    const name = "[Pre-built] Elves vs. Goblins - Elves (DD1)";
    const other = JSON.stringify({ main: [{ name: "Island", count: 60 }], sideboard: [] });
    renderSetup();
    let release = () => {};
    const holder = withSavedDeckLibrary(async () => {
      await new Promise<void>((resolve) => { release = resolve; });
      // What a second tab's import under this name writes while it holds the library.
      localStorage.setItem(STORAGE_KEY_PREFIX + name, other);
    });
    await vi.waitFor(async () => expect((await navigator.locks.query()).held).toHaveLength(1));

    await openDuelDecks();
    const play = screen.getByRole("button", { name: /^Play Elves/ });
    expect(play).toHaveAccessibleDescription("Elves vs. Goblins");
    await user.click(play);
    await vi.waitFor(async () => expect((await navigator.locks.query()).pending).toHaveLength(1));
    release();
    await holder;

    await waitFor(() => expect(play).toHaveAccessibleDescription(/Uses the copy saved in your decks/));
    expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBeNull();
    expect(usePreferencesStore.getState().aiSeats[0].deckId).toBe(AI_DECK_RANDOM);
    expect(usePreferencesStore.getState().lastFormat).toBe("Commander");

    await user.click(play);
    await waitFor(() => expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBe(name));
    expect(localStorage.getItem(STORAGE_KEY_PREFIX + name)).toBe(other);
  });

  it.each([
    ["the picker was closed", async () => { await user.keyboard("{Escape}"); }],
    ["the page was left", async (unmount: () => void) => { unmount(); }],
  ])("drops a pick whose save finishes after %s", async (_when, leave) => {
    const { unmount } = renderSetup();
    let release = () => {};
    const holder = withSavedDeckLibrary(() => new Promise<void>((resolve) => { release = resolve; }));
    await vi.waitFor(async () => expect((await navigator.locks.query()).held).toHaveLength(1));

    await pick("Elves");
    await vi.waitFor(async () => expect((await navigator.locks.query()).pending).toHaveLength(1));
    await leave(unmount);
    release();
    await holder;

    // The save itself still lands; what must not happen is the late selection.
    await waitFor(() =>
      expect(localStorage.getItem(`${STORAGE_KEY_PREFIX}[Pre-built] Elves vs. Goblins - Elves (DD1)`)).not.toBeNull());
    await vi.waitFor(async () => expect((await navigator.locks.query()).held).toHaveLength(0));
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(localStorage.getItem(ACTIVE_DECK_KEY)).toBeNull();
    expect(usePreferencesStore.getState().aiSeats[0].deckId).toBe(AI_DECK_RANDOM);
    expect(usePreferencesStore.getState().lastFormat).toBe("Commander");
  });
});
