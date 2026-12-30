/**
 * GameSetupPage — the deck-played timestamp write must not turn a busy saved-deck
 * library into a stalled or crashed start. `handleStart` fires it through
 * `withSavedDeckLibraryOrSkip(..., "run-unguarded")` and never awaits or catches
 * the result, so a busy library has to end in a skip, never in a rejection.
 */
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { MemoryRouter, Route, Routes, useLocation } from "react-router";

import { ACTIVE_DECK_KEY, DECK_METADATA_KEY, STORAGE_KEY_PREFIX } from "../../constants/storage";
import * as savedDeckTransaction from "../../services/savedDeckTransaction";
import { LOCK_WAIT_TIMEOUT_MS, setSavedDeckTxnLockWaitForTests } from "../../services/savedDeckTransaction";
import {
  installFifoWebLocks,
  resetSavedDeckLibraryForTests,
  uninstallWebLocks,
} from "../../test/helpers/webLocks";
import { GameSetupPage } from "../GameSetupPage";

vi.mock("../../components/menu/MenuParticles", () => ({ MenuParticles: () => null }));
vi.mock("../../hooks/useCardImage", () => ({
  useCardImage: () => ({ src: null, isLoading: false }),
}));
vi.mock("../../audio/useAudioContext", () => ({ useAudioContext: () => undefined }));
vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ warmCardDatabase: () => Promise.resolve() }),
}));
vi.mock("../../components/menu/MyDecks", async () => {
  const actual = await vi.importActual<typeof import("../../components/menu/MyDecks")>(
    "../../components/menu/MyDecks",
  );
  return { ...actual, MyDecks: () => null };
});
vi.mock("../../hooks/useDecks", async () => {
  const actual = await vi.importActual<typeof import("../../hooks/useDecks")>(
    "../../hooks/useDecks",
  );
  return { ...actual, useDecks: () => ({ decks: null, status: "success" as const }) };
});
vi.mock("../../services/deckCompatibility", () => ({
  evaluateDeckCompatibilityBatch: vi.fn().mockResolvedValue({}),
}));
vi.mock("../../hooks/useBracketEstimate", () => ({
  useBracketEstimate: () => ({ estimate: null, loading: false, unsupported: false }),
}));
vi.mock("../../hooks/useSetSymbols", () => ({ useSetSymbol: () => null }));
vi.mock("../../stores/cardDataStore", () => {
  const store = (selector: (state: { status: string }) => unknown) => selector({ status: "ready" });
  store.getState = () => ({ warm: vi.fn().mockResolvedValue(undefined) });
  return { useCardDataStore: store };
});
// The Start button is gated on the AI seats having at least one legal deck.
vi.mock("../../components/menu/AiOpponentConfig", () => ({
  AiOpponentConfig: ({
    onCandidateCountChange,
  }: {
    onCandidateCountChange: (count: number) => void;
  }) => {
    onCandidateCountChange(1);
    return null;
  },
}));

function GameRouteProbe() {
  const location = useLocation();
  return <div data-testid="nav-state">{JSON.stringify((location.state as unknown) ?? null)}</div>;
}

function renderSetup() {
  return render(
    <MemoryRouter initialEntries={["/game-setup"]}>
      <Routes>
        <Route path="/game-setup" element={<GameSetupPage />} />
        <Route path="/game/:id" element={<GameRouteProbe />} />
      </Routes>
    </MemoryRouter>,
  );
}

beforeEach(async () => {
  installFifoWebLocks();
  await resetSavedDeckLibraryForTests(); // clears localStorage; seed the deck after
  localStorage.setItem(
    STORAGE_KEY_PREFIX + "My Deck",
    JSON.stringify({ main: [{ name: "Island", count: 100 }], sideboard: [] }),
  );
  localStorage.setItem(ACTIVE_DECK_KEY, "My Deck");
});

afterEach(() => {
  uninstallWebLocks();
  cleanup();
});

describe("GameSetupPage — deck-played tracking under a busy saved-deck library", () => {
  it("starts the match immediately, without waiting on or rejecting from the deck-played write", async () => {
    let releaseHolder!: () => void;
    const held = new Promise<void>((resolve) => {
      releaseHolder = resolve;
    });
    // Hold the library lock directly: withSavedDeckLibrary first reads an IndexedDB
    // generation under a 1 s bound, which a busy machine can overrun.
    const lockName = "phase-saved-deck-library";
    const holder = navigator.locks.request(lockName, { mode: "exclusive" }, () => held);
    // The write's real lock-wait timeout, run on fake timers.
    setSavedDeckTxnLockWaitForTests(null);
    const write = vi.spyOn(savedDeckTransaction, "withSavedDeckLibraryOrSkip");

    try {
      renderSetup();
      const start = await screen.findByRole("button", { name: /Start Match/i });
      vi.useFakeTimers();
      fireEvent.click(start);

      // The match has started while the write is still queued behind the holder.
      expect(screen.getByTestId("nav-state")).toBeInTheDocument();
      expect(await navigator.locks.query()).toMatchObject({
        held: [{ name: lockName }],
        pending: [{ name: lockName }],
      });

      await vi.advanceTimersByTimeAsync(LOCK_WAIT_TIMEOUT_MS);

      // The timeout took the write out of the queue although the holder keeps the lock.
      const after = await navigator.locks.query();
      expect(after.held).toHaveLength(1);
      expect(after.pending).toHaveLength(0);
      await expect(write.mock.results[0]?.value).resolves.toEqual({ status: "skipped", reason: "lock-timeout" });
      expect(localStorage.getItem(DECK_METADATA_KEY) ?? "").not.toContain("lastPlayedAt");
    } finally {
      vi.useRealTimers();
      releaseHolder();
      await holder;
      write.mockRestore();
    }
  });

  it("writes the started deck's last-played time in that transaction", async () => {
    // The body runs here without the lock or its IndexedDB read, whose 1 s limit a busy
    // machine can overrun: what the write records is under test, not the library.
    vi.spyOn(savedDeckTransaction, "withSavedDeckLibraryOrSkip").mockImplementationOnce(
      async (body) => ({ status: "committed", value: await body({} as savedDeckTransaction.SavedDeckTxn) }),
    );

    const user = userEvent.setup();
    renderSetup();
    await user.click(screen.getByRole("button", { name: /Start Match/i }));

    await vi.waitFor(() => expect(
      JSON.parse(localStorage.getItem(DECK_METADATA_KEY) ?? "{}")["My Deck"]?.lastPlayedAt,
    ).toEqual(expect.any(Number)));
    vi.mocked(savedDeckTransaction.withSavedDeckLibraryOrSkip).mockRestore();
  });
});
