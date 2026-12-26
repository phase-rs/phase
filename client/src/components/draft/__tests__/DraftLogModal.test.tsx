import { useRef, useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import userEvent from "@testing-library/user-event";

import type { DraftCardInstance, DraftPlayerView, DraftPlayerViewFields } from "../../../adapter/draft-adapter";
import { EMPTY_DRAFT_POOL_GROUPS } from "../../../adapter/draft-adapter";
import { LONG_PRESS_DELAY_MS } from "../../../hooks/useLongPress";
import { validateDraftMessage } from "../../../network/draftProtocol";
import { usePreferencesStore } from "../../../stores/preferencesStore";
import { useUiStore } from "../../../stores/uiStore";
import { DraftLogModal } from "../DraftLogModal";

const draftCardFaceSpy = vi.fn();
const copyText = vi.hoisted(() => vi.fn(async (_text: string) => true));
const downloadBlob = vi.hoisted(() => vi.fn(async (_name: string, _blob: Blob) => {}));
vi.mock("../../../services/copyText", () => ({ copyText }));
vi.mock("../../../services/fileDownload", () => ({ downloadBlob }));

vi.mock("../DraftCardFace", () => ({
  useDraftCardFace: (
    cardName: string,
    sourcePrinting?: { setCode: string; collectorNumber: string },
    printing?: DraftCardInstance["printing"],
  ) => {
    draftCardFaceSpy(cardName, sourcePrinting, printing);
    // Exercise the exact string operation `useLegacyCardImage` runs on `sourcePrinting.setCode`.
    if (sourcePrinting) {
      sourcePrinting.setCode.toLowerCase();
    }
    return {
      src: null,
      displayName: cardName,
      hasAlternateFace: false,
      toggleFace: () => {},
    };
  },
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
  draftCardFaceSpy.mockClear();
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
  it("copies and saves the log of the seat on screen", async () => {
    const seatLog = (seatIndex: number, id: string) => ({
      seat_index: seatIndex,
      packs: [{
        pack_number: 0,
        picks: [{
          pack_number: 0, pick_number: 0,
          pack_cards: [{ instance_id: id, picked: true }], picked_instance_ids: [id],
        }],
      }],
    });
    render(<DraftLogModal onClose={() => {}} view={makeView({
      status: "Complete",
      draft_log: {
        visibility: "AllSeats",
        seats: [seatLog(0, "c1"), seatLog(1, "c2")],
        cards: { c1: makeCard("c1", "Lightning Bolt"), c2: makeCard("c2", "Grizzly Bears") },
      },
    })} />);
    const dialog = screen.getByRole("dialog", { name: "Draft Log" });

    fireEvent.click(within(dialog).getByRole("button", { name: "Copy log" }));
    expect(await within(dialog).findByRole("button", { name: "Copied" })).toBeInTheDocument();
    expect(copyText).toHaveBeenLastCalledWith(expect.stringContaining("--> Lightning Bolt"));

    fireEvent.click(within(dialog).getByRole("tab", { name: /Bot 1/ }));
    // Another seat's log has not been copied.
    expect(within(dialog).getByRole("button", { name: "Copy log" })).toBeInTheDocument();
    fireEvent.click(within(dialog).getByRole("button", { name: "Save log" }));
    expect(downloadBlob).toHaveBeenLastCalledWith("draft-log.txt", expect.any(Blob));
    const saved = await downloadBlob.mock.lastCall![1].text();
    expect(saved).toContain("--> Grizzly Bears");
    expect(saved).not.toContain("Lightning Bolt");
  });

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

    // Shift+Tab walks back over the export controls, then wraps from the first
    // tabbable to the last one inside the dialog.
    const copyButton = within(dialog).getByRole("button", { name: "Copy log" });
    await user.tab({ shift: true });
    expect(within(dialog).getByRole("button", { name: "Save log" })).toHaveFocus();
    await user.tab({ shift: true });
    expect(copyButton).toHaveFocus();
    await user.tab({ shift: true });
    const lastTile = dialog.querySelector<HTMLElement>('[data-draft-log-card="c2"]')!;
    expect(lastTile).toHaveFocus();
    expect(outsideBefore).not.toHaveFocus();
    expect(outsideAfter).not.toHaveFocus();

    // Forward Tab from the last tabbable wraps back to the first tabbable.
    await user.tab();
    expect(copyButton).toHaveFocus();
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

  it("uses own-key catalog lookups so prototype keys render as unknown cards, and renders a wire-validated catalog", () => {
    const baseView = makeView({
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
                      { instance_id: "toString", picked: true },
                      { instance_id: "constructor", picked: false },
                      { instance_id: "c1", picked: false },
                    ],
                    picked_instance_ids: ["toString"],
                  },
                ],
              },
            ],
          },
        ],
        cards: {
          c1: {
            ...makeCard("c1", "Lightning Bolt"),
            printing: {
              set_code: "TST",
              collector_number: "1",
              resolved_finish: "nonfoil",
            },
          },
        },
      },
    });

    const decoded = validateDraftMessage({ type: "draft_state_update", view: baseView });
    if (decoded.type !== "draft_state_update") throw new Error("expected draft_state_update");

    render(<DraftLogModal view={decoded.view} onClose={() => {}} />);
    const dialog = screen.getByRole("dialog", { name: "Draft Log" });
    expect(within(dialog).getByText("Picked: Unknown card (toString)")).toBeInTheDocument();
    const toStringTile = dialog.querySelector<HTMLElement>('[data-draft-log-card="toString"]')!;
    const constructorTile = dialog.querySelector<HTMLElement>('[data-draft-log-card="constructor"]')!;
    const boltTile = dialog.querySelector<HTMLElement>('[data-draft-log-card="c1"]')!;
    expect(toStringTile).not.toHaveAttribute("data-deck-card-hover");
    expect(constructorTile).not.toHaveAttribute("data-deck-card-hover");
    expect(constructorTile).toHaveTextContent("Unknown card (constructor)");
    expect(boltTile).toHaveAttribute("data-deck-card-hover");
    expect(boltTile).toHaveTextContent("Lightning Bolt");
    expect(draftCardFaceSpy).toHaveBeenCalledWith(
      "Lightning Bolt",
      { setCode: "TST", collectorNumber: "1" },
      { set_code: "TST", collector_number: "1", resolved_finish: "nonfoil" },
    );
  });

  it("supports touch inspection via long-press and tap, dismisses on tap or scroll, and preserves touch scrolling", () => {
    vi.useFakeTimers();
    try {
      const bolt = makeCard("c1", "Lightning Bolt");
      const bear = makeCard("c2", "Grizzly Bears");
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
                      pack_cards: [
                        { instance_id: "c1", picked: true },
                        { instance_id: "c2", picked: false },
                        { instance_id: "missing-card", picked: false },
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

      render(<DraftLogModal view={view} onClose={() => {}} />);
      const dialog = screen.getByRole("dialog", { name: "Draft Log" });
      const boltTile = dialog.querySelector<HTMLElement>('[data-draft-log-card="c1"]')!;
      const bearTile = dialog.querySelector<HTMLElement>('[data-draft-log-card="c2"]')!;
      const unknownTile = dialog.querySelector<HTMLElement>('[data-draft-log-card="missing-card"]')!;
      const preview = () => screen.getByTestId("draft-log-hover-preview");

      // Native touch scrolling must not be disabled on card tiles.
      expect(boltTile.className).not.toContain("touch-none");

      // 1. Long-press opens the known card preview and stays open after finger lift.
      fireEvent.pointerDown(boltTile, {
        isPrimary: true,
        button: 0,
        pointerId: 1,
        pointerType: "touch",
        clientX: 40,
        clientY: 60,
      });
      act(() => {
        vi.advanceTimersByTime(LONG_PRESS_DELAY_MS);
      });
      expect(preview()).toHaveTextContent("Lightning Bolt");
      fireEvent.pointerUp(boltTile, { pointerId: 1, pointerType: "touch" });
      fireEvent.pointerLeave(boltTile, { pointerId: 1, pointerType: "touch" });
      expect(preview()).toHaveTextContent("Lightning Bolt");

      // Tapping the same tile again dismisses the preview instead of re-opening it.
      fireEvent.pointerDown(boltTile, {
        isPrimary: true,
        button: 0,
        pointerId: 2,
        pointerType: "touch",
        clientX: 40,
        clientY: 60,
      });
      fireEvent.pointerUp(boltTile, { pointerId: 2, pointerType: "touch" });
      expect(preview()).toBeEmptyDOMElement();

      // 2. Stationary touch tap opens a known card preview (even if the browser also fires focus),
      // tapping outside dismisses it, tapping a different card switches it, and scrolling dismisses it.
      fireEvent.pointerDown(bearTile, {
        isPrimary: true,
        button: 0,
        pointerId: 3,
        pointerType: "touch",
        clientX: 120,
        clientY: 60,
      });
      fireEvent.pointerUp(bearTile, {
        pointerId: 3,
        pointerType: "touch",
        clientX: 122,
        clientY: 61,
      });
      fireEvent.focus(bearTile);
      expect(preview()).toHaveTextContent("Grizzly Bears");

      // Tapping outside the tile dismisses the touch preview even after focus fired.
      fireEvent.pointerDown(dialog, { pointerId: 30, pointerType: "touch" });
      expect(preview()).toBeEmptyDOMElement();

      // Tapping a known card again opens its preview, and tapping another known card switches to it.
      fireEvent.pointerDown(bearTile, {
        isPrimary: true,
        button: 0,
        pointerId: 31,
        pointerType: "touch",
        clientX: 120,
        clientY: 60,
      });
      fireEvent.pointerUp(bearTile, { pointerId: 31, pointerType: "touch", clientX: 120, clientY: 60 });
      expect(preview()).toHaveTextContent("Grizzly Bears");

      fireEvent.pointerDown(boltTile, {
        isPrimary: true,
        button: 0,
        pointerId: 32,
        pointerType: "touch",
        clientX: 40,
        clientY: 60,
      });
      fireEvent.pointerUp(boltTile, { pointerId: 32, pointerType: "touch", clientX: 40, clientY: 60 });
      expect(preview()).toHaveTextContent("Lightning Bolt");

      const scrollContainer = boltTile.closest(".overflow-y-auto")!;
      fireEvent.scroll(scrollContainer);
      expect(preview()).toBeEmptyDOMElement();

      // 3. Touch drag (scrolling through the pack) cancels long-press and tap so no preview opens.
      fireEvent.pointerDown(boltTile, {
        isPrimary: true,
        button: 0,
        pointerId: 4,
        pointerType: "touch",
        clientX: 40,
        clientY: 60,
      });
      fireEvent.pointerMove(boltTile, {
        pointerId: 4,
        pointerType: "touch",
        clientX: 40,
        clientY: 100,
      });
      act(() => {
        vi.advanceTimersByTime(LONG_PRESS_DELAY_MS);
      });
      fireEvent.pointerUp(boltTile, {
        pointerId: 4,
        pointerType: "touch",
        clientX: 40,
        clientY: 100,
      });
      expect(preview()).toBeEmptyDOMElement();

      // Native scroll cancellation (pointercancel) also cancels inspection cleanly.
      fireEvent.pointerDown(boltTile, {
        isPrimary: true,
        button: 0,
        pointerId: 5,
        pointerType: "touch",
        clientX: 40,
        clientY: 60,
      });
      fireEvent.pointerCancel(boltTile, { pointerId: 5, pointerType: "touch" });
      act(() => {
        vi.advanceTimersByTime(LONG_PRESS_DELAY_MS);
      });
      expect(preview()).toBeEmptyDOMElement();

      // 4. Touching an unknown card does not open a preview.
      fireEvent.pointerDown(unknownTile, {
        isPrimary: true,
        button: 0,
        pointerId: 6,
        pointerType: "touch",
        clientX: 200,
        clientY: 60,
      });
      act(() => {
        vi.advanceTimersByTime(LONG_PRESS_DELAY_MS);
      });
      fireEvent.pointerUp(unknownTile, { pointerId: 6, pointerType: "touch" });
      expect(preview()).toBeEmptyDOMElement();
    } finally {
      vi.useRealTimers();
    }
  });

  it("opens a touch inspection in Hold Shift mode without Shift, scrolls the pack, and still requires Shift for mouse hover", () => {
    vi.useFakeTimers();
    usePreferencesStore.setState({ cardPreviewMode: "shift", cardPreviewHoverDelayMs: 0 });
    try {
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
                      pack_cards: [{ instance_id: "c1", picked: false }],
                      picked_instance_ids: [],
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
      const boltTile = dialog.querySelector<HTMLElement>('[data-draft-log-card="c1"]')!;
      const preview = () => screen.getByTestId("draft-log-hover-preview");

      // A stationary touch tap opens a known card's preview even though Shift
      // is not held — explicit touch inspections bypass the Shift gate.
      fireEvent.pointerDown(boltTile, {
        isPrimary: true,
        button: 0,
        pointerId: 1,
        pointerType: "touch",
        clientX: 40,
        clientY: 60,
      });
      fireEvent.pointerUp(boltTile, { pointerId: 1, pointerType: "touch", clientX: 40, clientY: 60 });
      expect(preview()).toHaveTextContent("Lightning Bolt");

      // The pack can still scroll while the touch preview is open; scrolling
      // dismisses it without breaking the tile's scrollability.
      const scrollContainer = boltTile.closest(".overflow-y-auto")!;
      fireEvent.scroll(scrollContainer);
      expect(preview()).toBeEmptyDOMElement();

      // Re-open the touch preview.
      fireEvent.pointerDown(boltTile, {
        isPrimary: true,
        button: 0,
        pointerId: 2,
        pointerType: "touch",
        clientX: 40,
        clientY: 60,
      });
      fireEvent.pointerUp(boltTile, { pointerId: 2, pointerType: "touch", clientX: 40, clientY: 60 });
      expect(preview()).toHaveTextContent("Lightning Bolt");

      // Mouse hover on the tile stays suppressed in Hold Shift mode without Shift.
      fireEvent.pointerEnter(boltTile, { pointerType: "mouse" });
      expect(preview()).toBeEmptyDOMElement();

      // Holding Shift reveals the mouse-hover preview; releasing it hides it again.
      fireEvent.keyDown(window, { key: "Shift" });
      expect(preview()).toHaveTextContent("Lightning Bolt");
      fireEvent.keyUp(window, { key: "Shift" });
      expect(preview()).toBeEmptyDOMElement();
    } finally {
      vi.useRealTimers();
      usePreferencesStore.setState({ cardPreviewMode: "follow", cardPreviewHoverDelayMs: 0 });
      useUiStore.setState({ shiftHeld: false });
    }
  });
});
