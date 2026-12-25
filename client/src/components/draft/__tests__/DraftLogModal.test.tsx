import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, within } from "@testing-library/react";

import type { DraftCardInstance, DraftPlayerView, DraftPlayerViewFields } from "../../../adapter/draft-adapter";
import { EMPTY_DRAFT_POOL_GROUPS } from "../../../adapter/draft-adapter";
import { DraftLogModal } from "../DraftLogModal";

vi.mock("../DraftCardFace", () => ({
  useDraftCardFace: (cardName: string) => ({
    src: null,
    displayName: cardName,
    hasAlternateFace: false,
    toggleFace: () => {},
  }),
}));

afterEach(cleanup);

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

function makeView(overrides: Partial<DraftPlayerViewFields> = {}): DraftPlayerView {
  return {
    status: "Deckbuilding",
    kind: "Quick",
    launch_capability: "None",
    distribution: "PickAndPass",
    commanders_required: 0,
    current_pack_number: 2,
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
        has_submitted_deck: false,
        pick_status: "Picked",
        active_pack_count: 0,
        drafted_card_count: 2,
        face_up_draft_cards: [],
      },
      {
        seat_index: 1,
        display_name: "Bot 1",
        is_bot: true,
        connected: true,
        has_submitted_deck: false,
        pick_status: "Picked",
        active_pack_count: 0,
        drafted_card_count: 2,
        face_up_draft_cards: [],
      },
    ],
    cards_per_pack: 2,
    pick_steps_per_pack: 2,
    pack_count: 2,
    min_deck_size: 40,
    addable_cards: ["Plains", "Island", "Swamp", "Mountain", "Forest"],
    timer_remaining_ms: null,
    standings: [],
    current_round: 0,
    next_pairing_round: 1,
    tournament_format: "Swiss",
    pod_policy: "Casual",
    pairings: [],
    match_config: { match_type: "Bo1", format: "Standard" } as DraftPlayerView["match_config"],
    ...overrides,
  };
}

describe("DraftLogModal", () => {
  it("steps through the viewer's own picks and notes hidden seats before completion", () => {
    const bolt = makeCard("c1", "Lightning Bolt");
    const bear = makeCard("c2", "Grizzly Bears");
    const opt = makeCard("c3", "Opt");
    const view = makeView({
      status: "Deckbuilding",
      draft_log: {
        seats: [
          {
            seat_index: 0,
            picks: [
              {
                pack_number: 0,
                pick_number: 0,
                pack_instance_ids: ["c1", "c2"],
                picked_instance_ids: ["c1"],
              },
              {
                pack_number: 1,
                pick_number: 0,
                pack_instance_ids: ["c3"],
                picked_instance_ids: ["c3"],
              },
            ],
          },
        ],
        cards: { c1: bolt, c2: bear, c3: opt },
      },
    });
    const onClose = vi.fn();

    render(<DraftLogModal view={view} onClose={onClose} />);

    const dialog = screen.getByRole("dialog", { name: "Draft Log" });
    expect(within(dialog).getByText("Other seats' picks unlock once the draft completes.")).toBeInTheDocument();
    expect(within(dialog).getByText("Pack 1, Pick 1")).toBeInTheDocument();
    expect(within(dialog).getByText("Picked: Lightning Bolt")).toBeInTheDocument();

    const boltTile = dialog.querySelector('[data-draft-log-card="c1"]');
    const bearTile = dialog.querySelector('[data-draft-log-card="c2"]');
    expect(boltTile).toHaveAttribute("data-draft-log-picked", "true");
    expect(bearTile).toHaveAttribute("data-draft-log-picked", "false");

    // Step to Pack 2 Pick 1 via Next button.
    fireEvent.click(within(dialog).getByRole("button", { name: "Next pick" }));
    expect(within(dialog).getByText("Pack 2, Pick 1")).toBeInTheDocument();
    expect(within(dialog).getByText("Picked: Opt")).toBeInTheDocument();

    // Step back with ArrowLeft keyboard shortcut.
    fireEvent.keyDown(window, { key: "ArrowLeft" });
    expect(within(dialog).getByText("Pack 1, Pick 1")).toBeInTheDocument();

    // Jump directly to Pack 2 with Pack tab.
    fireEvent.click(within(dialog).getByRole("button", { name: "Pack 2" }));
    expect(within(dialog).getByText("Pack 2, Pick 1")).toBeInTheDocument();

    // Escape closes the modal.
    fireEvent.keyDown(window, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("switches between all seats once the draft is complete", () => {
    const bolt = makeCard("c1", "Lightning Bolt");
    const counterspell = makeCard("c2", "Counterspell");
    const view = makeView({
      status: "Complete",
      draft_log: {
        seats: [
          {
            seat_index: 0,
            picks: [
              {
                pack_number: 0,
                pick_number: 0,
                pack_instance_ids: ["c1", "c2"],
                picked_instance_ids: ["c1"],
              },
            ],
          },
          {
            seat_index: 1,
            picks: [
              {
                pack_number: 0,
                pick_number: 0,
                pack_instance_ids: ["c2"],
                picked_instance_ids: ["c2"],
              },
            ],
          },
        ],
        cards: { c1: bolt, c2: counterspell },
      },
    });

    render(<DraftLogModal view={view} onClose={() => {}} />);

    const dialog = screen.getByRole("dialog", { name: "Draft Log" });
    expect(within(dialog).queryByText("Other seats' picks unlock once the draft completes.")).toBeNull();
    expect(within(dialog).getByText("Picked: Lightning Bolt")).toBeInTheDocument();

    const botTab = within(dialog).getByRole("tab", { name: /Bot 1/i });
    fireEvent.click(botTab);
    expect(botTab).toHaveAttribute("aria-selected", "true");
    expect(within(dialog).getByText("Picked: Counterspell")).toBeInTheDocument();
  });
});
