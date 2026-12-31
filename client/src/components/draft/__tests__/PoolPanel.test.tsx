import { afterEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";

import { PoolPanel } from "../PoolPanel";
import type { DraftPlayerView, DraftWorkspaceDeckRequest } from "../../../adapter/draft-adapter";
import { analyzeWorkspaceDeckFake } from "../../../test/helpers/draftWorkspaceEngineFake";

const engine = vi.hoisted(() => ({
  analyzeWorkspaceDeck: vi.fn(),
}));
engine.analyzeWorkspaceDeck.mockImplementation(analyzeWorkspaceDeckFake);
vi.mock("../../../adapter/draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../../adapter/draft-adapter")>(),
  analyzeWorkspaceDeck: (request: DraftWorkspaceDeckRequest) => engine.analyzeWorkspaceDeck(request),
}));

// The panel reads its disclosure state from the store, so the collapsed
// sibling below is driven through the same authority production uses.
const storeState = {
  view: null as DraftPlayerView | null,
  poolSortMode: "color" as const,
  poolPanelOpen: true,
  setPoolSortMode: () => {},
  togglePoolPanel: () => {},
};
vi.mock("../../../stores/draftStore", () => ({
  useDraftStore: (selector: (state: Record<string, unknown>) => unknown) =>
    selector(storeState as unknown as Record<string, unknown>),
}));

const TEST_VIEW = {
  status: "Deckbuilding",
  kind: "CommanderDraft",
  current_pack_number: 1,
  pick_number: 1,
  pass_direction: "Left",
  current_pack: null,
  required_pick_count: 0,
  pool: [
    {
      instance_id: "card-1",
      name: "Wind Drake",
      set_code: "dmu",
      collector_number: "58",
      rarity: "common",
      colors: ["U"],
      cmc: 3,
      type_line: "Creature - Drake",
    },
  ],
  draft_effects: [],
  pool_groups: {
    color_groups: [],
    type_groups: [],
    cmc_groups: [],
    rarity_groups: [],
    type_filter_options: [],
    color_filter_options: [],
    color_counts: { white: 0, blue: 1, black: 0, red: 0, green: 0 },
  },
  seats: [],
  cards_per_pack: 14,
  pack_count: 3,
  min_deck_size: 60,
  addable_cards: [],
  timer_remaining_ms: null,
  standings: [],
  current_round: 0,
  next_pairing_round: 1,
  tournament_format: "Swiss",
  pod_policy: "Competitive",
  pairings: [],
  match_config: { match_type: "Bo1" },
} as unknown as DraftPlayerView;

const GRANTED = "+ up to 2 × Faceless One (commander only)";

describe("PoolPanel — CR 903.13e granted filler", () => {
  afterEach(() => {
    cleanup();
    storeState.poolPanelOpen = true;
    engine.analyzeWorkspaceDeck.mockReset();
    engine.analyzeWorkspaceDeck.mockImplementation(analyzeWorkspaceDeckFake);
  });

  /**
   * V10 — the grant line renders the ENGINE's `card_name` and `max_copies`,
   * interpolated. A hard-coded line would survive a different grant; this
   * fixture names a card the pool does not contain.
   */
  it("renders the grant line with the engine's card name and cap", () => {
    render(
      <PoolPanel
        view={{
          ...TEST_VIEW,
          grantable_commander_fillers: [{ card_name: "Faceless One", max_copies: 2 }],
        }}
      />,
    );

    expect(screen.getByText(GRANTED)).toBeInTheDocument();
  });

  /**
   * CR 903.13e states its grants per contained set, so a mixed-set draft
   * publishes several — and each gets its OWN line, with its own cap. A render
   * that took only the first (`fillers[0]`) drops the second here.
   */
  it("renders one grant line per granted filler for a mixed-set draft", () => {
    render(
      <PoolPanel
        view={{
          ...TEST_VIEW,
          grantable_commander_fillers: [
            { card_name: "The Prismatic Piper", max_copies: 2 },
            { card_name: "Faceless One", max_copies: 2 },
          ],
        }}
      />,
    );

    expect(screen.getByText(GRANTED)).toBeInTheDocument();
    expect(
      screen.getByText("+ up to 2 × The Prismatic Piper (commander only)"),
    ).toBeInTheDocument();
  });

  it("renders no grant line when the draft's sets grant none", () => {
    render(<PoolPanel view={TEST_VIEW} />);

    // Reach-guard: the panel rendered at all.
    expect(screen.getByText("1 card drafted")).toBeInTheDocument();
    expect(screen.queryByText(GRANTED)).toBeNull();
  });

  /**
   * The collapsed sibling. The grant line is a statement about pool CONTENTS,
   * so it belongs inside the disclosure body — the collapsed header is
   * deliberately a one-line summary. This row discriminates the placement:
   * an implementation that put the line outside the `poolPanelOpen` fragment
   * would render it here.
   */
  it("hides the grant line while the pool panel is collapsed", () => {
    storeState.poolPanelOpen = false;
    render(
      <PoolPanel
        view={{
          ...TEST_VIEW,
          grantable_commander_fillers: [{ card_name: "Faceless One", max_copies: 2 }],
        }}
      />,
    );

    // Reach-guard: the collapsed header still renders.
    expect(screen.getByText("1 card drafted")).toBeInTheDocument();
    expect(screen.queryByText(GRANTED)).toBeNull();
    expect(screen.queryByRole("region", { name: "Your picks" })).toBeNull();
  });

  it("renders engine-backed curve and statistics for the panel pool and inside the Stats dialog", async () => {
    engine.analyzeWorkspaceDeck.mockImplementation(analyzeWorkspaceDeckFake);

    render(<PoolPanel view={TEST_VIEW} />);

    const summary = screen.getByRole("region", { name: "Your picks" });
    expect(summary).toBeInTheDocument();

    // Verify the real pool feeds workspace analysis and its resolved stats appear in the summary.
    await waitFor(() => {
      expect(summary.querySelector('[data-picks-type="creatures"] dd')).toHaveTextContent("1");
      expect(summary.querySelector("[data-picks-avg-mv]")).toHaveTextContent("3.0");
      expect(summary.querySelector('[data-mana-curve-meter="3"]')).toHaveAttribute("aria-valuenow", "1");
    });
    expect(engine.analyzeWorkspaceDeck).toHaveBeenCalledWith({
      physical_deck: TEST_VIEW.pool,
      virtual_deck: [],
      authorized_addition_names: [],
    } satisfies DraftWorkspaceDeckRequest);
    expect(summary.querySelector('[data-picks-color="blue"]')).toHaveAttribute("aria-label", "Blue: 1");

    // Opening Stats renders values from the same engine analysis response.
    fireEvent.click(screen.getByRole("button", { name: "Stats" }));
    const dialog = screen.getByRole("dialog", { name: "Pick statistics" });
    expect(within(dialog).getByText("Average Mana Cost")).toBeInTheDocument();
    expect(within(dialog).getByText("3.00")).toBeInTheDocument();
    expect(within(dialog).getByText("Creature")).toBeInTheDocument();
    expect(dialog.querySelector('[data-mana-curve-meter="3"]')).toHaveAttribute("aria-valuenow", "1");
  });
});
