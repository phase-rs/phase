import { useState } from "react";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DraftCardInstance, DraftPlayerView, SeatPublicView } from "../../../adapter/draft-adapter";
import { getSharedAdapter } from "../../../adapter/wasm-adapter";
import { resetCardSupportCache } from "../../../services/cardSupport";
import type { DeckCompatibilityResult, UnsupportedCard } from "../../../services/deckCompatibility";
import { HoverCardPreview } from "../../card/HoverCardPreview";
import type { CardHoverInfo } from "../../card/CardPreview";
import { CardSupportBadge } from "../CardSupportBadge";
import { PackDisplay } from "../PackDisplay";
import { CardInspector } from "../workspace/CardInspector";

// Real `WasmAdapter`, `getSharedAdapter`, `useEngineCardData`, `HoverCardPreview`,
// `CardPreview`, `deckCompatibility`, `cardSupport`, `useCardSupport`,
// `CardSupportBadge`, `PackDisplay`, and `CardInspector` all run here. Only the
// worker boundary and image fetching are stubbed.
const mockWorkerClient = vi.hoisted(() => ({
  initialize: vi.fn().mockResolvedValue(undefined),
  loadCardDbFromUrl: vi.fn().mockResolvedValue(100),
  evaluateDeckCompatibility: vi.fn(),
  getCardFaceData: vi.fn(),
  getCardParseDetails: vi.fn().mockResolvedValue([]),
  getCardRulings: vi.fn().mockResolvedValue([]),
  dispose: vi.fn(),
}));

vi.unmock("../../../hooks/useCardSupport");

vi.mock("../../../adapter/engine-worker-client", () => ({
  EngineWorkerClient: vi.fn().mockImplementation(function () {
    return mockWorkerClient;
  }),
}));

vi.mock("../../../hooks/useCardImage", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../../hooks/useCardImage")>()),
  useCardImage: () => ({ src: "/card.png", isLoading: false }),
}));

const AGENT_ORACLE_TEXT =
  "Draft this card face up.\nInstead of drafting a card from a booster pack, you may draft each card in that booster pack, one at a time. If you do, turn this card face down and you can't draft cards for the rest of this draft round.";
const AGENT_CLAUSE =
  "Draft this card face up. / Instead of drafting a card from a booster pack, you may draft each card in that booster pack, one at a time. / If you do, turn this card face down and you can't draft cards for the rest of this draft round.";
const DEAL_BROKER_CLAUSE =
  "Draft this card face up. / Immediately after the draft, you may reveal a card in your card pool. / Each other player may offer you one card in their card pool in exchange. / You may accept any one offer.";
const LEOVOLDS_OPERATIVE_CLAUSE =
  "Draft this card face up. / As you draft a card, you may draft an additional card from that booster pack. / If you do, turn this card face down, then pass the next booster pack without drafting a card from it.";
const CANAL_DREDGER_CLAUSE =
  "Draft this card face up. / Each player passes the last card from each booster pack to a player who drafted a card named Canal Dredger.";

const UNSUPPORTED_BY_NAME: Record<string, UnsupportedCard> = {
  "Agent of Acquisitions": {
    name: "Agent of Acquisitions",
    entry_names: ["Agent of Acquisitions"],
    gaps: ["Misparse:missing_effect"],
    gap_details: [{ handler: "Misparse:missing_effect", source_text: AGENT_CLAUSE }],
  },
  "Deal Broker": {
    name: "Deal Broker",
    entry_names: ["Deal Broker"],
    gaps: ["Misparse:missing_effect"],
    gap_details: [{ handler: "Misparse:missing_effect", source_text: DEAL_BROKER_CLAUSE }],
  },
  "Leovold's Operative": {
    name: "Leovold's Operative",
    entry_names: ["Leovold's Operative"],
    gaps: ["Misparse:missing_effect"],
    gap_details: [{ handler: "Misparse:missing_effect", source_text: LEOVOLDS_OPERATIVE_CLAUSE }],
  },
  "Canal Dredger": {
    name: "Canal Dredger",
    entry_names: ["Canal Dredger"],
    gaps: ["Misparse:missing_effect"],
    gap_details: [{ handler: "Misparse:missing_effect", source_text: CANAL_DREDGER_CLAUSE }],
  },
};

function evaluatePrintedCards(request: { main_deck?: string[] }): DeckCompatibilityResult {
  const unique = [...new Set(request.main_deck ?? [])];
  const unsupported_cards: UnsupportedCard[] = [];
  for (const name of unique) {
    const gap = UNSUPPORTED_BY_NAME[name];
    if (gap) unsupported_cards.push(gap);
  }
  return {
    standard: { compatible: true, reasons: [] },
    commander: { compatible: true, reasons: [] },
    bo3_ready: false,
    unknown_cards: [],
    selected_format_compatible: null,
    selected_format_reasons: [],
    color_identity: [],
    color_distribution: [],
    coverage: {
      total_unique: unique.length,
      supported_unique: Math.max(0, unique.length - unsupported_cards.length),
      unsupported_cards,
    },
  };
}

function makeCard(
  instanceId: string,
  name: string,
  collectorNumber: string,
  cmc: number,
): DraftCardInstance {
  return {
    instance_id: instanceId,
    name,
    set_code: "cns",
    collector_number: collectorNumber,
    rarity: "rare",
    colors: [],
    cmc,
    type_line: "Artifact Creature — Construct",
  };
}

function makeEightSeatQuickDraftView(pack: DraftCardInstance[]): DraftPlayerView {
  const seats: SeatPublicView[] = Array.from({ length: 8 }, (_, index) => ({
    seat_index: index,
    display_name: index === 0 ? "You" : `Bot ${index}`,
    is_bot: index !== 0,
    connected: true,
    has_submitted_deck: false,
    pick_status: "Pending",
    active_pack_count: 1,
    drafted_card_count: 0,
    face_up_draft_cards: [],
  }));
  return {
    status: "Drafting",
    kind: "Quick",
    launch_capability: "None",
    distribution: "PickAndPass",
    commanders_required: 0,
    current_pack_number: 0,
    pick_number: 0,
    pass_direction: "Left",
    current_pack: pack,
    pool: [],
    draft_effects: [],
    pool_groups: {
      color_groups: [],
      type_groups: [],
      cmc_groups: [],
      rarity_groups: [],
      type_filter_options: [],
      color_filter_options: [],
      color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
      workspace_capabilities: { rarity_group_order: [] },
      workspace_row_classification: {
        creature_instance_ids: [],
        noncreature_instance_ids: [],
      },
    },
    seats,
    cards_per_pack: 15,
    required_pick_count: 1,
    pick_selection_mode: "Direct",
    pick_steps_per_pack: 15,
    pack_count: 3,
    min_deck_size: 40,
    addable_cards: [],
    timer_remaining_ms: null,
    standings: [],
    current_round: 0,
    next_pairing_round: 1,
    tournament_format: "Swiss",
    pod_policy: "Competitive",
    pairings: [],
    match_config: { match_type: "Bo1" },
  };
}

async function flushMicrotasks(turns = 8) {
  for (let i = 0; i < turns; i += 1) {
    await Promise.resolve();
  }
}

beforeEach(() => {
  vi.useFakeTimers();
  getSharedAdapter().dispose();
  resetCardSupportCache();
  mockWorkerClient.initialize.mockReset().mockResolvedValue(undefined);
  mockWorkerClient.loadCardDbFromUrl.mockReset().mockResolvedValue(100);
  mockWorkerClient.evaluateDeckCompatibility
    .mockReset()
    .mockImplementation(async (request: { main_deck?: string[] }) => evaluatePrintedCards(request));
  mockWorkerClient.getCardFaceData.mockReset().mockImplementation(async (name: string) => ({
    name,
    card_type: { supertypes: [], core_types: ["Artifact", "Creature"], subtypes: ["Construct"] },
    oracle_text: name === "Agent of Acquisitions" ? AGENT_ORACLE_TEXT : "Draft this card face up.",
    keywords: [],
    abilities: [],
    triggers: [],
    static_abilities: [],
    replacements: [],
  }));
  mockWorkerClient.getCardParseDetails.mockReset().mockResolvedValue([]);
  mockWorkerClient.getCardRulings.mockReset().mockResolvedValue([]);
  mockWorkerClient.dispose.mockReset();
});

afterEach(() => {
  cleanup();
  getSharedAdapter().dispose();
  resetCardSupportCache();
  vi.useRealTimers();
});

describe("mounted card-support recovery when the shared card database becomes ready", () => {
  it("recovers Agent of Acquisitions' pack warning on the same card when hovering loads the shared database after retries are exhausted", async () => {
    mockWorkerClient.loadCardDbFromUrl.mockRejectedValue(new Error("database offline"));

    const agent = makeCard("agent-1", "Agent of Acquisitions", "54", 2);
    const librarian = makeCard("lib-1", "Cogwork Librarian", "58", 4);
    const view = makeEightSeatQuickDraftView([agent, librarian]);

    function QuickDraftOpeningPack() {
      const [hoveredCard, setHoveredCard] = useState<CardHoverInfo | null>(null);
      return (
        <>
          <PackDisplay
            controller={{
              kind: "pod-single-confirm",
              view,
              selectedCard: null,
              interactionLocked: false,
              selectCard: vi.fn(),
              confirmPick: vi.fn().mockResolvedValue(undefined),
              pickCardWithDraftEffect: vi.fn(),
              autoPickCard: vi.fn(),
            }}
            presentation={{ packScale: 1, setPackScale: () => {} }}
            onCardHover={setHoveredCard}
          />
          <HoverCardPreview card={hoveredCard} mode="side" hoverDelayMs={0} />
        </>
      );
    }

    const { container } = render(<QuickDraftOpeningPack />);
    const agentSlot = container.querySelector<HTMLElement>("[data-instance-id='agent-1']")!;
    const libSlot = container.querySelector<HTMLElement>("[data-instance-id='lib-1']")!;

    // Initial lookup fails.
    await act(async () => {
      await flushMicrotasks();
    });
    expect(mockWorkerClient.loadCardDbFromUrl).toHaveBeenCalledTimes(1);
    expect(agentSlot.querySelector("[data-card-support]")).toBeNull();

    // Exhaust all three bounded retries (1s, 2s, 4s).
    for (const delay of [1_000, 2_000, 4_000] as const) {
      const before = mockWorkerClient.loadCardDbFromUrl.mock.calls.length;
      await act(async () => {
        await vi.advanceTimersByTimeAsync(delay);
        await flushMicrotasks();
      });
      expect(mockWorkerClient.loadCardDbFromUrl.mock.calls.length).toBeGreaterThan(before);
      expect(agentSlot.querySelector("[data-card-support]")).toBeNull();
    }

    const exhaustedLoadCalls = mockWorkerClient.loadCardDbFromUrl.mock.calls.length;
    expect(exhaustedLoadCalls).toBeGreaterThanOrEqual(4);

    // Retries are exhausted: advancing time further schedules no additional attempt.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
      await flushMicrotasks();
    });
    expect(mockWorkerClient.loadCardDbFromUrl).toHaveBeenCalledTimes(exhaustedLoadCalls);
    expect(mockWorkerClient.evaluateDeckCompatibility).not.toHaveBeenCalled();

    // Database recovers; player hovers Agent of Acquisitions in the same opening pack.
    mockWorkerClient.loadCardDbFromUrl.mockResolvedValue(100);
    await act(async () => {
      fireEvent.mouseEnter(agentSlot);
      await flushMicrotasks(12);
    });

    // The preview drove the shared database load, and the same mounted pack card now shows the warning
    // before any pick or lookup from another mounted card.
    expect(mockWorkerClient.getCardFaceData).toHaveBeenCalledWith("Agent of Acquisitions");
    expect(mockWorkerClient.loadCardDbFromUrl).toHaveBeenCalledTimes(exhaustedLoadCalls + 1);
    expect(mockWorkerClient.evaluateDeckCompatibility).toHaveBeenCalledTimes(1);
    expect(container.querySelector("[data-instance-id='agent-1']")).toBe(agentSlot);

    const badge = within(agentSlot).getByRole("button", {
      name: /Instead of drafting a card from a booster pack/,
    });
    expect(badge).toHaveAttribute("data-card-support", "unsupported");
    expect(libSlot.querySelector("[data-card-support]")).toBeNull();
  });

  it("recovers mounted badge and CardInspector in one batch when warmCardDatabase or a recreated shared adapter loads the DB", async () => {
    mockWorkerClient.loadCardDbFromUrl.mockRejectedValue(new Error("database offline"));

    const { container } = render(
      <>
        <div data-testid="pack-badge">
          <CardSupportBadge cardName="Agent of Acquisitions" />
        </div>
        <CardInspector
          card={{ name: "Deal Broker" }}
          emptyLabel="Select a card"
        />
      </>,
    );

    // Exhaust initial attempt + 3 retries.
    await act(async () => {
      await flushMicrotasks();
      await vi.advanceTimersByTimeAsync(1_000);
      await flushMicrotasks();
      await vi.advanceTimersByTimeAsync(2_000);
      await flushMicrotasks();
      await vi.advanceTimersByTimeAsync(4_000);
      await flushMicrotasks();
    });
    expect(screen.getByTestId("pack-badge").querySelector("[data-card-support]")).toBeNull();
    expect(container.querySelector("[data-card-inspector-support]")).toBeNull();

    // Dispose and recreate the shared adapter before the database recovers, proving recovery survives singleton reset.
    getSharedAdapter().dispose();
    mockWorkerClient.loadCardDbFromUrl.mockResolvedValue(100);
    await act(async () => {
      await getSharedAdapter().warmCardDatabase();
      await flushMicrotasks(12);
    });

    // Both mounted surfaces recover in one batched compatibility check.
    expect(mockWorkerClient.evaluateDeckCompatibility).toHaveBeenCalledTimes(1);
    expect(
      within(screen.getByTestId("pack-badge")).getByRole("button", {
        name: /Instead of drafting a card from a booster pack/,
      }),
    ).toHaveAttribute("data-card-support", "unsupported");
    expect(container.querySelector("[data-card-inspector-support='unsupported']")).toHaveTextContent(
      DEAL_BROKER_CLAUSE,
    );
  });

  it("preserves retry bound, stale-name guard, and unmount guard across shared-DB recovery", async () => {
    mockWorkerClient.loadCardDbFromUrl.mockRejectedValue(new Error("database offline"));

    function Harness({ cardName, showSecond }: { cardName: string; showSecond: boolean }) {
      return (
        <>
          <div data-testid="primary">
            <CardSupportBadge cardName={cardName} />
          </div>
          {showSecond && (
            <div data-testid="unmounting">
              <CardSupportBadge cardName="Canal Dredger" />
            </div>
          )}
        </>
      );
    }

    const { rerender } = render(<Harness cardName="Leovold's Operative" showSecond />);

    // Exhaust initial attempt + 3 retries.
    await act(async () => {
      await flushMicrotasks();
      await vi.advanceTimersByTimeAsync(1_000);
      await flushMicrotasks();
      await vi.advanceTimersByTimeAsync(2_000);
      await flushMicrotasks();
      await vi.advanceTimersByTimeAsync(4_000);
      await flushMicrotasks();
    });
    const exhaustedCalls = mockWorkerClient.loadCardDbFromUrl.mock.calls.length;
    expect(exhaustedCalls).toBeGreaterThanOrEqual(4);

    // Unmount Canal Dredger before recovery so it must not be queried when the DB loads.
    rerender(<Harness cardName="Leovold's Operative" showSecond={false} />);

    // DB loads, but evaluateDeckCompatibility rejects once: recovery runs once and does NOT restart timer retries.
    mockWorkerClient.loadCardDbFromUrl.mockResolvedValue(100);
    mockWorkerClient.evaluateDeckCompatibility.mockRejectedValueOnce(new Error("compat failed"));
    await act(async () => {
      await getSharedAdapter().getCardFaceData("Leovold's Operative");
      await flushMicrotasks(12);
    });
    expect(mockWorkerClient.evaluateDeckCompatibility).toHaveBeenCalledTimes(1);
    expect(mockWorkerClient.evaluateDeckCompatibility).toHaveBeenCalledWith(
      expect.objectContaining({ main_deck: ["Leovold's Operative"] }),
    );
    expect(screen.getByTestId("primary").querySelector("[data-card-support]")).toBeNull();

    // Retry bound stays exhausted: advancing timers does not trigger more compatibility retries.
    await act(async () => {
      await vi.advanceTimersByTimeAsync(10_000);
      await flushMicrotasks();
    });
    expect(mockWorkerClient.evaluateDeckCompatibility).toHaveBeenCalledTimes(1);

    // Stale-name guard: switch primary card to a second unsupported card while an in-flight recovery settles.
    let resolveLate!: (result: DeckCompatibilityResult) => void;
    let markLateStarted!: () => void;
    const lateStarted = new Promise<void>((resolve) => { markLateStarted = resolve; });
    mockWorkerClient.evaluateDeckCompatibility.mockImplementationOnce(
      () => new Promise<DeckCompatibilityResult>((resolve) => {
        resolveLate = resolve;
        markLateStarted();
      }),
    );
    // Start a fresh recovery via a new DB-ready transition after singleton reset.
    getSharedAdapter().dispose();
    await act(async () => {
      await getSharedAdapter().getCardFaceData("Leovold's Operative");
      await lateStarted;
      await flushMicrotasks();
    });

    // Switch to Deal Broker and confirm its warning renders before the stale reply arrives.
    rerender(<Harness cardName="Deal Broker" showSecond={false} />);
    await act(async () => {
      await flushMicrotasks(12);
    });
    expect(
      within(screen.getByTestId("primary")).getByRole("button", {
        name: /Immediately after the draft, you may reveal a card in your card pool/,
      }),
    ).toHaveAttribute("data-card-support", "unsupported");

    // Let the stale Leovold's Operative reply arrive; Deal Broker's warning must stay intact.
    await act(async () => {
      resolveLate(evaluatePrintedCards({ main_deck: ["Leovold's Operative"] }));
      await flushMicrotasks(12);
    });
    expect(
      within(screen.getByTestId("primary")).getByRole("button", {
        name: /Immediately after the draft, you may reveal a card in your card pool/,
      }),
    ).toHaveAttribute("data-card-support", "unsupported");
  });
});
