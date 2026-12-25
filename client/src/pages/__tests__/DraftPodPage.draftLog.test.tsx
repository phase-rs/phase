import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { DraftCardInstance, DraftPlayerView, DraftPlayerViewFields } from "../../adapter/draft-adapter";
import { EMPTY_DRAFT_POOL_GROUPS } from "../../adapter/draft-adapter";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";
import { DraftPodPage } from "../DraftPodPage";

vi.mock("../../components/draft/DraftCardFace", () => ({
  useDraftCardFace: (cardName: string) => ({
    src: null,
    displayName: cardName,
    hasAlternateFace: false,
    toggleFace: () => {},
  }),
}));

afterEach(() => {
  cleanup();
  useMultiplayerDraftStore.setState({
    phase: "idle",
    role: null,
    seatIndex: null,
    draftCode: null,
    view: null,
    standings: [],
    pairings: [],
    currentRound: 0,
    nextPairingRound: 1,
    error: null,
  });
});

function card(id: string, name: string): DraftCardInstance {
  return {
    instance_id: id,
    name,
    set_code: "TST",
    collector_number: "1",
    rarity: "common",
    colors: ["W"],
    cmc: 1,
    type_line: "Creature",
  };
}

function makePodView(overrides: Partial<DraftPlayerViewFields> = {}): DraftPlayerView {
  return {
    status: "Complete",
    kind: "Premier",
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
        display_name: "Alice",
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
        display_name: "Bot Bob",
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
    addable_cards: ["Plains"],
    timer_remaining_ms: null,
    standings: [
      {
        seat_index: 0,
        display_name: "Alice",
        match_wins: 1,
        match_losses: 0,
        game_wins: 2,
        game_losses: 0,
      },
      {
        seat_index: 1,
        display_name: "Bot Bob",
        match_wins: 0,
        match_losses: 1,
        game_wins: 0,
        game_losses: 2,
      },
    ],
    current_round: 1,
    next_pairing_round: 2,
    tournament_format: "Swiss",
    pod_policy: "Casual",
    post_draft_play: "TournamentPairings",
    deck_submission_open: false,
    pairings: [],
    match_config: { match_type: "Bo1", format: "Standard" } as DraftPlayerView["match_config"],
    ...overrides,
  };
}

describe("DraftPodPage Draft Log reachability", () => {
  it("opens the multi-seat Draft Log from pod results (CompleteView)", () => {
    const view = makePodView({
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
          c1: card("c1", "Savannah Lions"),
          c2: card("c2", "Swords to Plowshares"),
        },
      },
    });

    useMultiplayerDraftStore.setState({
      phase: "complete",
      role: "host",
      seatIndex: 0,
      draftCode: "PODLOG",
      view,
      standings: view.standings,
    });

    render(
      <MemoryRouter>
        <DraftPodPage />
      </MemoryRouter>,
    );

    const openBtn = screen.getByRole("button", { name: "Draft Log" });
    fireEvent.click(openBtn);
    const dialog = screen.getByRole("dialog", { name: "Draft Log" });
    expect(within(dialog).getByText("Picked: Savannah Lions")).toBeInTheDocument();

    fireEvent.click(within(dialog).getByRole("tab", { name: /Bot Bob/i }));
    expect(within(dialog).getByText("Picked: Swords to Plowshares")).toBeInTheDocument();
  });

  it("opens the viewer's Draft Log from between-round standings (RoundCompleteView)", () => {
    const view = makePodView({
      status: "RoundComplete",
      draft_log: {
        visibility: "OwnSeatUntilComplete",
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
        ],
        cards: {
          c1: card("c1", "Savannah Lions"),
          c2: card("c2", "Swords to Plowshares"),
        },
      },
    });

    useMultiplayerDraftStore.setState({
      phase: "roundComplete",
      role: "host",
      seatIndex: 0,
      draftCode: "PODRND",
      currentRound: 1,
      nextPairingRound: 2,
      standings: view.standings,
      view,
    });

    render(
      <MemoryRouter>
        <DraftPodPage />
      </MemoryRouter>,
    );

    const openBtn = screen.getByRole("button", { name: "Draft Log" });
    fireEvent.click(openBtn);
    const dialog = screen.getByRole("dialog", { name: "Draft Log" });
    expect(within(dialog).getByText("Other seats' picks unlock once the draft completes.")).toBeInTheDocument();
    expect(within(dialog).getByText("Picked: Savannah Lions")).toBeInTheDocument();

    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog", { name: "Draft Log" })).toBeNull();
  });
});
