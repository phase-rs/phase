import type { ReactNode } from "react";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DraftCardInstance, DraftPlayerView, DraftPoolColorCounts } from "../../adapter/draft-adapter";
import { EMPTY_DRAFT_POOL_GROUPS } from "../../adapter/draft-adapter";

/*
 * Pick statistics on the two real drafting pages, with their real stores, pack
 * and workspace. Only the draft engine and the surrounding chrome are doubles.
 */
vi.mock("../../adapter/draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../adapter/draft-adapter")>(),
  ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
}));
vi.mock("../../hooks/useCardImage", () => ({ useCardImage: () => ({ src: null, isLoading: false }) }));
vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));
vi.mock("../../components/menu/MenuShell", () => ({ MenuShell: ({ children }: { children: ReactNode }) => <>{children}</> }));
vi.mock("../../components/draft/DraftIntro", () => ({
  DraftIntro: ({ onContinue }: { onContinue(): void }) => <button type="button" onClick={onContinue}>Continue</button>,
}));

import { useDraftStore } from "../../stores/draftStore";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";
import { DraftPage } from "../DraftPage";
import { DraftPodPage } from "../DraftPodPage";

function card(id: string, name: string, colors: string[], cmc: number, type_line: string): DraftCardInstance {
  return { instance_id: id, name, set_code: "TST", collector_number: id, rarity: "common", colors, cmc, type_line };
}

/** Cogwork Librarian {4}, colorless: the one printed card a pick can return to its booster pack (CR 905.2). */
const librarian: DraftCardInstance = {
  ...card("librarian", "Cogwork Librarian", [], 4, "Artifact Creature — Construct"),
  draft_effect: "additional_pick",
};
const shock = card("shock", "Shock", ["R"], 1, "Instant");
const bolt = card("bolt", "Lightning Bolt", ["R"], 1, "Instant");
const serra = card("serra", "Serra Angel", ["W"], 5, "Creature — Angel");

const NO_COLORS: DraftPoolColorCounts = { white: 0, blue: 0, black: 0, red: 0, green: 0 };

function legacyView(pool: DraftCardInstance[], overrides: object = {}): DraftPlayerView {
  return {
    status: "Drafting", kind: "Premier", launch_capability: "None", distribution: "PickAndPass", commanders_required: 0,
    current_pack_number: 0, pick_number: 1, pass_direction: "Left", current_pack: [shock, bolt, serra],
    required_pick_count: 1, pick_selection_mode: "Direct", pool, draft_effects: pool.filter((entry) => entry.draft_effect !== undefined),
    pool_groups: { ...EMPTY_DRAFT_POOL_GROUPS, color_counts: { ...NO_COLORS, red: pool.filter((entry) => entry.colors.includes("R")).length } },
    seats: [], cards_per_pack: 15, pick_steps_per_pack: 15, pack_count: 3, min_deck_size: 40, addable_cards: [],
    timer_remaining_ms: null, standings: [], current_round: 0, next_pairing_round: 1, tournament_format: "Swiss",
    pod_policy: "Casual", post_draft_play: "TournamentPairings", deck_submission_open: false, pairings: [],
    match_config: { match_type: "Bo1" },
    ...overrides,
  } as unknown as DraftPlayerView;
}

/**
 * The same step on a FIFO view, which publishes the effect's own pick count:
 * the step's `picks` and one additional card.
 */
function fifoView(pool: DraftCardInstance[], picks = 1): DraftPlayerView {
  const sessionId = "local-0123456789abcdef";
  return legacyView(pool, {
    draft_effects: [],
    required_pick_count: picks,
    flow: "FifoAsync",
    fifo: {
      state: { session_id: sessionId, revision: 3, paused: null, review_clock: null },
      progress: { completed_steps: 1, round_completed_steps: 1 },
      queue_count: 1,
      head: { pack_id: 0, opening_seat: 0, round: 0, original_size: 15 },
      prompt_id: { session_id: sessionId, seat: 0, generation: 3 },
      requirements: { picks, burns: 0 },
      effects: pool.includes(librarian)
        ? { card_instance_ids: [librarian.instance_id], requirements: [{ picks: picks + 1, burns: 0 }] }
        : null,
      clock: null,
    },
  });
}

const initialSolo = useDraftStore.getState();
const initialPod = useMultiplayerDraftStore.getState();
const workspaceState = {
  schemaVersion: 1 as const,
  placements: { librarian: { zone: "sideboard" as const, row: 0 as const, column: 0, order: 0 } },
  virtualBasics: [],
};

const PAGES = {
  solo: {
    Page: DraftPage,
    install: (view: DraftPlayerView) => useDraftStore.setState({ phase: "drafting", view, workspaceState }),
    /** Replaces the store's effect-pick submit, to read what the pack commits. */
    spyEffectPick: () => {
      const submit = vi.fn(async () => ({ status: "ignored" as const, reason: "stale" as const }));
      useDraftStore.setState({ pickCardWithDraftEffect: submit });
      return submit;
    },
  },
  pod: {
    Page: DraftPodPage,
    install: (view: DraftPlayerView) => useMultiplayerDraftStore.setState({
      phase: "drafting", role: "host", seatIndex: 0, view, workspaceState,
    }),
    spyEffectPick: () => {
      const submit = vi.fn(async () => ({ status: "ignored" as const, reason: "stale" as const }));
      useMultiplayerDraftStore.setState({ submitPickWithDraftEffect: submit });
      return submit;
    },
  },
};

const summary = () => screen.getByRole("region", { name: "Your picks" });
const typeDelta = (kind: string) => summary().querySelector(`[data-picks-type-delta="${kind}"]`)?.textContent ?? null;
/** A curve bucket as announced: its count, and its preview change when it has one. */
const meterText = (bucket: string) => {
  const meter = summary().querySelector(`[data-mana-curve-meter="${bucket}"]`);
  return meter?.getAttribute("aria-valuetext") ?? meter?.getAttribute("aria-valuenow") ?? null;
};
const packButton = (name: string) => within(screen.getByTestId("pack-sequence")).getByRole("button", { name });
const packShell = (name: string) => packButton(name).closest("[data-instance-id]")!;

beforeEach(() => {
  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1440 });
  Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 900 });
  localStorage.clear();
  vi.stubGlobal("fetch", vi.fn(async () => new Response("{}", { status: 404 })));
});

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  useDraftStore.setState(initialSolo, true);
  useMultiplayerDraftStore.setState(initialPod, true);
});

describe.each([
  ["solo", "legacy", legacyView],
  ["solo", "FIFO", fifoView],
  ["pod", "legacy", legacyView],
  ["pod", "FIFO", fifoView],
] as const)("the %s drafting page on a %s view", (page, _flow, makeView) => {
  const { Page, install, spyEffectPick } = PAGES[page];

  it("projects returning Cogwork Librarian only with the complete effect pick", async () => {
    install(makeView([librarian]));
    render(<MemoryRouter><Page /></MemoryRouter>);
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    await waitFor(() => expect(meterText("4")).toBe("1"));
    fireEvent.click(screen.getByRole("checkbox", { name: "Cogwork Librarian" }));

    // One card cannot use the effect, so the Librarian stays in the projected pool.
    fireEvent.click(packButton("Shock"));
    await waitFor(() => expect(meterText("1")).toBe("0 (+1 preview)"));
    expect(typeDelta("noncreature_spells")).toBe("+1");
    expect(typeDelta("creatures")).toBeNull();
    expect(meterText("4")).toBe("1");

    // The additional card completes the effect pick, which returns the Librarian.
    fireEvent.click(packButton("Lightning Bolt"));
    await waitFor(() => expect(meterText("4")).toBe("1 (-1 preview)"));
    expect(meterText("1")).toBe("0 (+2 preview)");
    expect(typeDelta("creatures")).toBe("-1");
    expect(typeDelta("noncreature_spells")).toBe("+2");
    // The Librarian is colorless: the colors gain the picks and lose nothing.
    expect(within(summary()).getByRole("listitem", { name: "Red: 0 (+2 preview)" })).toBeInTheDocument();
    expect(summary().querySelectorAll("[data-picks-color-delta]")).toHaveLength(1);

    // An unselected card is compared alone, against the pool as it stands.
    fireEvent.mouseEnter(packShell("Serra Angel"));
    await waitFor(() => expect(meterText("5")).toBe("0 (+1 preview)"));
    expect(typeDelta("creatures")).toBe("+1");
    expect(meterText("4")).toBe("1");
    expect(meterText("1")).toBe("0");

    // Leaving it restores the complete pick.
    fireEvent.mouseLeave(packShell("Serra Angel"));
    await waitFor(() => expect(meterText("4")).toBe("1 (-1 preview)"));
    expect(meterText("5")).toBe("0");

    // The open dialog reads the projection too, not the committed Librarian's 4.00.
    fireEvent.click(within(summary()).getByRole("button", { name: "Stats" }));
    const dialog = screen.getByRole("dialog", { name: "Pick statistics" });
    expect(dialog.querySelector("[data-picks-stats-preview]")).toHaveTextContent("Shock, Lightning Bolt");
    expect(within(dialog).getByText("1.00")).toBeInTheDocument();
    expect(within(dialog).queryByText("4.00")).toBeNull();
    fireEvent.keyDown(document, { key: "Escape" });

    // The pool the pick leaves reads what was projected: no four-drop and two one-drops.
    const committed = makeView([shock, bolt]);
    act(() => install({ ...committed, pick_number: 2, current_pack: [serra] }));
    await waitFor(() => expect(meterText("1")).toBe("2"));
    expect(meterText("4")).toBe("0");
    expect(summary().querySelector('[data-picks-type="creatures"] dd')).toHaveTextContent("0");
    expect(summary().querySelector('[data-picks-type="noncreature_spells"] dd')).toHaveTextContent("2");
  });

  it("keeps projecting a checked effect when the step advances without using it", async () => {
    const submit = spyEffectPick();
    install(makeView([librarian]));
    render(<MemoryRouter><Page /></MemoryRouter>);
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    await waitFor(() => expect(meterText("4")).toBe("1"));
    fireEvent.click(screen.getByRole("checkbox", { name: "Cogwork Librarian" }));

    // A pick made for the seat (an expired timer) leaves the Librarian in the pool.
    const next = makeView([librarian, serra]);
    act(() => install({ ...next, pick_number: 2, current_pack: [shock, bolt] }));
    await waitFor(() => expect(meterText("5")).toBe("1"));
    expect(screen.getByRole("checkbox", { name: "Cogwork Librarian" })).toBeChecked();

    // The pack still commits these two with the effect, so the preview returns the Librarian.
    fireEvent.click(packButton("Shock"));
    fireEvent.click(packButton("Lightning Bolt"));
    await waitFor(() => expect(meterText("1")).toBe("0 (+2 preview)"));
    expect(meterText("4")).toBe("1 (-1 preview)");
    fireEvent.doubleClick(packButton("Lightning Bolt"));
    await waitFor(() => expect(submit).toHaveBeenCalled());
    expect(submit.mock.calls[0]).toEqual(expect.arrayContaining([librarian.instance_id, ["shock", "bolt"]]));
  });
});

it("waits for all three cards of a Commander Draft effect pick, as the engine counts it", async () => {
  // CR 903.13b: the step takes two cards, so with the Librarian it takes three.
  PAGES.pod.install({ ...fifoView([librarian], 2), kind: "CommanderDraft", pick_selection_mode: "Ordered" });
  render(<MemoryRouter><DraftPodPage /></MemoryRouter>);
  fireEvent.click(screen.getByRole("button", { name: "Continue" }));
  await waitFor(() => expect(meterText("4")).toBe("1"));
  fireEvent.click(screen.getByRole("checkbox", { name: "Cogwork Librarian" }));

  fireEvent.click(packButton("Shock"));
  fireEvent.click(packButton("Lightning Bolt"));
  await waitFor(() => expect(meterText("1")).toBe("0 (+2 preview)"));
  expect(meterText("4")).toBe("1");

  fireEvent.click(packButton("Serra Angel"));
  await waitFor(() => expect(meterText("5")).toBe("0 (+1 preview)"));
  expect(meterText("1")).toBe("0 (+2 preview)");
  expect(meterText("4")).toBe("1 (-1 preview)");
});

describe("the pod's match screen", () => {
  it("reviews the pod's pool and statistics while another draft is loaded in the solo store", async () => {
    useDraftStore.setState({
      phase: "drafting",
      view: legacyView([shock, bolt]),
      poolPanelOpen: true,
    });
    useMultiplayerDraftStore.setState({
      phase: "matchInProgress",
      role: "guest",
      seatIndex: 0,
      view: legacyView([serra], {
        status: "MatchInProgress",
        current_pack: null,
        required_pick_count: 0,
        pool_groups: { ...EMPTY_DRAFT_POOL_GROUPS, color_counts: { ...NO_COLORS, white: 1 } },
      }),
    });
    render(<MemoryRouter><DraftPodPage /></MemoryRouter>);
    fireEvent.click(screen.getByRole("button", { name: "Review Pool" }));

    expect(screen.getByText("1 card drafted")).toBeInTheDocument();
    await waitFor(() => expect(meterText("5")).toBe("1"));
    expect(meterText("1")).toBe("0");
    expect(within(summary()).getByRole("listitem", { name: "White: 1" })).toBeInTheDocument();
    expect(within(summary()).getByRole("listitem", { name: "Red: 0" })).toBeInTheDocument();
    fireEvent.click(within(summary()).getByRole("button", { name: "Stats" }));
    const dialog = screen.getByRole("dialog", { name: "Pick statistics" });
    expect(within(dialog).getByText("5.00")).toBeInTheDocument();
    expect(within(dialog).queryByText("1.00")).toBeNull();
  });

  it("shows no pool, never the solo draft's, before the pod's view arrives", () => {
    useDraftStore.setState({ phase: "drafting", view: legacyView([shock, bolt]), poolPanelOpen: true });
    useMultiplayerDraftStore.setState({ phase: "matchInProgress", role: "guest", seatIndex: 0, view: null });
    render(<MemoryRouter><DraftPodPage /></MemoryRouter>);
    fireEvent.click(screen.getByRole("button", { name: "Review Pool" }));
    expect(screen.getByText("0 cards drafted")).toBeInTheDocument();
  });
});
