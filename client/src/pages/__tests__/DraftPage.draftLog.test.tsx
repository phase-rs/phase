// @vitest-environment happy-dom

import type { ReactNode } from "react";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DraftCardInstance, DraftPlayerView } from "../../adapter/draft-adapter";
import { EMPTY_DRAFT_POOL_GROUPS } from "../../adapter/draft-adapter";
import { useDraftStore } from "../../stores/draftStore";
import { DraftPage } from "../DraftPage";

vi.mock("../../services/quickDraftPersistence", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../services/quickDraftPersistence")>()),
  cleanupQuickDraftLifecycle: vi.fn(async () => undefined),
  drainQuickDraftPersistence: vi.fn(async () => undefined),
  inspectActiveQuickDraftLifecycle: vi.fn(async () => null),
  persistQuickDraftSnapshot: vi.fn(async () => undefined),
}));

vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));
vi.mock("../../components/menu/MenuShell", () => ({
  MenuShell: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("../../components/draft/DraftCardFace", () => ({
  useDraftCardFace: (cardName: string) => ({
    src: null,
    displayName: cardName,
    hasAlternateFace: false,
    toggleFace: () => {},
  }),
}));

function makeCard(id: string, name: string): DraftCardInstance {
  return {
    instance_id: id,
    name,
    set_code: "TST",
    collector_number: "1",
    rarity: "common",
    colors: ["R"],
    cmc: 1,
    type_line: "Instant",
  };
}

function makeCompletedQuickDraftView(): DraftPlayerView {
  return {
    status: "Complete",
    kind: "Quick",
    launch_capability: "None",
    distribution: "PickAndPass",
    commanders_required: 0,
    current_pack_number: 3,
    pick_number: 0,
    pass_direction: "Left",
    current_pack: null,
    required_pick_count: 0,
    pick_selection_mode: "Direct",
    pool: [],
    draft_effects: [],
    pool_groups: EMPTY_DRAFT_POOL_GROUPS,
    seats: [
      {
        seat_index: 0,
        display_name: "You",
        is_bot: false,
        connected: true,
        has_submitted_deck: true,
        pick_status: "Picked",
        active_pack_count: 0,
        drafted_card_count: 1,
        face_up_draft_cards: [],
      },
      {
        seat_index: 1,
        display_name: "Bot 1",
        is_bot: true,
        connected: true,
        has_submitted_deck: true,
        pick_status: "Picked",
        active_pack_count: 0,
        drafted_card_count: 1,
        face_up_draft_cards: [],
      },
    ],
    cards_per_pack: 2,
    pick_steps_per_pack: 2,
    pack_count: 1,
    min_deck_size: 40,
    addable_cards: ["Mountain"],
    timer_remaining_ms: null,
    standings: [],
    current_round: 0,
    next_pairing_round: 1,
    tournament_format: "Swiss",
    pod_policy: "Casual",
    pairings: [],
    match_config: { match_type: "Bo1", format: "Standard" } as DraftPlayerView["match_config"],
    draft_log: {
      visibility: "AllSeats",
      seats: [
        {
          seat_index: 0,
          packs: [
            {
              pack_number: 0,
              picks: [
                {
                  pack_number: 0,
                  pick_number: 0,
                  pack_cards: [
                    { instance_id: "c1", picked: true },
                    { instance_id: "c2", picked: false },
                  ],
                  picked_instance_ids: ["c1"],
                },
              ],
            },
          ],
        },
        {
          seat_index: 1,
          packs: [
            {
              pack_number: 0,
              picks: [
                {
                  pack_number: 0,
                  pick_number: 0,
                  pack_cards: [{ instance_id: "c2", picked: true }],
                  picked_instance_ids: ["c2"],
                },
              ],
            },
          ],
        },
      ],
      cards: {
        c1: makeCard("c1", "Lightning Bolt"),
        c2: makeCard("c2", "Counterspell"),
      },
    },
  };
}

describe("DraftPage Quick Draft Draft Log reachability", () => {
  beforeEach(() => {
    useDraftStore.getState().reset();
  });

  afterEach(() => {
    cleanup();
    useDraftStore.getState().reset();
  });

  it("opens the Draft Log from Quick Draft's format picker (launching)", () => {
    useDraftStore.setState({
      phase: "launching",
      view: makeCompletedQuickDraftView(),
      runFormat: "run",
      runState: null,
    });

    render(
      <MemoryRouter>
        <DraftPage />
      </MemoryRouter>,
    );

    const openBtn = screen.getByRole("button", { name: "Draft Log" });
    fireEvent.click(openBtn);
    const dialog = screen.getByRole("dialog", { name: "Draft Log" });
    expect(within(dialog).getByText("Picked: Lightning Bolt")).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("tab", { name: /Bot 1/i }));
    expect(within(dialog).getByText("Picked: Counterspell")).toBeInTheDocument();
  });

  it("opens the Draft Log from Quick Draft's between-match screen (playing)", () => {
    useDraftStore.setState({
      phase: "playing",
      view: makeCompletedQuickDraftView(),
      runFormat: "run",
      runState: {
        format: "run",
        results: [{ gameId: "g-1", result: "win" }],
        playerDeck: ["Lightning Bolt"],
        opponentDeck: ["Counterspell"],
        usedBotSeats: [1],
      },
    });

    render(
      <MemoryRouter>
        <DraftPage />
      </MemoryRouter>,
    );

    const openBtn = screen.getByRole("button", { name: "Draft Log" });
    fireEvent.click(openBtn);
    const dialog = screen.getByRole("dialog", { name: "Draft Log" });
    expect(within(dialog).getByText("Picked: Lightning Bolt")).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog", { name: "Draft Log" })).toBeNull();
  });

  it("opens the Draft Log from Quick Draft's results screen (complete)", () => {
    useDraftStore.setState({
      phase: "complete",
      view: makeCompletedQuickDraftView(),
      runFormat: "run",
      runState: {
        format: "run",
        results: [
          { gameId: "g-1", result: "win" },
          { gameId: "g-2", result: "win" },
          { gameId: "g-3", result: "win" },
        ],
        playerDeck: ["Lightning Bolt"],
        opponentDeck: ["Counterspell"],
        usedBotSeats: [1],
      },
    });

    render(
      <MemoryRouter>
        <DraftPage />
      </MemoryRouter>,
    );

    const openBtn = screen.getByRole("button", { name: "Draft Log" });
    fireEvent.click(openBtn);
    const dialog = screen.getByRole("dialog", { name: "Draft Log" });
    expect(within(dialog).getByText("Picked: Lightning Bolt")).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("tab", { name: /Bot 1/i }));
    expect(within(dialog).getByText("Picked: Counterspell")).toBeInTheDocument();
  });
});
