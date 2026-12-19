import { beforeEach, describe, expect, it, vi } from "vitest";

import { FORMAT_DEFAULTS } from "../../stores/multiplayerStore";
import { loadActiveGame, useGameStore } from "../../stores/gameStore";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { UNDECLARED_COMBO } from "../../types/bracketEstimate";
import { launchImportedDeck, parseImportedDeck, prepareImportedDeckLaunch } from "../deckImport";
import { captureParsedLaunchDeck } from "../deckSubmission";

const mocks = vi.hoisted(() => ({
  canonicalCardNames: vi.fn(),
  formatGate: vi.fn(),
  inferCommander: vi.fn(),
}));

vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({
    canonicalCardNames: mocks.canonicalCardNames,
    evaluateDeckFormatGate: mocks.formatGate,
  }),
}));

vi.mock("../engineRuntime", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../engineRuntime")>()),
  inferCommander: mocks.inferCommander,
}));

const ATRAXA = "Atraxa, Praetors' Voice";
const COMMANDER_LIST = `[Commander]\n1 ${ATRAXA}\n[Main]\n4 Plains`;
const PLAIN_LIST = "4 Lightning Bolt\n20 Mountain";
const PLAIN_ROWS = [{ name: "Lightning Bolt", count: 4 }, { name: "Mountain", count: 20 }];
const SEED_SEATS = [{ difficulty: "VeryEasy" as const, deckId: "saved:Other" }];

function launchedGameId(navigate: ReturnType<typeof vi.fn>): string {
  const [url] = navigate.mock.calls[0] as [string, unknown];
  return url.slice("/game/".length, url.indexOf("?"));
}

describe("deckImport", () => {
  beforeEach(() => {
    localStorage.clear();
    useGameStore.setState({ gameId: null });
    usePreferencesStore.setState({ aiSeats: SEED_SEATS });
    mocks.canonicalCardNames.mockReset().mockImplementation(async (names: string[]) => names.map(() => null));
    mocks.formatGate.mockReset().mockResolvedValue({ compatible: true, reasons: [] });
    mocks.inferCommander.mockReset().mockResolvedValue(null);
  });

  describe("parseImportedDeck", () => {
    it("replaces a typed name with the engine's canonical spelling", async () => {
      mocks.canonicalCardNames.mockImplementation(async (names: string[]) =>
        names.map((name) => (name === "lightning bolt" ? "Lightning Bolt" : null)),
      );
      expect((await parseImportedDeck("4 lightning bolt\n20 Mountain")).main).toEqual(PLAIN_ROWS);
    });

    it("marks the commander the engine infers for an unmarked list", async () => {
      mocks.inferCommander.mockResolvedValue(ATRAXA);
      const deck = await parseImportedDeck(`1 ${ATRAXA}\n99 Plains`);
      expect(deck.commander).toEqual([ATRAXA]);
      expect(deck.main).toEqual([{ name: "Plains", count: 99 }]);
    });

    it("keeps the list unmarked when inference rejects", async () => {
      mocks.inferCommander.mockRejectedValue(new Error("card database unavailable"));
      const deck = await parseImportedDeck(`1 ${ATRAXA}\n99 Plains`);
      expect(deck.commander).toBeUndefined();
      expect(deck.main).toEqual([{ name: ATRAXA, count: 1 }, { name: "Plains", count: 99 }]);
    });
  });

  describe("prepareImportedDeckLaunch", () => {
    it("reports a list with no cards without asking the gate", async () => {
      expect(await prepareImportedDeckLaunch("// just a comment", null)).toEqual({ type: "NoCards" });
      expect(mocks.formatGate).not.toHaveBeenCalled();
    });

    it.each([
      [COMMANDER_LIST, "Commander", { main_deck: ["Plains", "Plains", "Plains", "Plains"], commander: [ATRAXA] }],
      [PLAIN_LIST, "Standard", { main_deck: [...Array(4).fill("Lightning Bolt"), ...Array(20).fill("Mountain")] }],
    ])("takes the primary format the engine gate accepts (%#)", async (text, primary, request) => {
      const prepared = await prepareImportedDeckLaunch(text, null);
      expect(prepared).toMatchObject({ type: "Ready", format: primary });
      expect(mocks.formatGate).toHaveBeenCalledOnce();
      expect(mocks.formatGate).toHaveBeenCalledWith(expect.objectContaining({
        ...request,
        selected_format: primary,
        selected_match_type: "Bo1",
        player_count: 2,
      }));
    });

    it.each([
      [COMMANDER_LIST, "FreeformCommander"],
      [PLAIN_LIST, "Freeform"],
    ])("falls back when the engine gate rejects the primary (%#)", async (text, fallback) => {
      mocks.formatGate.mockResolvedValue({ compatible: false, reasons: ["Deck has 24 cards; Standard requires at least 60."] });
      expect(await prepareImportedDeckLaunch(text, null)).toMatchObject({ type: "Ready", format: fallback });
    });

    it("refuses a card count too large to expand, before the gate is asked", async () => {
      await expect(prepareImportedDeckLaunch("1500 Plains\n\nSideboard\n501 Island", null)).rejects.toThrow("at most 2000 cards");
      expect(mocks.formatGate).not.toHaveBeenCalled();

      expect(await prepareImportedDeckLaunch("60 Plains", null)).toMatchObject({ type: "Ready", format: "Standard" });
      expect(mocks.formatGate).toHaveBeenCalledOnce();
    });

    it.each([
      ["Freeform" as const, ["Freeform"]],
      [null, []],
    ])("infers a commander under the requested format (%s)", async (requested, format) => {
      await prepareImportedDeckLaunch(`1 ${ATRAXA}\n99 Plains`, requested);
      expect(mocks.inferCommander).toHaveBeenCalledExactlyOnceWith(
        [{ name: ATRAXA, count: 1 }, { name: "Plains", count: 99 }],
        ...format,
      );
    });

    it("keeps an explicit format without asking the gate", async () => {
      mocks.formatGate.mockImplementation(() => {
        throw new Error("the gate must not be asked");
      });
      const prepared = await prepareImportedDeckLaunch(PLAIN_LIST, "Modern");
      expect(prepared).toMatchObject({ type: "Ready", format: "Modern" });
      expect(prepared.type === "Ready" && prepared.deck.main).toEqual(PLAIN_ROWS);
      expect(mocks.formatGate).not.toHaveBeenCalled();
    });
  });

  describe("launchImportedDeck", () => {
    const deck = { main: PLAIN_ROWS, sideboard: [] };

    it("writes the game's pointer seats and never the aiSeats preferences", () => {
      const navigate = vi.fn();
      const launchDeck = captureParsedLaunchDeck(deck);
      launchImportedDeck(navigate, { deck: launchDeck, format: "Standard", difficulty: "Hard", opponent: "Random" });

      const id = launchedGameId(navigate);
      const formatConfig = FORMAT_DEFAULTS.Standard;
      expect(loadActiveGame()).toEqual({
        id,
        mode: "ai",
        formatConfig,
        difficulty: "Hard",
        aiSeats: [{ difficulty: "Hard", deckId: null }],
      });
      expect(navigate).toHaveBeenCalledOnce();
      expect(navigate).toHaveBeenCalledWith(
        `/game/${id}?mode=ai&difficulty=Hard&format=Standard&players=2&match=bo1`,
        {
          state: {
            formatConfig,
            freshAiGameId: id,
            aiSeats: [{ difficulty: "Hard", deckId: null }],
            launchDeck,
          },
        },
      );
      expect(usePreferencesStore.getState().aiSeats).toEqual(SEED_SEATS);
    });

    it("seats one opponent for Commander and carries a pinned deck", () => {
      const navigate = vi.fn();
      expect(FORMAT_DEFAULTS.Commander.max_players).toBeGreaterThan(2);
      launchImportedDeck(navigate, {
        deck: captureParsedLaunchDeck(deck),
        format: "Commander",
        difficulty: "Easy",
        opponent: "precon:x",
      });

      expect(navigate.mock.calls[0][0]).toContain("&players=2&");
      expect(loadActiveGame()?.aiSeats).toEqual([{ difficulty: "Easy", deckId: "precon:x" }]);
      expect(loadActiveGame()?.formatConfig).toEqual(FORMAT_DEFAULTS.Commander);
      expect(usePreferencesStore.getState().aiSeats).toEqual(SEED_SEATS);
    });
  });

  describe("captureParsedLaunchDeck", () => {
    it("snapshots the list in memory with no library name, bracket or combo declaration", () => {
      const deck = { main: PLAIN_ROWS, sideboard: [] };
      const keys = Object.keys(localStorage).sort();
      const snapshot = captureParsedLaunchDeck(deck);
      expect(snapshot).toEqual({
        name: null,
        parsedDeck: deck,
        bracket: null,
        combo: UNDECLARED_COMBO,
        presentation: {},
      });
      expect(snapshot.parsedDeck).toBe(deck);
      expect(Object.keys(localStorage).sort()).toEqual(keys);
    });
  });
});
