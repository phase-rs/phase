import { act, renderHook, waitFor } from "@testing-library/react";
import { beforeEach, describe, expect, it, vi } from "vitest";

import {
  evaluateDeckCompatibility,
  type DeckCompatibilityResult,
} from "../../../services/deckCompatibility";
import type { GameFormat, ManaColor } from "../../../adapter/types";
import { useDeckBuilder } from "../useDeckBuilder";
import type { CardSearchFilters } from "../CardSearch";

const perName = vi.fn(async (_name: string) => true);
const signatureQuery = vi.fn(
  async (): Promise<
    import("../../../services/engineRuntime").SignatureSpellSelectionPolicy
  > => ({ type: "None" }),
);
// The panel designates by name through the candidate answer, like the real UI.
const candidateQuery = vi.fn(
  async (request: { main_deck: string[]; commander: string[] }) =>
    [...new Set(request.main_deck)].filter((name) => !request.commander.includes(name)),
);

vi.mock("../../../services/engineRuntime", () => ({
  isCardCommanderEligibleForFormat: (name: string) => perName(name),
  commanderCandidates: (request: { main_deck: string[]; commander: string[] }) =>
    candidateQuery(request),
  commanderPartnerCandidates: vi.fn(async () => [] as string[]),
  companionCandidates: vi.fn(async () => [] as string[]),
  signatureSpellSelectionPolicy: () => signatureQuery(),
  evaluateDeckCompatibility: vi.fn(async () => null),
  evaluateDeckLegality: vi.fn(async () => ({ legal: true, reasons: [] as string[] })),
  getCardLegality: vi.fn(async () => ({ legal: true, status: "legal" as const })),
  searchCards: vi.fn(async () => ({ cards: [], total: 0 })),
  loadCardDatabase: vi.fn(async () => undefined),
}));

vi.mock("../../../hooks/useDeckCardData", () => ({
  useDeckCardData: () => ({ cardDataCache: new Map(), cacheCards: vi.fn() }),
}));

vi.mock("../../../hooks/useBracketEstimate", () => ({
  useBracketEstimate: () => ({ estimate: null, unsupported: true }),
}));

vi.mock("../../../hooks/useDecks", () => ({
  loadPreconDeckMap: vi.fn(async () => ({})),
}));

vi.mock("../../../services/deckCompatibility", () => ({
  evaluateDeckCompatibility: vi.fn(async () => null),
}));

vi.mock("../../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => ({ canonicalCardNames: vi.fn(async (names: string[]) => names) }),
}));

const compatMock = vi.mocked(evaluateDeckCompatibility);

const SEARCH_FILTERS: CardSearchFilters = {
  text: "",
  colors: [],
  type: "",
  cmcMax: undefined,
  sets: [],
  browseFormat: "Commander",
};

function openAnswer(): DeckCompatibilityResult {
  return {
    standard: { compatible: true, reasons: [] },
    commander: { compatible: true, reasons: [] },
    bo3_ready: true,
    unknown_cards: [],
    selected_format_reasons: [],
    color_identity: [],
    commander_color_identity: [] as ManaColor[],
    commander_has_open_color_choice: true,
    commander_search_wildcards: 1,
    commander_has_pregame_color_choice: true,
    color_distribution: [],
  } as unknown as DeckCompatibilityResult;
}

function fixedAnswer(identity: ManaColor[]): DeckCompatibilityResult {
  return {
    ...openAnswer(),
    commander_color_identity: identity,
    commander_has_open_color_choice: false,
    commander_search_wildcards: 0,
    // A spent choice is still a choice: the green identity above was fixed by
    // the starting deck, not by the commander alone.
    commander_has_pregame_color_choice: true,
  };
}

function fixedNoChoiceAnswer(identity: ManaColor[]): DeckCompatibilityResult {
  return {
    ...openAnswer(),
    commander_color_identity: identity,
    commander_has_open_color_choice: false,
    commander_search_wildcards: 0,
    // Krenko fixes red by himself: no pre-game choice exists, so the identity
    // survives main-deck edits.
    commander_has_pregame_color_choice: false,
  };
}

function renderBuilder() {
  return renderHook(() =>
    useDeckBuilder({
      format: "Commander" as GameFormat,
      onFormatChange: vi.fn(),
      searchFilters: SEARCH_FILTERS,
    }),
  );
}

describe("open pre-game color choice scope", () => {
  beforeEach(() => {
    compatMock.mockReset();
    compatMock.mockResolvedValue(openAnswer());
  });

  it("goes pending — not stale — when a main-deck edit lands while the choice is open", async () => {
    // F2: Piper alone reports an open choice. Adding a card fixes the choice,
    // so the old answer must not drive search while the new one resolves.
    const { result } = renderBuilder();

    act(() => {
      result.current.handleImport({
        main: [{ name: "The Prismatic Piper", count: 1 }],
        sideboard: [],
      });
    });
    await waitFor(() => {
      expect(result.current.deck.main).toHaveLength(1);
    });
    await waitFor(() => {
      expect(result.current.commanderCandidateNames).toContain("The Prismatic Piper");
    });
    act(() => {
      result.current.handleSetCommander("The Prismatic Piper");
    });
    await waitFor(() => {
      expect(result.current.currentDeck.commander).toHaveLength(1);
    });

    // Wait for the post-commander evaluation to FIRE (not just for values an
    // earlier answer also produces), so the held response below can only be
    // consumed by the evaluation the card add triggers.
    await waitFor(() => {
      expect(
        compatMock.mock.calls.some(
          ([request]) =>
            ((request as { commander?: unknown[] }).commander?.length ?? 0) > 0,
        ),
      ).toBe(true);
    });
    await waitFor(() => {
      expect(result.current.searchCommanderColorIdentity).toEqual([]);
    });
    expect(result.current.searchWildcards).toBe(1);
    expect(result.current.searchColorIdentityPending).toBe(false);

    let resolveCompat!: (value: DeckCompatibilityResult) => void;
    compatMock.mockImplementationOnce(
      () =>
        new Promise<DeckCompatibilityResult>((resolve) => {
          resolveCompat = resolve;
        }),
    );
    act(() => {
      result.current.handleAddCard({ name: "Grizzly Bears" } as never);
    });

    await waitFor(() => {
      expect(result.current.searchColorIdentityPending).toBe(true);
    });
    expect(result.current.searchCommanderColorIdentity).toBeUndefined();

    // The staleness is synchronous, but the replacement evaluation fires after
    // the debounce — wait for it to take the held response before resolving.
    await waitFor(() => {
      const sawBearsEval = compatMock.mock.calls.some(([request]) =>
        ((request as { main?: { name?: string }[] }).main ?? []).some(
          (entry) => entry?.name === "Grizzly Bears",
        ),
      );
      expect(sawBearsEval).toBe(true);
    });

    act(() => {
      resolveCompat(fixedAnswer(["Green" as ManaColor]));
    });
    await waitFor(() => {
      expect(result.current.searchCommanderColorIdentity).toEqual(["Green"]);
    });
    expect(result.current.searchWildcards).toBe(0);
    expect(result.current.searchColorIdentityPending).toBe(false);
  });

  it("retains the fixed identity across main-deck edits without a loading flash", async () => {
    compatMock.mockResolvedValue(fixedNoChoiceAnswer(["Red" as ManaColor]));
    const { result } = renderBuilder();

    act(() => {
      result.current.handleImport({
        main: [{ name: "Krenko, Mob Boss", count: 1 }],
        sideboard: [],
      });
    });
    await waitFor(() => {
      expect(result.current.commanderCandidateNames).toContain("Krenko, Mob Boss");
    });
    act(() => {
      result.current.handleSetCommander("Krenko, Mob Boss");
    });
    await waitFor(() => {
      expect(result.current.currentDeck.commander).toHaveLength(1);
    });

    await waitFor(() => {
      expect(
        compatMock.mock.calls.some(
          ([request]) =>
            ((request as { commander?: unknown[] }).commander?.length ?? 0) > 0,
        ),
      ).toBe(true);
    });
    await waitFor(() => {
      expect(result.current.searchCommanderColorIdentity).toEqual(["Red"]);
    });

    let resolveCompat!: (value: DeckCompatibilityResult) => void;
    compatMock.mockImplementationOnce(
      () =>
        new Promise<DeckCompatibilityResult>((resolve) => {
          resolveCompat = resolve;
        }),
    );
    act(() => {
      result.current.handleAddCard({ name: "Goblin Guide" } as never);
    });

    // A fixed identity is unaffected by main-deck edits, so the old answer
    // stays authoritative — no pending flash — while the new one resolves.
    await waitFor(() => {
      const sawGoblinEval = compatMock.mock.calls.some(([request]) =>
        ((request as { main?: { name?: string }[] }).main ?? []).some(
          (entry) => entry?.name === "Goblin Guide",
        ),
      );
      expect(sawGoblinEval).toBe(true);
    });
    expect(result.current.searchCommanderColorIdentity).toEqual(["Red"]);
    expect(result.current.searchColorIdentityPending).toBe(false);

    act(() => {
      resolveCompat(fixedNoChoiceAnswer(["Red" as ManaColor]));
    });
    await waitFor(() => {
      expect(result.current.searchColorIdentityPending).toBe(false);
    });
    expect(result.current.searchCommanderColorIdentity).toEqual(["Red"]);
  });

  it("goes pending — not stale — when a main-deck edit lands on a spent choice", async () => {
    // F1: Piper plus Forests reports a spent choice (green fixed, no open
    // allowance left). Loading a Mountains list must not keep driving search
    // off the old green scope: the choice makes the identity deck-dependent.
    compatMock.mockResolvedValue(fixedAnswer(["Green" as ManaColor]));
    const { result } = renderBuilder();

    act(() => {
      result.current.handleImport({
        main: [
          { name: "Forest", count: 10 },
          { name: "The Prismatic Piper", count: 1 },
        ],
        sideboard: [],
      });
    });
    await waitFor(() => {
      expect(result.current.commanderCandidateNames).toContain("The Prismatic Piper");
    });
    act(() => {
      result.current.handleSetCommander("The Prismatic Piper");
    });
    await waitFor(() => {
      expect(result.current.currentDeck.commander).toHaveLength(1);
    });

    await waitFor(() => {
      expect(
        compatMock.mock.calls.some(
          ([request]) =>
            ((request as { commander?: unknown[] }).commander?.length ?? 0) > 0,
        ),
      ).toBe(true);
    });
    await waitFor(() => {
      expect(result.current.searchCommanderColorIdentity).toEqual(["Green"]);
    });
    expect(result.current.searchWildcards).toBe(0);

    let resolveCompat!: (value: DeckCompatibilityResult) => void;
    compatMock.mockImplementationOnce(
      () =>
        new Promise<DeckCompatibilityResult>((resolve) => {
          resolveCompat = resolve;
        }),
    );
    act(() => {
      result.current.handleAddCard({ name: "Mountain" } as never);
    });

    // Spent choices go stale exactly like open ones: pending, not retained.
    await waitFor(() => {
      expect(result.current.searchColorIdentityPending).toBe(true);
    });
    expect(result.current.searchCommanderColorIdentity).toBeUndefined();

    await waitFor(() => {
      const sawMountainEval = compatMock.mock.calls.some(([request]) =>
        ((request as { main?: { name?: string }[] }).main ?? []).some(
          (entry) => entry?.name === "Mountain",
        ),
      );
      expect(sawMountainEval).toBe(true);
    });

    act(() => {
      resolveCompat(fixedAnswer(["Red" as ManaColor]));
    });
    await waitFor(() => {
      expect(result.current.searchCommanderColorIdentity).toEqual(["Red"]);
    });
    expect(result.current.searchColorIdentityPending).toBe(false);
  });
});
