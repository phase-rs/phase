import { beforeEach, describe, expect, it, vi } from "vitest";

import type { DeckCompatibilityResult, UnsupportedCard } from "../deckCompatibility";
import {
  lookupCardSupport,
  resetCardSupportCache,
  subscribeCardSupport,
  subscribeCardSupportRecovery,
} from "../cardSupport";

const cardDbReadyListeners = vi.hoisted(() => new Set<() => void>());
const subscribeSharedCardDbReadyMock = vi.hoisted(() =>
  vi.fn((listener: () => void) => {
    cardDbReadyListeners.add(listener);
    return () => {
      cardDbReadyListeners.delete(listener);
    };
  }),
);
const adapterStub = vi.hoisted(() => ({
  cardDbLoaded: true,
  checkDeckCompatibility: vi.fn(),
}));

vi.mock("../../adapter/wasm-adapter", () => ({
  getSharedAdapter: () => adapterStub,
  subscribeSharedCardDbReady: subscribeSharedCardDbReadyMock,
}));

// Real Conspiracy card (CNS #54) whose unimplemented draft clauses remain in
// `crates/phase-ast/data/confirmed-misparses.toml`.
const AGENT_OF_ACQUISITIONS_GAP: UnsupportedCard = {
  name: "Agent of Acquisitions",
  entry_names: ["Agent of Acquisitions"],
  gaps: ["Misparse:missing_effect"],
  gap_details: [
    {
      handler: "Misparse:missing_effect",
      source_text:
        "Draft this card face up. / Instead of drafting a card from a booster pack, you may draft each card in that booster pack, one at a time. / If you do, turn this card face down and you can't draft cards for the rest of this draft round.",
    },
  ],
};

// Weight Room is the right door of Moldering Gym // Weight Room and is flagged
// in `crates/phase-ast/data/confirmed-misparses.toml`. This test uses a reversed
// deck-list spelling that resolves to Weight Room and exercises the
// `entry_names` mapping (see
// `deck_compatibility_entry_names_cover_every_spelling_of_a_double_named_card`).
const WEIGHT_ROOM_GAP: UnsupportedCard = {
  name: "Weight Room",
  entry_names: ["Weight Room // Moldering Gym"],
  gaps: ["Misparse:wrong_object"],
  gap_details: [
    {
      handler: "Misparse:wrong_object",
      source_text:
        "When you unlock this door, manifest dread, then put three +1/+1 counters on that creature.",
    },
  ],
};

function engineCompatibilityResponse(
  unsupportedCards: UnsupportedCard[],
  unknownCards: string[] = [],
  totalUnique = unsupportedCards.length + 1,
): DeckCompatibilityResult {
  return {
    standard: { compatible: true, reasons: [] },
    commander: { compatible: true, reasons: [] },
    bo3_ready: false,
    unknown_cards: unknownCards,
    selected_format_compatible: null,
    selected_format_reasons: [],
    color_identity: [],
    color_distribution: [],
    coverage: {
      total_unique: totalUnique,
      supported_unique: Math.max(0, totalUnique - unsupportedCards.length),
      unsupported_cards: unsupportedCards,
    },
  };
}

beforeEach(() => {
  resetCardSupportCache();
  cardDbReadyListeners.clear();
  adapterStub.cardDbLoaded = true;
  adapterStub.checkDeckCompatibility.mockReset();
  subscribeSharedCardDbReadyMock.mockClear();
});

describe("lookupCardSupport through evaluateDeckCompatibility", () => {
  it("batches one tick's cards into one engine compatibility call, maps entry_names, and caches verdicts", async () => {
    adapterStub.checkDeckCompatibility.mockResolvedValue(
      engineCompatibilityResponse(
        [AGENT_OF_ACQUISITIONS_GAP, WEIGHT_ROOM_GAP],
        ["Unknown Promo"],
        6,
      ),
    );

    const answers = await Promise.all(
      [
        "Agent of Acquisitions",
        "Weight Room // Moldering Gym",
        "Moldering Gym",
        "Cogwork Librarian",
        "Unknown Promo",
        "Shock",
        "Shock",
      ].map(lookupCardSupport),
    );

    expect(answers).toEqual([
      { status: "unsupported", card: AGENT_OF_ACQUISITIONS_GAP },
      { status: "unsupported", card: WEIGHT_ROOM_GAP },
      { status: "supported" },
      { status: "supported" },
      { status: "unknown" },
      { status: "supported" },
      { status: "supported" },
    ]);

    await lookupCardSupport("Shock");
    expect(adapterStub.checkDeckCompatibility).toHaveBeenCalledTimes(1);
    expect(adapterStub.checkDeckCompatibility).toHaveBeenCalledWith(
      expect.objectContaining({
        main_deck: [
          "Agent of Acquisitions",
          "Weight Room // Moldering Gym",
          "Moldering Gym",
          "Cogwork Librarian",
          "Unknown Promo",
          "Shock",
        ],
        sideboard: [],
      }),
    );
  });

  it("evicts failed lookups and notifies subscribers when a later lookup recovers", async () => {
    adapterStub.checkDeckCompatibility
      .mockRejectedValueOnce(new Error("Card database failed to load"))
      .mockResolvedValueOnce(engineCompatibilityResponse([AGENT_OF_ACQUISITIONS_GAP], [], 1));

    const supportEvents: unknown[] = [];
    const recoveryEvents: number[] = [];
    const unsubSupport = subscribeCardSupport("Agent of Acquisitions", (v) => supportEvents.push(v));
    const unsubRecovery = subscribeCardSupportRecovery(() => recoveryEvents.push(1));

    await expect(lookupCardSupport("Agent of Acquisitions")).rejects.toThrow(
      "Card database failed to load",
    );
    expect(supportEvents).toEqual([]);
    expect(recoveryEvents).toEqual([]);

    const recovered = await lookupCardSupport("Agent of Acquisitions");
    expect(recovered).toEqual({ status: "unsupported", card: AGENT_OF_ACQUISITIONS_GAP });
    expect(supportEvents).toEqual([{ status: "unsupported", card: AGENT_OF_ACQUISITIONS_GAP }]);
    expect(recoveryEvents).toEqual([1]);

    unsubSupport();
    unsubRecovery();
  });

  it("notifies recovery subscribers when the shared card database becomes ready and detaches when empty", () => {
    const first = vi.fn();
    const second = vi.fn();
    const unsubFirst = subscribeCardSupportRecovery(first);
    const unsubSecond = subscribeCardSupportRecovery(second);

    // One shared subscription serves all waiting recovery listeners.
    expect(subscribeSharedCardDbReadyMock).toHaveBeenCalledTimes(1);
    expect(cardDbReadyListeners.size).toBe(1);

    for (const listener of [...cardDbReadyListeners]) listener();
    expect(first).toHaveBeenCalledTimes(1);
    expect(second).toHaveBeenCalledTimes(1);

    unsubFirst();
    expect(cardDbReadyListeners.size).toBe(1);
    unsubSecond();
    expect(cardDbReadyListeners.size).toBe(0);

    // Re-subscribing after detaching re-attaches, and cache reset cleans up.
    const third = vi.fn();
    subscribeCardSupportRecovery(third);
    expect(subscribeSharedCardDbReadyMock).toHaveBeenCalledTimes(2);
    expect(cardDbReadyListeners.size).toBe(1);

    resetCardSupportCache();
    expect(cardDbReadyListeners.size).toBe(0);
  });
});
