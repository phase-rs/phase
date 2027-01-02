import { beforeEach, describe, expect, it, vi } from "vitest";
import { renderHook, waitFor } from "@testing-library/react";

import type { DeckCompatibilityResult } from "../deckCompatibility";
import type { ParsedDeck } from "../deckParser";
import { evaluateDeckCompatibility } from "../deckCompatibility";
import {
  buildLegalAiDeckCatalog,
  candidateDeclarations,
  candidateSeatDeck,
  submitCandidateSeatDeck,
  catalogRequestKey,
  filterByBracket,
  useAiDeckCatalog,
  useSettledAiCatalog,
  type AiDeckCandidate,
  type UseAiDeckCatalogResult,
} from "../aiDeckCatalog";
import { buildDeckCatalog } from "../deckCatalog";
import { getCachedFeed, getDeckFeedOrigin, listSubscriptions } from "../feedService";
import { estimateDeckBracket, type BracketEstimateOutcome } from "../bracketEstimate";
import { loadPreconDeckMap } from "../../hooks/useDecks";
import { topRandomDeckPool } from "../randomDeckSelection";
import { DECKS_CHANGED_EVENT, FEED_DECK_ORIGINS_KEY, STORAGE_KEY_PREFIX } from "../../constants/storage";
import { BUNDLED_CEDH_DECKS } from "../../data/cedhDecks";
import { CEDH_BRACKET } from "../cedhLock";
import type { BracketEstimate } from "../../types/bracket";

vi.mock("../deckCompatibility", () => ({
  evaluateDeckCompatibility: vi.fn(),
}));

vi.mock("../bracketEstimate", () => ({
  estimateDeckBracket: vi.fn(),
}));

/** Stub the bracket service so `resolveBracket` receives the given estimate. */
function stubBracketEstimate(estimate: BracketEstimate | null): void {
  vi.mocked(estimateDeckBracket).mockResolvedValue(
    estimate ? { kind: "estimate", estimate } : { kind: "no-commander" },
  );
}

function stubBracketOutcome(outcome: BracketEstimateOutcome): void {
  vi.mocked(estimateDeckBracket).mockResolvedValue(outcome);
}

vi.mock("../feedService", () => ({
  feedDeckToParsedDeck: vi.fn((deck: { main: ParsedDeck["main"]; sideboard?: ParsedDeck["sideboard"]; commander?: ParsedDeck["commander"] }) => ({
    main: deck.main,
    sideboard: deck.sideboard ?? [],
    commander: deck.commander,
  })),
  getCachedFeed: vi.fn(),
  getDeckFeedOrigin: vi.fn(),
  listSubscriptions: vi.fn(),
}));

vi.mock("../../hooks/useDecks", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../hooks/useDecks")>(),
  loadPreconDeckMap: vi.fn(),
}));

function deck(firstCard: string, commander?: string): ParsedDeck {
  return {
    main: [{ count: 1, name: firstCard }],
    sideboard: [],
    commander: commander ? [commander] : undefined,
  };
}

function compatibility(legal: boolean): DeckCompatibilityResult {
  return {
    standard: { compatible: legal, reasons: [] },
    commander: { compatible: legal, reasons: [] },
    bo3_ready: true,
    unknown_cards: [],
    selected_format_compatible: legal,
    selected_format_reasons: legal ? [] : ["Illegal"],
    color_identity: [],
    color_distribution: [],
    coverage: { total_unique: 10, supported_unique: 9, unsupported_cards: [] },
  };
}

function saveDeck(name: string, parsed: ParsedDeck): void {
  localStorage.setItem(STORAGE_KEY_PREFIX + name, JSON.stringify(parsed));
}

beforeEach(() => {
  localStorage.clear();
  vi.mocked(listSubscriptions).mockReturnValue([]);
  vi.mocked(getCachedFeed).mockReturnValue(null);
  vi.mocked(getDeckFeedOrigin).mockReturnValue(null);
  vi.mocked(loadPreconDeckMap).mockResolvedValue(null);
  vi.mocked(evaluateDeckCompatibility).mockImplementation(async (parsed) =>
    compatibility(parsed.main[0]?.name !== "Illegal Starter")
  );
  // Default: no estimate available, so untagged decks stay null. Tests that
  // exercise the estimate fallback override this via `stubBracketEstimate`.
  stubBracketEstimate(null);
});

describe("buildLegalAiDeckCatalog", () => {
  it("keeps catalog compatibility checks serial so setup cannot flood the engine worker", async () => {
    saveDeck("First", deck("First Card"));
    saveDeck("Second", deck("Second Card"));
    saveDeck("Third", deck("Third Card"));
    let activeChecks = 0;
    let maximumActiveChecks = 0;
    vi.mocked(evaluateDeckCompatibility).mockImplementation(async () => {
      activeChecks += 1;
      maximumActiveChecks = Math.max(maximumActiveChecks, activeChecks);
      await new Promise<void>((resolve) => setTimeout(resolve, 0));
      activeChecks -= 1;
      return compatibility(true);
    });

    const catalog = await buildLegalAiDeckCatalog({
      selectedFormat: "Standard",
      selectedMatchType: "Bo1",
    });

    expect(maximumActiveChecks).toBe(1);
    expect(catalog.candidates.map((candidate) => candidate.id)).toEqual([
      "saved:First",
      "saved:Second",
      "saved:Third",
    ]);
  });

  it("returns the complete raw universe as allCandidates alongside the legal candidates", async () => {
    saveDeck("Legal Deck", deck("Legal Card"));
    saveDeck("Illegal Deck", deck("Illegal Starter"));

    const catalog = await buildLegalAiDeckCatalog({
      selectedFormat: "Standard",
      selectedMatchType: "Bo1",
    });

    // Draws, counts, and display use the legal universe only.
    expect(catalog.candidates.map((candidate) => candidate.id)).toEqual(["saved:Legal Deck"]);
    // Group toggles clear overrides against the raw universe: the illegal
    // saved deck and the Commander-only bundled decks are unlisted for
    // Standard, but an override on one must not survive a folder toggle.
    const rawIds = catalog.allCandidates.map((candidate) => candidate.id);
    expect(rawIds).toContain("saved:Legal Deck");
    expect(rawIds).toContain("saved:Illegal Deck");
    expect(rawIds).toContain("precon:BundledCedh_HeliodBallista_Demo");
  });

  it("includes legal saved Pauper Commander user decks", async () => {
    saveDeck("PDH Legal", deck("Command Tower", "Murmuring Mystic"));

    const catalog = await buildLegalAiDeckCatalog({
      selectedFormat: "PauperCommander",
      selectedMatchType: "Bo1",
    });

    expect(catalog.candidates.map((candidate) => candidate.id)).toContain("saved:PDH Legal");
    expect(evaluateDeckCompatibility).toHaveBeenCalledWith(
      expect.objectContaining({ commander: ["Murmuring Mystic"] }),
      { selectedFormat: "PauperCommander", selectedMatchType: "Bo1", summaryOnly: true },
    );
  });

  it("validates Horde survivor candidates against the picked challenge with no format tag", async () => {
    saveDeck("EDH Deck", deck("EDH Card", "EDH Commander"));
    saveDeck("Constructed Deck", deck("Constructed Card"));
    // The engine answers the picked challenge's survivor verdict per
    // candidate (here scripted: only the EDH-shaped deck fits Sauron).
    vi.mocked(evaluateDeckCompatibility).mockImplementation(async (parsed) =>
      compatibility(parsed.main[0]?.name === "EDH Card")
    );

    const catalog = await buildLegalAiDeckCatalog({
      selectedMatchType: "Bo1",
      selectedChallengeDeck: "SauronHorde",
    });

    // The request contract: no format tag (unrestricted pool), challenge set.
    expect(evaluateDeckCompatibility).toHaveBeenCalledWith(
      expect.anything(),
      {
        selectedFormat: undefined,
        selectedMatchType: "Bo1",
        selectedChallengeDeck: "SauronHorde",
        summaryOnly: true,
      },
    );
    // Only the survivor-compatible candidate survives.
    expect(catalog.candidates.map((candidate) => candidate.id)).toContain("saved:EDH Deck");
    expect(catalog.candidates.map((candidate) => candidate.id)).not.toContain("saved:Constructed Deck");
    // Scans for different challenges must not share a request key.
    expect(catalogRequestKey(null, "Bo1", "SauronHorde")).not.toBe(
      catalogRequestKey(null, "Bo1", "CybermanHorde"),
    );
  });

  it("dedupes mirrored feed decks while preserving same-name decks from distinct feeds", async () => {
    saveDeck("Mirrored Deck", deck("Mirrored Card"));
    localStorage.setItem(FEED_DECK_ORIGINS_KEY, JSON.stringify({ "Mirrored Deck": "feed-a" }));
    vi.mocked(listSubscriptions).mockReturnValue([
      { sourceId: "feed-a", url: "feed-a.json", type: "remote", subscribedAt: 0, lastRefreshedAt: 0, lastVersion: 1 },
      { sourceId: "feed-b", url: "feed-b.json", type: "remote", subscribedAt: 0, lastRefreshedAt: 0, lastVersion: 1 },
      { sourceId: "starter", url: "starter.json", type: "bundled", subscribedAt: 0, lastRefreshedAt: 0, lastVersion: 1 },
    ]);
    vi.mocked(getCachedFeed).mockImplementation((feedId) => {
      if (feedId === "feed-a") {
        return {
          id: "feed-a",
          name: "Feed A",
          version: 1,
          updated: "2026-05-06T00:00:00Z",
          decks: [
            { name: "Mirrored Deck", colors: [], main: deck("Mirrored Card").main, sideboard: [] },
            { name: "Same Name", colors: [], main: deck("Feed A Card").main, sideboard: [] },
          ],
        };
      }
      if (feedId === "feed-b") {
        return {
          id: "feed-b",
          name: "Feed B",
          version: 1,
          updated: "2026-05-06T00:00:00Z",
          decks: [
            { name: "Same Name", colors: [], main: deck("Feed B Card").main, sideboard: [] },
          ],
        };
      }
      return {
        id: "starter",
        name: "Starter",
        version: 1,
        updated: "2026-05-06T00:00:00Z",
        decks: [
          { name: "Illegal Starter", colors: [], main: deck("Illegal Starter").main, sideboard: [] },
        ],
      };
    });

    const catalog = await buildLegalAiDeckCatalog({
      selectedFormat: "Standard",
      selectedMatchType: "Bo1",
    });
    const ids = catalog.candidates.map((candidate) => candidate.id);

    expect(ids).toContain("saved:Mirrored Deck");
    expect(ids).not.toContain("feed:feed-a:Mirrored Deck");
    expect(ids).toContain("feed:feed-a:Same Name");
    expect(ids).toContain("feed:feed-b:Same Name");
    expect(ids).not.toContain("feed:starter:Illegal Starter");
  });

  it("checks legality for same-format Starter Decks before adding them to the AI pool", async () => {
    vi.mocked(listSubscriptions).mockReturnValue([
      { sourceId: "starter-decks", url: "/feeds/starter-decks.json", type: "bundled", subscribedAt: 0, lastRefreshedAt: 0, lastVersion: 1 },
    ]);
    vi.mocked(getCachedFeed).mockReturnValue({
      id: "starter-decks",
      name: "Starter Decks",
      format: "standard",
      version: 1,
      updated: "2026-05-06T00:00:00Z",
      decks: [
        { name: "Illegal Starter", colors: [], main: deck("Illegal Starter").main, sideboard: [] },
      ],
    });

    const catalog = await buildLegalAiDeckCatalog({
      selectedFormat: "Standard",
      selectedMatchType: "Bo1",
    });

    expect(catalog.candidates.map((candidate) => candidate.id)).not.toContain(
      "feed:starter-decks:Illegal Starter",
    );
    expect(evaluateDeckCompatibility).toHaveBeenCalledWith(
      expect.objectContaining({ main: [{ count: 1, name: "Illegal Starter" }] }),
      { selectedFormat: "Standard", selectedMatchType: "Bo1", summaryOnly: true },
    );
  });

  it("surfaces null bracket on user-saved decks without a tag", async () => {
    saveDeck("Untagged Commander", deck("Sol Ring", "Atraxa, Praetors' Voice"));

    const catalog = await buildLegalAiDeckCatalog({
      selectedFormat: "Commander",
      selectedMatchType: "Bo1",
    });

    const candidate = catalog.candidates.find((c) => c.id === "saved:Untagged Commander");
    expect(candidate?.bracket).toBeNull();
  });

  it("surfaces the persisted bracket on user-saved decks", async () => {
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Tagged Commander",
      JSON.stringify({
        main: [{ count: 1, name: "Sol Ring" }],
        sideboard: [],
        commander: ["Atraxa, Praetors' Voice"],
        bracket: 4,
      }),
    );

    const catalog = await buildLegalAiDeckCatalog({
      selectedFormat: "Commander",
      selectedMatchType: "Bo1",
    });

    const candidate = catalog.candidates.find((c) => c.id === "saved:Tagged Commander");
    expect(candidate?.bracket).toBe(4);
    expect(candidate?.declaredBracket).toBe(4);
  });

  it("falls back to the engine bracket estimate for untagged Commander decks", async () => {
    // The bug: untagged decks (feed decks, untagged precons, most saved decks)
    // surfaced as `bracket: null` and were excluded by every bracket filter,
    // collapsing the AI pool to "Random (0)". The fix resolves the bracket
    // from the engine's computed estimate when no manual tag exists.
    saveDeck("Estimated Commander", deck("Sol Ring", "Atraxa, Praetors' Voice"));
    stubBracketEstimate({ tier: "optimized" } as BracketEstimate);

    const catalog = await buildLegalAiDeckCatalog({
      selectedFormat: "Commander",
      selectedMatchType: "Bo1",
    });

    const candidate = catalog.candidates.find((c) => c.id === "saved:Estimated Commander");
    expect(candidate?.bracket).toBe(4); // "optimized" → 4
    // The estimate only filters the pool; the seat stays undeclared.
    expect(candidate?.declaredBracket).toBeNull();
  });

  it("leaves an untagged deck null when card data is unavailable", async () => {
    saveDeck("Unavailable Commander", deck("Sol Ring", "Atraxa, Praetors' Voice"));
    stubBracketOutcome({ kind: "card-data-unavailable", reason: "database load failed" });

    const catalog = await buildLegalAiDeckCatalog({
      selectedFormat: "Commander",
      selectedMatchType: "Bo1",
    });

    const candidate = catalog.candidates.find((c) => c.id === "saved:Unavailable Commander");
    expect(candidate?.bracket).toBeNull();
  });

  it("prefers an explicit bracket tag over the engine estimate", async () => {
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Tagged Over Estimate",
      JSON.stringify({
        main: [{ count: 1, name: "Sol Ring" }],
        sideboard: [],
        commander: ["Atraxa, Praetors' Voice"],
        bracket: 2,
      }),
    );
    stubBracketEstimate({ tier: "cedh" } as BracketEstimate);

    const catalog = await buildLegalAiDeckCatalog({
      selectedFormat: "Commander",
      selectedMatchType: "Bo1",
    });

    const candidate = catalog.candidates.find((c) => c.id === "saved:Tagged Over Estimate");
    // Human-declared bracket 2 wins; the cEDH (5) estimate is not consulted.
    expect(candidate?.bracket).toBe(2);
  });

  it("validates Commander precons through the engine's compatibility check (banned cards filtered)", async () => {
    // CR 903 + Commander Rules Committee ban list: precons MUST be validated.
    // WotC ships precons whose contents are later banned (Jeweled Lotus,
    // Mana Crypt, Dockside Extortionist in 2024+) without curating the
    // precon lists, so a precon short-circuit lets AI opponents auto-pick
    // banned-card decks. The catalog has no rules authority — the engine does.
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      secrets: {
        code: "SOS",
        name: "Secrets of Strixhaven",
        type: "Commander Deck",
        coveragePct: 100,
        mainBoard: deck("Precon Legal Card").main,
        commander: [{ count: 1, name: "Zimone, Mystery Unraveler" }],
      },
      starter: {
        code: "STD",
        name: "Illegal Starter",
        type: "Starter",
        coveragePct: 100,
        mainBoard: deck("Illegal Starter").main,
      },
    });

    const catalog = await buildLegalAiDeckCatalog({
      selectedFormat: "Commander",
      selectedMatchType: "Bo1",
    });
    const ids = catalog.candidates.map((candidate) => candidate.id);

    // Legal precon kept; a product line the client does not offer
    // (`type: "Starter"`) is filtered before the engine check by `preconFormat`.
    expect(ids).toContain("precon:secrets");
    expect(ids).not.toContain("precon:starter");

    // The legal precon's contents are routed through `evaluateDeckCompatibility`
    // — proving the engine ban-list check is consulted for precons.
    expect(evaluateDeckCompatibility).toHaveBeenCalledWith(
      expect.objectContaining({ commander: ["Zimone, Mystery Unraveler"] }),
      { selectedFormat: "Commander", selectedMatchType: "Bo1", summaryOnly: true },
    );
  });

  it("keeps Commander-tagged decks in the AI pool for Archenemy Commander", async () => {
    // Discord report (Vesperbat): Archenemy Commander solo games "don't
    // fire". The knownFormat pre-filter compared exact format strings, so
    // every Commander precon and Commander-tagged saved deck was dropped
    // before the engine compatibility check — collapsing the AI pool and
    // aborting setup with noLegalAiDecks even though Commander decks are
    // legal Archenemy Commander hero decks (empty scheme slot).
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      secrets: {
        code: "SOS",
        name: "Secrets of Strixhaven",
        type: "Commander Deck",
        coveragePct: 100,
        mainBoard: deck("Precon Legal Card").main,
        commander: [{ count: 1, name: "Zimone, Mystery Unraveler" }],
      },
    });
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Tagged Commander",
      JSON.stringify({
        ...deck("Sol Ring", "Atraxa, Praetors' Voice"),
        format: "Commander",
      }),
    );

    const catalog = await buildLegalAiDeckCatalog({
      selectedFormat: "ArchenemyCommander",
      selectedMatchType: "Bo1",
    });
    const ids = catalog.candidates.map((candidate) => candidate.id);

    expect(ids).toContain("precon:secrets");
    expect(ids).toContain("saved:Tagged Commander");
  });

  it("offers Duel Decks to a Freeform table only", async () => {
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      Elves_DD1: {
        code: "DD1",
        name: "Elves",
        type: "Duel Deck",
        coveragePct: 100,
        mainBoard: deck("Llanowar Elves").main,
      },
    });

    const freeform = await buildLegalAiDeckCatalog({ selectedFormat: "Freeform", selectedMatchType: "Bo1" });
    const commander = await buildLegalAiDeckCatalog({ selectedFormat: "Commander", selectedMatchType: "Bo1" });

    expect(freeform.candidates.map((candidate) => candidate.id)).toContain("precon:Elves_DD1");
    // Positive reach-guard: the raw universe holds the deck, so its absence below is the format filter.
    expect(commander.allCandidates.map((candidate) => candidate.id)).toContain("precon:Elves_DD1");
    expect(commander.candidates.map((candidate) => candidate.id)).not.toContain("precon:Elves_DD1");
  });

  it("leaves a player's untagged deck in the Freeform Random draw beside the Duel Decks", async () => {
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      Goblins_DD1: {
        code: "DD1",
        name: "Goblins",
        type: "Duel Deck",
        coveragePct: 100,
        mainBoard: deck("Goblin Cohort").main,
      },
    });
    saveDeck("My Brew", deck("Sol Ring"));

    const { candidates } = await buildLegalAiDeckCatalog({ selectedFormat: "Freeform", selectedMatchType: "Bo1" });

    expect(topRandomDeckPool(candidates, { selectedFormat: "Freeform" }).map((candidate) => candidate.id))
      .toEqual(["saved:My Brew", "precon:Goblins_DD1"]);
  });

  it("keeps a published Duel Deck listed beside a saved copy tagged for another format", async () => {
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      Goblins_DD1: {
        code: "DD1",
        name: "Goblins",
        type: "Duel Deck",
        coveragePct: 100,
        mainBoard: deck("Goblin Cohort").main,
      },
    });
    localStorage.setItem(
      STORAGE_KEY_PREFIX + "Goblins (DD1)",
      JSON.stringify({ ...deck("Skirk Prospector"), format: "Standard" }),
    );

    const { candidates } = await buildLegalAiDeckCatalog({ selectedFormat: "Freeform", selectedMatchType: "Bo1" });

    expect(candidates.find((candidate) => candidate.id === "precon:Goblins_DD1")?.deck.main)
      .toEqual(deck("Goblin Cohort").main);
    // The saved copy the pinned seat used to resolve to is not a Freeform deck at all.
    expect(candidates.map((candidate) => candidate.id)).not.toContain("saved:Goblins (DD1)");
  });

  it("filters out precons that contain banned/illegal cards", async () => {
    // Simulate a precon whose main board includes a card the engine flags
    // as banned in the selected format. This is exactly the user-reported
    // path: a 4-player Commander game where an AI seat would otherwise
    // pick a precon containing a banned card.
    vi.mocked(loadPreconDeckMap).mockResolvedValue({
      tainted: {
        code: "TNT",
        name: "Tainted Precon",
        type: "Commander Deck",
        coveragePct: 100,
        mainBoard: deck("Illegal Starter").main,
        commander: [{ count: 1, name: "Some Commander" }],
      },
    });

    const catalog = await buildLegalAiDeckCatalog({
      selectedFormat: "Commander",
      selectedMatchType: "Bo1",
    });
    const ids = catalog.candidates.map((candidate) => candidate.id);

    expect(ids).not.toContain("precon:tainted");
  });
});

// ---------------------------------------------------------------------------
// Bundled cEDH decks — hand-curated TS catalog, surfaced through precon path
// ---------------------------------------------------------------------------

describe("bundled cEDH decks", () => {
  const DEMO_ID = "BundledCedh_HeliodBallista_Demo";
  const DEMO_CATALOG_ID = `precon:${DEMO_ID}`;

  it("exports the seeded Heliod + Walking Ballista demo deck", () => {
    const entry = BUNDLED_CEDH_DECKS[DEMO_ID];
    expect(entry).toBeDefined();
    // deckCatalog lists only product lines preconFormat knows; the bundled
    // type must match so the entry reaches the catalog as Commander.
    expect(entry.type).toBe("Commander Deck");
    expect(entry.commander?.[0]?.name).toBe("Heliod, Sun-Crowned");
    expect(entry.mainBoard.some((c) => c.name === "Walking Ballista")).toBe(true);
  });

  it("surfaces the bundled cEDH demo deck through buildDeckCatalog", async () => {
    // Mock returns null — proves bundled decks are surfaced independently of
    // the MTGJSON precon catalog, which may be missing in fresh installs.
    vi.mocked(loadPreconDeckMap).mockResolvedValue(null);

    const candidates = await buildDeckCatalog({ includePrecons: true });
    const demo = candidates.find((c) => c.id === DEMO_CATALOG_ID);

    expect(demo).toBeDefined();
    expect(demo?.source.type).toBe("precon");
    expect(demo?.bracket).toBe(CEDH_BRACKET);
    expect(demo?.knownFormat).toBe("Commander");
  });

  it("surfaces all bundled cEDH demo decks (multi-deck enumeration)", async () => {
    // Regression guard for the dedup refactor: all bundled decks must be
    // emitted by the same shared push helper. If a future change reverts
    // the helper to per-deck duplicated logic, or accidentally skips
    // entries past the first, this test catches it.
    vi.mocked(loadPreconDeckMap).mockResolvedValue(null);

    const candidates = await buildDeckCatalog({ includePrecons: true });
    const heliod = candidates.find((c) => c.id === "precon:BundledCedh_HeliodBallista_Demo");
    const inalla = candidates.find((c) => c.id === "precon:BundledCedh_InallaThoracle_Demo");
    const winota = candidates.find((c) => c.id === "precon:BundledCedh_WinotaKikiFelidar_Demo");

    expect(heliod).toBeDefined();
    expect(inalla).toBeDefined();
    expect(winota).toBeDefined();
    expect(heliod?.source.type).toBe("precon");
    expect(inalla?.source.type).toBe("precon");
    expect(winota?.source.type).toBe("precon");
    expect(heliod?.bracket).toBe(CEDH_BRACKET);
    expect(inalla?.bracket).toBe(CEDH_BRACKET);
    expect(winota?.bracket).toBe(CEDH_BRACKET);
  });

  it("filterByBracket(5) surfaces the bundled cEDH demo deck through the legal AI catalog", async () => {
    vi.mocked(loadPreconDeckMap).mockResolvedValue(null);

    const catalog = await buildLegalAiDeckCatalog({
      selectedFormat: "Commander",
      selectedMatchType: "Bo1",
    });
    const cedhOnly = filterByBracket(catalog.candidates, CEDH_BRACKET);

    const demo = cedhOnly.find((c) => c.id === DEMO_CATALOG_ID);
    expect(demo).toBeDefined();
    expect(demo?.source.type).toBe("precon");
    expect(demo?.bracket).toBe(CEDH_BRACKET);
  });
});

// ---------------------------------------------------------------------------
// useAiDeckCatalog — library-inventory rescan while mounted
// ---------------------------------------------------------------------------

describe("useAiDeckCatalog", () => {
  it("rescans the catalog when the deck inventory changes while mounted", async () => {
    saveDeck("First", deck("First Card"));
    const { result, unmount } = renderHook(() =>
      useAiDeckCatalog({ selectedFormat: "Standard", selectedMatchType: "Bo1" }),
    );
    try {
      await waitFor(() => expect(result.current.loading).toBe(false));
      expect(result.current.candidates.map((candidate) => candidate.id)).toEqual(["saved:First"]);

      // Import a second deck while the setup screen stays mounted: the
      // inventory event schedules a (debounced) rescan that picks it up, so
      // mounted previews never hide decks game start can draw.
      saveDeck("Second", deck("Second Card"));
      window.dispatchEvent(new Event(DECKS_CHANGED_EVENT));
      await waitFor(
        () =>
          expect(result.current.candidates.map((candidate) => candidate.id)).toEqual([
            "saved:First",
            "saved:Second",
          ]),
        { timeout: 5000 },
      );
      expect(result.current.allCandidates.map((candidate) => candidate.id)).toContain("saved:Second");
    } finally {
      unmount();
    }
  });

  it("ignores the keyless same-tab storage notification but still rescans on clear()", async () => {
    saveDeck("First", deck("First Card"));
    const addEventListener = vi.spyOn(window, "addEventListener");
    const { result, unmount } = renderHook(() =>
      useAiDeckCatalog({ selectedFormat: "Standard", selectedMatchType: "Bo1" }),
    );
    try {
      await waitFor(() => expect(result.current.loading).toBe(false));
      expect(result.current.candidates.map((candidate) => candidate.id)).toEqual(["saved:First"]);
      const onStorage = addEventListener.mock.calls.find(([type]) => type === "storage")?.[1] as EventListener;
      expect(onStorage).toBeTypeOf("function");

      // Starting a match calls notifyActiveGameChange, which broadcasts a plain
      // Event("storage") with no `key` at all. It must neither throw (the
      // listener used to call `.startsWith` on undefined) nor queue a rescan:
      // arming the debounce timer is the listener's only synchronous effect.
      const setTimeoutSpy = vi.spyOn(globalThis, "setTimeout");
      try {
        expect(() => onStorage(new Event("storage"))).not.toThrow();
        expect(setTimeoutSpy).not.toHaveBeenCalled();
      } finally {
        setTimeoutSpy.mockRestore();
      }

      // A real localStorage.clear() reports key === null and must still rescan.
      saveDeck("Second", deck("Second Card"));
      window.dispatchEvent(new StorageEvent("storage", { key: null }));
      await waitFor(
        () =>
          expect(result.current.candidates.map((candidate) => candidate.id)).toEqual([
            "saved:First",
            "saved:Second",
          ]),
        { timeout: 5000 },
      );
    } finally {
      unmount();
      addEventListener.mockRestore();
    }
  });
});

// ---------------------------------------------------------------------------
// useSettledAiCatalog — request-keyed retained snapshot
// ---------------------------------------------------------------------------

function savedSettleCandidate(
  id: string,
  bracket: AiDeckCandidate["bracket"],
  source: AiDeckCandidate["source"] = { type: "saved" },
): AiDeckCandidate {
  return {
    id,
    name: id,
    source,
    deck: { main: [], sideboard: [] },
    coveragePct: null,
    archetype: null,
    bracket,
    declaredBracket: bracket,
    comboDeclaration: { kind: "undeclared" },
  };
}

function settleHookResult(
  candidates: AiDeckCandidate[],
  requestKey: string | null,
  overrides?: Partial<UseAiDeckCatalogResult>,
): UseAiDeckCatalogResult {
  return {
    candidates,
    allCandidates: candidates,
    loading: false,
    error: null,
    requestKey,
    ...overrides,
  };
}

describe("useSettledAiCatalog", () => {
  const keyA = catalogRequestKey("Standard", "Bo1");
  const keyB = catalogRequestKey("Commander", "Bo1");
  const deckA = () => savedSettleCandidate("saved:A", 2);
  const deckB = () => savedSettleCandidate("saved:B", 3);

  function renderSettled(initialKey: string) {
    return renderHook(
      ({ catalog, key }: { catalog: UseAiDeckCatalogResult; key: string }) =>
        useSettledAiCatalog(catalog, key),
      { initialProps: { catalog: settleHookResult([], null, { loading: true }), key: initialKey } },
    );
  }

  it("withholds the previous production after the request changes, even when the new request fails", () => {
    const { result, rerender, unmount } = renderSettled(keyA);
    try {
      expect(result.current).toBeUndefined();
      // A settles under the Standard request.
      rerender({ catalog: settleHookResult([deckA()], keyA), key: keyA });
      expect(result.current?.candidates.map((candidate) => candidate.id)).toEqual(["saved:A"]);

      // Format changes: the hook still returns the old non-loading result
      // before its scan effect starts loading — it must not surface A as
      // the Commander legal universe.
      rerender({ catalog: settleHookResult([deckA()], keyA), key: keyB });
      expect(result.current).toBeUndefined();

      // The new request runs pending, then rejects: still nothing for
      // Commander — the error must not preserve A indefinitely either.
      rerender({ catalog: settleHookResult([deckA()], keyA, { loading: true }), key: keyB });
      expect(result.current).toBeUndefined();
      rerender({ catalog: settleHookResult([], keyB, { error: "scan failed" }), key: keyB });
      expect(result.current).toBeUndefined();

      // The fresh Commander production surfaces once it lands.
      rerender({ catalog: settleHookResult([deckB()], keyB), key: keyB });
      expect(result.current?.candidates.map((candidate) => candidate.id)).toEqual(["saved:B"]);
    } finally {
      unmount();
    }
  });

  it("retains the settled production across a same-request rescan and ignores identity-only refreshes", () => {
    const { result, rerender, unmount } = renderSettled(keyA);
    try {
      rerender({ catalog: settleHookResult([deckA()], keyA), key: keyA });
      const first = result.current;
      expect(first?.candidates.map((candidate) => candidate.id)).toEqual(["saved:A"]);

      // A same-request rescan keeps the previous production visible while
      // loading instead of flashing back to no snapshot.
      rerender({ catalog: settleHookResult([deckA()], keyA, { loading: true }), key: keyA });
      expect(result.current).toBe(first);

      // Same content under fresh identities (a caller rebuilding its result
      // object every render) keeps the snapshot instead of looping.
      const identical = savedSettleCandidate("saved:A", 2);
      rerender({ catalog: settleHookResult([identical], keyA), key: keyA });
      expect(result.current).toBe(first);

      // A genuinely changed refresh is adopted.
      rerender({ catalog: settleHookResult([deckA(), deckB()], keyA), key: keyA });
      expect(result.current?.candidates.map((candidate) => candidate.id)).toEqual([
        "saved:A",
        "saved:B",
      ]);
      expect(result.current).not.toBe(first);
    } finally {
      unmount();
    }
  });

  it("adopts a provenance-only refresh with unchanged ids and brackets", () => {
    const { result, rerender, unmount } = renderSettled(keyA);
    try {
      // Saved feed mirror A settles feed-owned …
      rerender({
        catalog: settleHookResult(
          [savedSettleCandidate("saved:A", 2, { type: "saved", feedId: "feed-a" })],
          keyA,
        ),
        key: keyA,
      });
      const first = result.current;
      expect(first?.candidates[0].source).toEqual({ type: "saved", feedId: "feed-a" });

      // … then A is adopted without renaming: same id and bracket, but the
      // origin is gone, which regroups it from its feed into its folder.
      // The settle bailout must not swallow that semantic update.
      rerender({
        catalog: settleHookResult([savedSettleCandidate("saved:A", 2)], keyA),
        key: keyA,
      });
      expect(result.current).not.toBe(first);
      expect(result.current?.candidates[0].source).toEqual({ type: "saved" });
    } finally {
      unmount();
    }
  });
});

// Combo declarations — catalog to seat
// ---------------------------------------------------------------------------

const EARLY_COMBO = { kind: "intended", window: "early_game" } as const;

function saveCommanderDeck(name: string, sidecar: Record<string, unknown> = {}): void {
  localStorage.setItem(
    STORAGE_KEY_PREFIX + name,
    JSON.stringify({ ...deck(`${name} Card`, `${name} Commander`), format: "Commander", ...sidecar }),
  );
}

describe("combo declarations", () => {
  function stubFloorFromDeclaration(): void {
    vi.mocked(estimateDeckBracket).mockImplementation(async ({ deck: request }) => ({
      kind: "estimate",
      estimate: {
        tier: request.combo_declaration.kind === "intended" ? "optimized" : "core",
      } as BracketEstimate,
    }));
  }

  it("estimates each saved deck with its own answer and carries it on the candidate", async () => {
    stubFloorFromDeclaration();
    saveCommanderDeck("Early", { combo_declaration: EARLY_COMBO });
    saveCommanderDeck("Plain");

    const { candidates } = await buildLegalAiDeckCatalog({ selectedFormat: "Commander" });

    const byName = new Map(candidates.map((candidate) => [candidate.name, candidate]));
    expect(byName.get("Early")).toMatchObject({
      bracket: 4,
      declaredBracket: null,
      comboDeclaration: EARLY_COMBO,
    });
    expect(byName.get("Plain")).toMatchObject({
      bracket: 2,
      declaredBracket: null,
      comboDeclaration: { kind: "undeclared" },
    });
  });

  it("lets a manual tag win without losing the answer the seat still sends", async () => {
    vi.mocked(estimateDeckBracket).mockClear();
    stubFloorFromDeclaration();
    saveCommanderDeck("Tagged", { bracket: 2, combo_declaration: EARLY_COMBO });

    const { candidates } = await buildLegalAiDeckCatalog({ selectedFormat: "Commander" });

    const tagged = candidates.find((candidate) => candidate.name === "Tagged");
    expect(tagged).toMatchObject({ bracket: 2, comboDeclaration: EARLY_COMBO });
    expect(estimateDeckBracket).not.toHaveBeenCalled();
  });

  it("gives a seat the candidate's declarations, never its filter bracket", () => {
    const candidate = {
      ...makeCandidate("Estimated", 4),
      declaredBracket: null,
      comboDeclaration: EARLY_COMBO,
    };

    const submitted = { main_deck: ["Forest"], sideboard: [], commander: [] };
    expect(candidateSeatDeck(candidate, submitted)).toMatchObject({
      main_deck: ["Forest"],
      bracket_tier: null,
      combo_declaration: EARLY_COMBO,
    });
    expect(candidateSeatDeck({ ...candidate, declaredBracket: 5 }, submitted).bracket_tier).toBe("cedh");
    expect(candidateDeclarations(candidate)).toEqual({
      bracket_tier: null,
      combo_declaration: EARLY_COMBO,
    });
  });

  it("submits a null tier for an estimated bracket-5 deck, which the cEDH launch gate refuses", () => {
    const estimated: AiDeckCandidate = {
      ...makeCandidate("EstimatedB5", 5),
      declaredBracket: null,
      comboDeclaration: { kind: "undeclared" },
    };
    const declared: AiDeckCandidate = { ...estimated, declaredBracket: 5 };

    // The seat sends the declared tag, never the filter bracket: the
    // estimated deck reaches the engine undeclared and plays at its own
    // estimate, while only the declared deck carries the Cedh tier the
    // `validate_cedh_bracket` gate accepts.
    expect(candidateDeclarations(estimated).bracket_tier).toBeNull();
    expect(candidateDeclarations(declared).bracket_tier).toBe("cedh");
  });

  it("submits a candidate's own deck with that candidate's declarations, not a neighbour's", async () => {
    const early = { ...makeCandidate("Early", null), comboDeclaration: EARLY_COMBO };
    const undeclared = makeCandidate("Plain", null);

    const [first, second] = await Promise.all([
      submitCandidateSeatDeck(early),
      submitCandidateSeatDeck(undeclared),
    ]);

    expect(first.combo_declaration).toEqual(EARLY_COMBO);
    expect(second.combo_declaration).toEqual({ kind: "undeclared" });
  });

  it("refreshes a settled catalog when only a candidate's answer changed", async () => {
    const before = savedSettleCandidate("saved:Tagged", 3);
    const after = { ...before, comboDeclaration: EARLY_COMBO };
    const { result, rerender } = renderHook(
      ({ catalog }) => useSettledAiCatalog(catalog, "Commander::"),
      { initialProps: { catalog: settleHookResult([before], "Commander::") } },
    );
    await waitFor(() => expect(result.current?.candidates).toEqual([before]));

    rerender({ catalog: settleHookResult([after], "Commander::") });

    await waitFor(() => expect(result.current?.candidates[0]?.comboDeclaration).toEqual(EARLY_COMBO));
  });
});

// ---------------------------------------------------------------------------
// filterByBracket — pure bracket filter
// ---------------------------------------------------------------------------

function makeCandidate(id: string, bracket: AiDeckCandidate["bracket"]): AiDeckCandidate {
  return {
    id,
    name: id,
    source: { type: "precon", deckId: id, code: "TST" },
    deck: { main: [], sideboard: [] },
    coveragePct: null,
    archetype: null,
    bracket,
    declaredBracket: bracket,
    comboDeclaration: { kind: "undeclared" },
  };
}

const sampleDecks: AiDeckCandidate[] = [
  makeCandidate("casual", 2),
  makeCandidate("optimized", 4),
  makeCandidate("turbo", 5),
  makeCandidate("untagged", null),
];

describe("filterByBracket", () => {
  it("returns only bracket-5 (cEDH) candidates when tier is 5", () => {
    const result = filterByBracket(sampleDecks, 5);
    expect(result.map((d) => d.id)).toEqual(["turbo"]);
  });

  it("returns all candidates unchanged when tier is null", () => {
    const result = filterByBracket(sampleDecks, null);
    expect(result).toBe(sampleDecks); // same reference — pure no-op
    expect(result.map((d) => d.id)).toEqual(["casual", "optimized", "turbo", "untagged"]);
  });

  it("excludes untagged candidates when a bracket tier is specified", () => {
    const result = filterByBracket(sampleDecks, 4);
    expect(result.map((d) => d.id)).toEqual(["optimized"]);
    expect(result.find((d) => d.id === "untagged")).toBeUndefined();
  });
});
