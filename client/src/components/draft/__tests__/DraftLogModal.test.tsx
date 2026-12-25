import { useRef, useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import type { DraftCardInstance, DraftPlayerView, DraftPlayerViewFields } from "../../../adapter/draft-adapter";
import { EMPTY_DRAFT_POOL_GROUPS } from "../../../adapter/draft-adapter";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { DraftLogModal } from "../DraftLogModal";

vi.mock("../DraftCardFace", () => ({
  useDraftCardFace: (cardName: string) => ({
    src: null,
    displayName: cardName,
    hasAlternateFace: false,
    toggleFace: () => {},
  }),
}));

vi.mock("../../card/CardPreview", () => ({
  CardPreview: ({ cardName }: { cardName: string | null }) => (
    <div data-card-preview="" data-testid="draft-log-hover-preview">
      {cardName}
    </div>
  ),
}));

afterEach(() => {
  cleanup();
  usePreferencesStore.setState({ cardPreviewMode: "follow", cardPreviewHoverDelayMs: 0 });
});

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
  it("renders engine-supplied pack groups, picked annotations, pluralized pack counts, and OwnSeatUntilComplete notice", async () => {
    const bolt = makeCard("c1", "Lightning Bolt");
    const bear = makeCard("c2", "Grizzly Bears");
    const opt = makeCard("c3", "Opt");
    const view = makeView({
      status: "Deckbuilding",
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
              {
                pack_number: 1,
                picks: [
                  {
                    pack_number: 1,
                    pick_number: 0,
                    pack_cards: [{ instance_id: "c3", picked: true }],
                    picked_instance_ids: ["c3"],
                  },
                ],
              },
            ],
          },
        ],
        cards: { c1: bolt, c2: bear, c3: opt },
      },
    });
    const onClose = vi.fn();

    render(<DraftLogModal view={view} onClose={onClose} />);
    await act(() => new Promise<number>(requestAnimationFrame));

    const dialog = screen.getByRole("dialog", { name: "Draft Log" });
    expect(within(dialog).getByText("Other seats' picks unlock once the draft completes.")).toBeInTheDocument();
    expect(within(dialog).getByText("Pack 1, Pick 1")).toBeInTheDocument();
    expect(within(dialog).getByText("Picked: Lightning Bolt")).toBeInTheDocument();
    expect(within(dialog).getByText("2 cards in pack")).toBeInTheDocument();

    const boltTile = dialog.querySelector('[data-draft-log-card="c1"]');
    const bearTile = dialog.querySelector('[data-draft-log-card="c2"]');
    expect(boltTile).toHaveAttribute("data-draft-log-picked", "true");
    expect(bearTile).toHaveAttribute("data-draft-log-picked", "false");

    // Step to Pack 2 Pick 1 via Next button: singular 1-card pack uses singular plural form.
    fireEvent.click(within(dialog).getByRole("button", { name: "Next pick" }));
    expect(within(dialog).getByText("Pack 2, Pick 1")).toBeInTheDocument();
    expect(within(dialog).getByText("Picked: Opt")).toBeInTheDocument();
    expect(within(dialog).getByText("1 card in pack")).toBeInTheDocument();

    // Step back with ArrowLeft keyboard shortcut.
    fireEvent.keyDown(dialog, { key: "ArrowLeft" });
    expect(within(dialog).getByText("Pack 1, Pick 1")).toBeInTheDocument();

    // Jump directly to Pack 2 with Pack tab.
    fireEvent.click(within(dialog).getByRole("button", { name: "Pack 2" }));
    expect(within(dialog).getByText("Pack 2, Pick 1")).toBeInTheDocument();

    // Escape closes the modal.
    fireEvent.keyDown(dialog, { key: "Escape" });
    expect(onClose).toHaveBeenCalledTimes(1);
  });

  it("shows no unlock notice for a completed partial one-seat log when visibility is AllSeats", () => {
    const bolt = makeCard("c1", "Lightning Bolt");
    const view = makeView({
      status: "Complete",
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
                    pack_cards: [{ instance_id: "c1", picked: true }],
                    picked_instance_ids: ["c1"],
                  },
                ],
              },
            ],
          },
        ],
        cards: { c1: bolt },
      },
    });

    render(<DraftLogModal view={view} onClose={() => {}} />);

    const dialog = screen.getByRole("dialog", { name: "Draft Log" });
    expect(within(dialog).queryByText("Other seats' picks unlock once the draft completes.")).toBeNull();
    expect(
      within(dialog).queryByText(
        "Other seats' picks remain hidden while post-draft play takes place outside this session.",
      ),
    ).toBeNull();
  });

  it("shows the outside-draft visibility notice for OwnSeatOnly projections (Commander Draft)", () => {
    const bolt = makeCard("c1", "Lightning Bolt");
    const view = makeView({
      status: "Complete",
      kind: "CommanderDraft",
      launch_capability: "CommanderMultiplayer",
      draft_log: {
        visibility: "OwnSeatOnly",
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
                    pack_cards: [{ instance_id: "c1", picked: true }],
                    picked_instance_ids: ["c1"],
                  },
                ],
              },
            ],
          },
        ],
        cards: { c1: bolt },
      },
    });

    render(<DraftLogModal view={view} onClose={() => {}} />);

    const dialog = screen.getByRole("dialog", { name: "Draft Log" });
    expect(within(dialog).queryByText("Other seats' picks unlock once the draft completes.")).toBeNull();
    expect(
      within(dialog).getByText(
        "Other seats' picks remain hidden while post-draft play takes place outside this session.",
      ),
    ).toBeInTheDocument();
  });

  it("switches between all seats once the draft is complete", () => {
    const bolt = makeCard("c1", "Lightning Bolt");
    const counterspell = makeCard("c2", "Counterspell");
    const view = makeView({
      status: "Complete",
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

  it("moves focus into the dialog, traps Tab in both directions, and restores focus after Escape and Close", async () => {
    const user = userEvent.setup();
    const bolt = makeCard("c1", "Lightning Bolt");
    const bear = makeCard("c2", "Grizzly Bears");
    const view = makeView({
      status: "Deckbuilding",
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
        cards: { c1: bolt, c2: bear },
      },
    });

    function Harness() {
      const [open, setOpen] = useState(false);
      const openerRef = useRef<HTMLButtonElement | null>(null);
      return (
        <div>
          <button type="button">Outside before</button>
          <button
            type="button"
            onClick={(event) => {
              openerRef.current = event.currentTarget;
              setOpen(true);
            }}
          >
            Draft Log
          </button>
          <button type="button">Outside after</button>
          {open && (
            <DraftLogModal
              view={view}
              onClose={() => setOpen(false)}
              returnFocusRef={openerRef}
            />
          )}
        </div>
      );
    }

    render(<Harness />);
    const opener = screen.getByRole("button", { name: "Draft Log" });
    const outsideBefore = screen.getByRole("button", { name: "Outside before" });
    const outsideAfter = screen.getByRole("button", { name: "Outside after" });

    // Open with Enter from the focused opener button.
    opener.focus();
    await user.keyboard("{Enter}");
    await act(() => new Promise<number>(requestAnimationFrame));

    const dialog = screen.getByRole("dialog", { name: "Draft Log" });
    const closeButton = within(dialog).getByRole("button", { name: "Close" });
    await waitFor(() => expect(closeButton).toHaveFocus());

    // Shift+Tab from the first tabbable wraps to the last tabbable inside the dialog.
    await user.tab({ shift: true });
    const lastTile = dialog.querySelector<HTMLElement>('[data-draft-log-card="c2"]')!;
    expect(lastTile).toHaveFocus();
    expect(outsideBefore).not.toHaveFocus();
    expect(outsideAfter).not.toHaveFocus();

    // Forward Tab from the last tabbable wraps back to the first tabbable (Close).
    await user.tab();
    expect(closeButton).toHaveFocus();
    expect(outsideBefore).not.toHaveFocus();
    expect(outsideAfter).not.toHaveFocus();

    // Escape dismisses and restores focus to the opening control.
    await user.keyboard("{Escape}");
    expect(screen.queryByRole("dialog", { name: "Draft Log" })).toBeNull();
    await waitFor(() => expect(opener).toHaveFocus());

    // Re-open with Enter and dismiss via Close button -> restores focus to opener.
    await user.keyboard("{Enter}");
    await act(() => new Promise<number>(requestAnimationFrame));
    const reopenedDialog = screen.getByRole("dialog", { name: "Draft Log" });
    await user.click(within(reopenedDialog).getByRole("button", { name: "Close" }));
    expect(screen.queryByRole("dialog", { name: "Draft Log" })).toBeNull();
    await waitFor(() => expect(opener).toHaveFocus());
  });

  it("keeps hover preview open while moving the mouse within a tile, dismisses on leave, and supports keyboard focus", () => {
    usePreferencesStore.setState({ cardPreviewMode: "follow", cardPreviewHoverDelayMs: 0 });
    const bolt = makeCard("c1", "Lightning Bolt");
    const view = makeView({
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
                    pack_cards: [{ instance_id: "c1", picked: true }],
                    picked_instance_ids: ["c1"],
                  },
                ],
              },
            ],
          },
        ],
        cards: { c1: bolt },
      },
    });

    render(<DraftLogModal view={view} onClose={() => {}} />);
    const dialog = screen.getByRole("dialog", { name: "Draft Log" });
    const tile = dialog.querySelector<HTMLElement>('[data-draft-log-card="c1"]')!;
    expect(tile).toHaveAttribute("data-deck-card-hover");

    // Mouse enters the tile -> preview shows Lightning Bolt.
    fireEvent.pointerEnter(tile, { pointerType: "mouse" });
    expect(screen.getByTestId("draft-log-hover-preview")).toHaveTextContent("Lightning Bolt");

    // Simulate browser :hover matching only when the hovered tile carries [data-deck-card-hover].
    const originalQuerySelector = document.querySelector.bind(document);
    const querySpy = vi.spyOn(document, "querySelector").mockImplementation((selector: string) => {
      if (selector === "[data-deck-card-hover]:hover") {
        return tile.matches("[data-deck-card-hover]") ? tile : null;
      }
      return originalQuerySelector(selector);
    });

    // Moving the mouse within the same tile keeps the preview open.
    fireEvent.pointerMove(tile, { pointerType: "mouse" });
    expect(screen.getByTestId("draft-log-hover-preview")).toHaveTextContent("Lightning Bolt");
    querySpy.mockRestore();

    // Leaving the tile dismisses the preview.
    fireEvent.pointerLeave(tile, { pointerType: "mouse" });
    expect(screen.getByTestId("draft-log-hover-preview")).toBeEmptyDOMElement();

    // Keyboard focus and blur preserve inspection.
    fireEvent.focus(tile);
    expect(screen.getByTestId("draft-log-hover-preview")).toHaveTextContent("Lightning Bolt");
    fireEvent.blur(tile);
    expect(screen.getByTestId("draft-log-hover-preview")).toBeEmptyDOMElement();
  });
});
