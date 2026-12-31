// @vitest-environment happy-dom

import type { ReactNode } from "react";
import { readFileSync } from "node:fs";
import { join } from "node:path";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { MemoryRouter, Route, Routes } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { DraftAdapter, draftViewPrompt, type DraftCardInstance, type DraftPlayerView } from "../../adapter/draft-adapter";
import { DRAFT_WORKSPACE_PREFERENCES_KEY } from "../../constants/storage";
import {
  createDefaultDraftWorkspacePreferences,
  DRAFT_WORKSPACE_PACK_SCALE_DEFAULT,
  saveDraftBuilderLayoutChoices,
} from "../../components/draft/workspace/workspacePreferences";
import { projectPoolListingFake } from "../../test/helpers/draftWorkspaceEngineFake";
import type { LocalDeckBuilderController } from "../../components/draft/LimitedDeckBuilder";
import type { PackDisplayController, PackDisplayPresentation } from "../../components/draft/PackDisplay";
import { DraftWorkspace } from "../../components/draft/workspace/DraftWorkspace";
import { NO_DECK_ONLY_IDS } from "../../components/draft/workspace/workspacePlacement";
import { projectWorkspaceLandCounts } from "../../components/draft/workspace/workspaceProjection";
import { ShellProvider } from "../../components/chrome/ShellContext";

interface DraftIntroCapture {
  mode: string;
  podSize: number;
  packCount: number;
  cardsPerPack: number;
  packSizes?: number[];
  minDeckSize: number;
  onContinue(): void;
}

const wasm = vi.hoisted(() => ({
  ...(() => {
    Object.assign(globalThis, {
      __DEFAULT_MULTIPLAYER_SERVER_URL__: "wss://lobby.phase-rs.dev/ws",
      __TELEMETRY_URL__: "",
      __CARD_DATA_URL__: "test://card-data",
    });
    return {};
  })(),
  default: vi.fn(async () => undefined),
  start_quick_draft: vi.fn(),
  start_sealed_draft: vi.fn(),
  start_quick_cube_draft: vi.fn(),
  load_card_database: vi.fn(() => 0),
  set_draft_pick_enhancements: vi.fn(),
  submit_pick: vi.fn(),
  auto_pick: vi.fn(),
  submit_deck: vi.fn(),
  suggest_deck: vi.fn(),
  suggest_lands: vi.fn(),
  get_bot_deck: vi.fn(() => ({ main_deck: ["Opponent"], lands: {} })),
  booster_pack_pool_for_game: vi.fn(() => []),
  export_draft_session: vi.fn(() => "session"),
  import_draft_session: vi.fn(),
  local_fifo_submit_deck: vi.fn(),
  local_fifo_suggest_deck: vi.fn(),
  local_fifo_suggest_lands: vi.fn(),
  local_fifo_auto_select: vi.fn(),
  export_local_fifo_session: vi.fn(() => "fifo-export"),
  local_fifo_bot_deck: vi.fn(() => ({ main_deck: ["Opponent"], lands: {} })),
  local_fifo_booster_pack_pool_for_game: vi.fn(() => []),
}));

const persistence = vi.hoisted(() => ({
  cleanupQuickDraftLifecycle: vi.fn(async () => undefined),
  drainQuickDraftPersistence: vi.fn(async () => undefined),
  inspectActiveQuickDraftLifecycle: vi.fn<() => Promise<unknown>>(async () => null),
  loadDraftRun: vi.fn<() => Promise<unknown>>(async () => null),
  loadQuickDraftSession: vi.fn<() => Promise<unknown>>(async () => null),
  persistQuickDraftSnapshot: vi.fn(async () => undefined),
  publishInitialDraftMatch: vi.fn(async () => undefined),
  publishStagedDraftMatch: vi.fn<() => Promise<void>>(async () => undefined),
  recordDraftMatchResult: vi.fn(async () => null),
  runLimits: vi.fn(() => ({ maxWins: 1, maxLosses: 1 })),
}));

const formatGate = vi.hoisted(() => ({
  evaluate: vi.fn(async (_request: unknown) => ({ compatible: true, reasons: [] as string[] })),
}));

// Captures the controller DraftPage hands the deckbuilder so the wiring back
// to the real store can be exercised without rendering the full board.
const captured = vi.hoisted(() => ({
  local: null as LocalDeckBuilderController | null,
  /** Rendered in place of the stand-in when a test needs the page's own builder. */
  builder: null as typeof import("../../components/draft/LimitedDeckBuilder").LimitedDeckBuilder | null,
  preview: null as { mode?: string; hoverDelayMs?: number } | null,
  menuShell: null as { layout?: string; contentWidthClass?: string; compactTopPadding?: boolean; fillEmbeddedHeight?: boolean; embeddedOverflow?: string } | null,
  pack: null as PackDisplayController | null,
  presentation: null as PackDisplayPresentation | null,
  phoneToolbarPinned: null as boolean | null,
  shellMode: null as string | null,
  showProgress: null as boolean | null,
  steps: null as { phase?: string; compact?: boolean; arrowSeparators?: boolean } | null,
  intro: null as DraftIntroCapture | null,
}));

const arrivingPreferences = vi.hoisted(() => vi.fn());

vi.mock("@wasm/draft", () => wasm);
// draft-core's workspace operations cannot load under vitest; contract-faithful
// fakes stand in for them.
vi.mock("../../adapter/draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../adapter/draft-adapter")>(),
  ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
}));
vi.mock("../../services/quickDraftPersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/quickDraftPersistence")>(),
  ...persistence,
}));
vi.mock("../../adapter/wasm-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../adapter/wasm-adapter")>(),
  getSharedAdapter: () => ({ evaluateDeckFormatGate: formatGate.evaluate }),
}));
vi.mock("../../services/engineRuntime", () => ({
  ensureCardDatabase: vi.fn(async () => 0),
  ensureCardLocale: vi.fn(async () => new Map()),
  getCardFaceData: vi.fn(async () => null),
  getCardParseDetails: vi.fn(async () => null),
  getCardRulings: vi.fn(async () => []),
}));
vi.mock("../../hooks/useCardImage", () => ({ useCardImage: () => ({ src: null, isLoading: false }) }));
vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));
vi.mock("../../components/chrome/ShellContext", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../components/chrome/ShellContext")>(),
  useDraftShellChrome: (mode: string, _phoneAction?: unknown, _progressVariant?: string, showProgress?: boolean) => {
    captured.shellMode = mode;
    captured.showProgress = showProgress ?? true;
  },
}));
vi.mock("../../components/menu/MenuShell", () => ({ MenuShell: (props: { children: ReactNode; layout?: string; contentWidthClass?: string; compactTopPadding?: boolean; fillEmbeddedHeight?: boolean; embeddedOverflow?: string }) => {
  captured.menuShell = props;
  return <>{props.children}</>;
} }));
vi.mock("../../components/draft/DraftSteps", () => ({ DraftSteps: (props: { phase?: string; compact?: boolean; arrowSeparators?: boolean }) => {
  captured.steps = props;
  return null;
} }));
vi.mock("../../components/draft/DraftProgress", () => ({ DraftProgress: () => <div data-testid="draft-progress" /> }));
vi.mock("../../components/draft/PackDisplay", () => ({ PackDisplay: ({ controller, presentation, phoneToolbarPinned }: { controller: PackDisplayController; presentation: PackDisplayPresentation; phoneToolbarPinned?: boolean }) => {
  captured.pack = controller;
  captured.presentation = presentation;
  captured.phoneToolbarPinned = phoneToolbarPinned ?? false;
  return <div data-testid="pack-display" />;
} }));
vi.mock("../../components/card/HoverCardPreview", () => ({
  HoverCardPreview: (props: { mode?: string; hoverDelayMs?: number }) => {
    captured.preview = props;
    return null;
  },
}));
vi.mock("../../components/draft/BotDifficultySelector", () => ({
  BotDifficultySelector: (props: { showPickEnhancements?: boolean }) => (
    <div data-testid="bot-difficulty" data-pick-enhancements={String(props.showPickEnhancements ?? false)} />
  ),
}));
vi.mock("../../components/draft/CubeSetupPanel", () => ({ CubeSetupPanel: () => null }));
vi.mock("../../components/draft/SetSelector", () => ({
  SetSelector: (props: { showPickEnhancements?: boolean }) => (
    <div data-testid="set-selector" data-pick-enhancements={String(props.showPickEnhancements ?? false)} />
  ),
}));
vi.mock("../../components/draft/LimitedDeckBuilder", () => ({
  LimitedDeckBuilder: (props: { local: LocalDeckBuilderController }) => {
    captured.local = props.local;
    const Builder = captured.builder;
    return Builder === null ? <div data-testid="limited-deck-builder" /> : <Builder {...props} />;
  },
}));
vi.mock("../../components/draft/SealedPackOpening", () => ({
  SealedPackOpening: ({ onComplete }: { onComplete(): void }) => (
    <button type="button" data-testid="complete-opening" onClick={onComplete}>open</button>
  ),
}));
vi.mock("../../components/draft/DraftIntro", () => ({
  DraftIntro: (props: DraftIntroCapture) => {
    captured.intro = props;
    return <button type="button" onClick={props.onContinue}>Continue</button>;
  },
}));
// Spied on the module the page imports it from. `setArrivingCardBoardPreferences`
// lives in `workspacePreferences` rather than in either store, because both
// draft stores read the published value. Everything else in the module is the
// real implementation, including the `loadDraftWorkspacePreferences` /
// `saveDraftWorkspacePreferences` pair these tests already exercise.
vi.mock("../../components/draft/workspace/workspacePreferences", async (importOriginal) => {
  const actual = await importOriginal<
    typeof import("../../components/draft/workspace/workspacePreferences")
  >();
  // FORWARDS to the real setter rather than swallowing the call. The stores read
  // the published value back through `getArrivingCardBoardPreferences` in this
  // same module, so a bare `vi.fn()` would sever the page-to-store seam and any
  // later placement assertion here would silently measure the module's seeded
  // default instead of what the page published.
  arrivingPreferences.mockImplementation(actual.setArrivingCardBoardPreferences);
  return { ...actual, setArrivingCardBoardPreferences: arrivingPreferences };
});

import { useDraftStore, type DraftPhase } from "../../stores/draftStore";
import type { DraftRunState } from "../../services/quickDraftPersistence";
import { usePreferencesStore } from "../../stores/preferencesStore";
import { DraftPage } from "../DraftPage";

function card(instanceId: string, name = instanceId): DraftCardInstance {
  return {
    instance_id: instanceId, name, set_code: "TST", collector_number: instanceId,
    rarity: "common", colors: [], cmc: 1, type_line: "Card",
  };
}

function view(overrides: Partial<DraftPlayerView> = {}): DraftPlayerView {
  return {
    status: "Drafting", kind: "Quick", launch_capability: "None", commanders_required: 0, pool: [], current_pack: [], draft_effects: [],
    pool_groups: {
      color_groups: [], type_groups: [], cmc_groups: [], rarity_groups: [],
      type_filter_options: [], color_filter_options: [],
      color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
      workspace_capabilities: { rarity_group_order: null },
      workspace_row_classification: { creature_instance_ids: [], noncreature_instance_ids: [] },
    },
    seats: [], current_pack_number: 1, pick_number: 1, pass_direction: "Left",
    cards_per_pack: 14, required_pick_count: 1, pack_count: 3, min_deck_size: 40, addable_cards: ["Plains"],
    timer_remaining_ms: null, standings: [], current_round: 0, tournament_format: "Swiss",
    pod_policy: "Casual", pairings: [], match_config: { match_type: "Bo1" },
    ...overrides,
  } as DraftPlayerView;
}

/** The engine-issued id of the session a started Quick draft carries. */
const STARTED_SESSION_ID = "local-0123456789abcdef";

/** Seat 0's view of a started local FIFO draft: a literal that passes the client's FIFO wire check. */
function fifoView(overrides: Partial<DraftPlayerView> = {}): DraftPlayerView {
  return {
    ...view({ current_pack_number: 0, pick_number: 0, ...overrides }),
    flow: "FifoAsync",
    fifo: {
      state: { session_id: STARTED_SESSION_ID, revision: 1, paused: null, review_clock: null },
      progress: { completed_steps: 0, round_completed_steps: 0 },
      queue_count: 1,
      head: { pack_id: 0, opening_seat: 0, round: 0, original_size: 14 },
      prompt_id: { session_id: STARTED_SESSION_ID, seat: 0, generation: 3 },
      requirements: { picks: 1, burns: 0 },
      effects: null,
      clock: null,
    },
  } as DraftPlayerView;
}

/** What a Quick constructor answers for a started draft: owner 7 and seat 0's FIFO view. */
function started(overrides: Partial<DraftPlayerView> = {}): { owner: number; view: DraftPlayerView } {
  return { owner: 7, view: fifoView(overrides) };
}

describe("DraftPage local deckbuilding wiring", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    formatGate.evaluate.mockResolvedValue({ compatible: true, reasons: [] });
    captured.local = null;
    captured.builder = null;
    captured.preview = null;
    captured.menuShell = null;
    captured.pack = null;
    captured.presentation = null;
    captured.phoneToolbarPinned = null;
    captured.shellMode = null;
    captured.showProgress = null;
    captured.steps = null;
    captured.intro = null;
    usePreferencesStore.setState({ draftCardPreviewMode: "none", draftDoubleClickConfirmPick: true });
    useDraftStore.getState().reset();
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1440 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 900 });
    vi.stubGlobal("fetch", vi.fn(async () => new Response("db", { status: 200 })));
    localStorage.clear();
  });

  afterEach(() => {
    cleanup();
    useDraftStore.getState().reset();
    vi.unstubAllGlobals();
    localStorage.clear();
  });

  it("offers the pick-enhancement checkbox only where a bot pick can use it", async () => {
    useDraftStore.setState({ phase: "setup", view: null, adapter: null });
    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    const offered = (testId: string) =>
      screen.getByTestId(testId).getAttribute("data-pick-enhancements");

    // Quick draft: bots pick from MRD/DST/5DN boosters, which the guide prices.
    fireEvent.click(await screen.findByRole("button", { name: "Quick Draft" }));
    expect(offered("set-selector")).toBe("true");

    // Sealed never reaches a bot pick; cube cards carry no guided set code.
    fireEvent.click(screen.getByRole("button", { name: "Sealed" }));
    expect(offered("set-selector")).toBe("false");
    fireEvent.click(screen.getByRole("button", { name: "Cube Draft" }));
    expect(offered("bot-difficulty")).toBe("false");
  });

  it("hands the deckbuilder a workspace-wired local controller after drafting", async () => {
    wasm.start_quick_draft.mockReturnValue(started({ pool: [card("c1", "Grizzly Bears")] }));
    await act(async () => {
      await useDraftStore.getState().startDraft("pool", "TST", "Test", 2);
    });
    act(() => { useDraftStore.setState({ phase: "deckbuilding" }); });

    render(<MemoryRouter><DraftPage /></MemoryRouter>);

    expect(screen.getByTestId("limited-deck-builder")).toBeInTheDocument();
    const controller = captured.local;
    expect(controller).toBeTruthy();
    expect(controller!.view).toBe(useDraftStore.getState().view);
    expect(controller!.workspace).toBe(useDraftStore.getState().workspaceState);
    expect(controller!.interactionLocked).toBe(false);

    expect(controller!.workspace.placements.c1.zone).toBe("sideboard");
    act(() => useDraftStore.getState().setWorkspacePlacement("c1", { zone: "deck", row: 0, column: 0, order: 0 }));

    // Basic-land control flows to the store's typed virtual-basic action.
    act(() => controller!.onAddBasicLand("Plains"));
    expect(projectWorkspaceLandCounts(useDraftStore.getState().workspaceState!)).toEqual({ Plains: 1 });

    // Submission projects the deck (drafted card plus the added basic) through
    // the real store submit path.
    wasm.local_fifo_submit_deck.mockReturnValue(fifoView({ status: "Pairing" }));
    await act(async () => { await controller!.onSubmitDeck(); });
    expect(wasm.local_fifo_submit_deck).toHaveBeenCalledWith(
      7, JSON.stringify(["Grizzly Bears", "Plains"]), "[]", expect.any(BigInt), null, '["c1",null]',
    );
  });

  // The page, the store and the builder together. The Pool has two rows and the
  // Deck one, so a Bear suggested out of the Pool's second row has to be
  // reseated as it is installed. Hiding the Pool moves no card.
  it.each([
    ["the board reseats the suggested card", null],
    ["the Pool is hidden while the suggestion is pending", "pending"],
    ["the Pool is hidden after the suggestion", "installed"],
  ] as const)("undoes Suggest Deck to the original arrangement when %s", async (_label, hidePool) => {
    const defaults = createDefaultDraftWorkspacePreferences();
    localStorage.setItem(DRAFT_WORKSPACE_PREFERENCES_KEY, JSON.stringify({
      ...defaults,
      deck: { ...defaults.deck, rows: "one" },
      sideboard: { ...defaults.sideboard, rows: "two" },
    }));
    captured.builder = (await vi.importActual<
      typeof import("../../components/draft/LimitedDeckBuilder")
    >("../../components/draft/LimitedDeckBuilder")).LimitedDeckBuilder;
    let suggest!: (deck: { main_deck: string[]; lands: Record<string, number> }) => void;
    wasm.local_fifo_suggest_deck.mockReturnValue(new Promise((resolve) => { suggest = resolve; }));
    wasm.start_quick_draft.mockReturnValue(started({
      status: "Deckbuilding", pool: [card("bear", "Grizzly Bears"), card("other", "Wind Drake")],
    }));
    await act(async () => { await useDraftStore.getState().startDraft("pool", "TST", "Test", 2); });
    act(() => {
      useDraftStore.setState({ phase: "deckbuilding" });
      useDraftStore.getState().setWorkspacePlacement("bear", { zone: "sideboard", row: 1, column: 0, order: 0 });
      useDraftStore.getState().setWorkspacePlacement("other", { zone: "deck", row: 0, column: 0, order: 0 });
    });
    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    const original = useDraftStore.getState().workspaceState!;
    expect(original.placements.bear).toMatchObject({ zone: "sideboard", row: 1 });
    // The change the Pool's collapse control publishes.
    const collapsePool = () => act(() => {
      captured.local!.onPreferencesChange({ ...captured.local!.preferences, sideboardCollapsed: true });
    });

    fireEvent.click(screen.getByRole("button", { name: "Suggest Deck" }));
    await waitFor(() => expect(wasm.local_fifo_suggest_deck).toHaveBeenCalledOnce());
    if (hidePool === "pending") collapsePool();
    await act(async () => { suggest({ main_deck: ["Grizzly Bears"], lands: { Plains: 1 } }); });
    await waitFor(() => expect(screen.getByRole("button", { name: "Undo" })).toBeVisible());
    const suggested = useDraftStore.getState().workspaceState!;
    expect(suggested.placements.bear).toMatchObject({ zone: "deck", row: 0 });
    expect(suggested.placements.other.zone).toBe("sideboard");
    expect(projectWorkspaceLandCounts(suggested)).toEqual({ Plains: 1 });
    if (hidePool === "installed") collapsePool();

    fireEvent.click(screen.getByRole("button", { name: "Undo" }));
    expect(useDraftStore.getState().workspaceState).toEqual(original);
    expect(screen.queryByRole("button", { name: "Undo" })).toBeNull();
  });

  // F4: through the real store boundary (`useDraftStore.suggestLands`), a
  // reachable Auto Lands result (24 drafted blue Wind Drakes + 984 authorized
  // Relentless Rats => `{ Island: 16 }`) held while the picker opens commits
  // through `applyWorkspaceSuggestion` and disables Add Island immediately.
  it("disables Add Island immediately when a held store Auto Lands result fills capacity while the picker is open", async () => {
    captured.builder = (await vi.importActual<
      typeof import("../../components/draft/LimitedDeckBuilder")
    >("../../components/draft/LimitedDeckBuilder")).LimitedDeckBuilder;
    let resolveLands!: (lands: Record<string, number>) => void;
    wasm.local_fifo_suggest_lands.mockReturnValue(new Promise<Record<string, number>>((resolve) => {
      resolveLands = resolve;
    }));
    const drakes: DraftCardInstance[] = Array.from({ length: 24 }, (_, index) => ({
      ...card(`drake-${index}`, "Wind Drake"),
      colors: ["U"],
      cmc: 3,
      type_line: "Creature — Bird",
    }));
    wasm.start_quick_draft.mockReturnValue(started({
      status: "Deckbuilding",
      pool: drakes,
      addable_cards: ["Plains", "Island", "Relentless Rats"],
    }));
    await act(async () => { await useDraftStore.getState().startDraft("pool", "TST", "Test", 2); });
    act(() => {
      useDraftStore.setState({ phase: "deckbuilding" });
      for (const [index, drake] of drakes.entries()) {
        useDraftStore.getState().setWorkspacePlacement(drake.instance_id, {
          zone: "deck", row: 0, column: 3, order: index,
        });
      }
      const seeded = useDraftStore.getState().workspaceState!;
      const rats = Array.from({ length: 983 }, (_, index) => ({
        instanceId: `rat-${index}`,
        name: "Relentless Rats",
      }));
      useDraftStore.setState({
        workspaceState: {
          ...seeded,
          virtualBasics: rats,
          placements: {
            ...seeded.placements,
            ...Object.fromEntries(rats.map((rat, index) => [
              rat.instanceId,
              { zone: "deck" as const, row: 0, column: 3, order: 24 + index },
            ])),
          },
        },
      });
      // Confirm the real store addition path admits the 984th authorized copy.
      expect(useDraftStore.getState().addBasicLand("Relentless Rats")).toBe(true);
    });
    render(<MemoryRouter><DraftPage /></MemoryRouter>);

    fireEvent.click(screen.getByRole("button", { name: "Auto Lands" }));
    await waitFor(() => expect(wasm.local_fifo_suggest_lands).toHaveBeenCalledOnce());

    fireEvent.click(screen.getByRole("button", { name: "Add Cards" }));
    const picker = within(screen.getByRole("dialog", { name: "Add Cards" }));
    const addIsland = () => picker.getByRole("button", { name: "Add Island" });
    expect(document.querySelector('[data-land-count="Island"]')).toHaveTextContent("0");
    expect(addIsland()).toBeEnabled();

    await act(async () => {
      resolveLands({ Island: 16 });
    });
    await waitFor(() => {
      expect(document.querySelector('[data-land-count="Island"]')).toHaveTextContent("16");
      expect(addIsland()).toBeDisabled();
    });
    expect(projectWorkspaceLandCounts(useDraftStore.getState().workspaceState!)).toEqual({
      "Relentless Rats": 984,
      Island: 16,
    });
  }, 30_000);

  it("keeps the layout and saved order when a pending re-sort resolves during deck submission", async () => {
    const preferences = createDefaultDraftWorkspacePreferences();
    const savedPreferences = JSON.stringify(preferences);
    localStorage.setItem(DRAFT_WORKSPACE_PREFERENCES_KEY, savedPreferences);
    const alpha = card("a", "Alpha");
    const beta = card("b", "Beta");
    const groups = view().pool_groups;
    groups.color_groups = [{
      kind: "colorless",
      total: 2,
      cards: [alpha, beta].map((card) => ({ card, count: 1, instance_ids: [card.instance_id] })),
    }];
    wasm.start_quick_draft.mockReturnValue(started({ status: "Deckbuilding", pool: [beta, alpha], pool_groups: groups }));
    await act(async () => { await useDraftStore.getState().startDraft("pool", "TST", "Test", 2); });
    act(() => { useDraftStore.setState({ phase: "deckbuilding" }); });
    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    const controller = captured.local!;
    render(
      <DraftWorkspace
        deckOnlyIds={NO_DECK_ONLY_IDS}
        pool={controller.view.pool}
        poolGroups={controller.view.pool_groups}
        workspace={controller.workspace}
        preferences={controller.preferences}
        responsiveContext="builder"
        readLatestWorkspace={controller.readLatestWorkspace}
        onWorkspaceChange={controller.onWorkspaceChange}
        onPreferencesChange={controller.onPreferencesChange}
      />,
    );
    const original = useDraftStore.getState().workspaceState;
    let finishOrder!: (ids: string[]) => void;
    const ordering = new Promise<string[]>((resolve) => { finishOrder = resolve; });
    const order = vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(
      (listing, request) => ordering.then((ids) => projectPoolListingFake({ order: ids })(listing, request)),
    );
    const chooseName = () => {
      fireEvent.click(screen.getByRole("button", { name: "Then order by" }));
      fireEvent.click(screen.getByRole("option", { name: "Name" }));
    };
    try {
      chooseName();
      expect(order).toHaveBeenCalledWith([beta, alpha], expect.objectContaining({ order: "name" }));

      let failValidation!: (error: Error) => void;
      formatGate.evaluate.mockReturnValueOnce(new Promise((_resolve, reject) => { failValidation = reject; }));
      const submission = Promise.resolve(controller.onSubmitDeck()).catch((error: unknown) => error);
      expect(formatGate.evaluate).toHaveBeenCalledTimes(1);
      expect(useDraftStore.getState().pickInteractionLocked).toBe(false);
      await act(async () => { finishOrder(["a", "b"]); });
      expect(useDraftStore.getState().workspaceState).toBe(original);
      expect(localStorage.getItem(DRAFT_WORKSPACE_PREFERENCES_KEY)).toBe(savedPreferences);

      const validationError = new Error("validation unavailable");
      await act(async () => { failValidation(validationError); expect(await submission).toBe(validationError); });
      // The same request commits both values once the store releases the lock.
      chooseName();
      await waitFor(() => {
        expect(JSON.parse(localStorage.getItem(DRAFT_WORKSPACE_PREFERENCES_KEY)!).sideboard.order).toBe("name");
      });
      expect(useDraftStore.getState().workspaceState).not.toBe(original);
      expect(useDraftStore.getState().workspaceState?.placements.a.order).toBe(0);
      expect(useDraftStore.getState().workspaceState?.placements.b.order).toBe(1);
    } finally {
      order.mockRestore();
    }
  });

  it("commits a Pool re-sort against a Deck edit the store accepted before the builder rendered it", async () => {
    localStorage.setItem(DRAFT_WORKSPACE_PREFERENCES_KEY, JSON.stringify(createDefaultDraftWorkspacePreferences()));
    const alpha = card("a", "Alpha");
    const beta = card("b", "Beta");
    const gamma = card("g", "Gamma");
    const groups = view().pool_groups;
    groups.color_groups = [{
      kind: "colorless",
      total: 3,
      cards: [alpha, beta, gamma].map((card) => ({ card, count: 1, instance_ids: [card.instance_id] })),
    }];
    wasm.start_quick_draft.mockReturnValue(started({
      status: "Deckbuilding", pool: [beta, alpha, gamma], pool_groups: groups,
    }));
    await act(async () => { await useDraftStore.getState().startDraft("pool", "TST", "Test", 2); });
    act(() => {
      useDraftStore.setState({ phase: "deckbuilding" });
      useDraftStore.getState().setWorkspacePlacement("g", { zone: "deck", row: 0, column: 0, order: 0 });
    });
    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    const base = captured.local!;
    // The real builder, so its workspace callback supplies the store baseline.
    // It renders the store's state once; the later Deck edit reaches the store
    // without React rendering it, as when the edit lands in the same tick.
    const { LimitedDeckBuilder } = await vi.importActual<
      typeof import("../../components/draft/LimitedDeckBuilder")
    >("../../components/draft/LimitedDeckBuilder");
    const { container } = render(
      <LimitedDeckBuilder
        local={{ ...base, view: useDraftStore.getState().view!, workspace: useDraftStore.getState().workspaceState! }}
        responsiveLayout="desktop"
      />,
    );
    let finishOrder!: (ids: string[]) => void;
    const ordering = new Promise<string[]>((resolve) => { finishOrder = resolve; });
    vi.spyOn(DraftAdapter.prototype, "projectPoolListing").mockImplementation(
      (listing, request) => ordering.then((ids) => projectPoolListingFake({ order: ids })(listing, request)),
    );
    const pool = container.querySelector<HTMLElement>('[data-workspace-composition="pool-first"] section[data-zone="sideboard"]')!;
    fireEvent.click(within(pool).getByRole("button", { name: "Then order by" }));
    fireEvent.click(screen.getByRole("option", { name: "Name" }));

    await act(async () => {
      // The Deck edit reaches the store before React renders it.
      useDraftStore.getState().setWorkspacePlacement("g", { zone: "deck", row: 0, column: 1, order: 0 });
      finishOrder(["b", "a"]);
      await new Promise((resolve) => setTimeout(resolve, 0));
    });
    const placements = useDraftStore.getState().workspaceState!.placements;
    expect(placements.g).toMatchObject({ zone: "deck", column: 1 });
    expect(placements.b.order).toBeLessThan(placements.a.order);
    expect(JSON.parse(localStorage.getItem(DRAFT_WORKSPACE_PREFERENCES_KEY)!).sideboard.order).toBe("name");
  });

  it.each([
    ["launching", "Start Match", null],
    ["playing", "Next Match", {
      format: "run", results: [], playerDeck: ["Forest"], opponentDeck: ["Opponent"], usedBotSeats: [1],
    }],
  ] satisfies [DraftPhase, string, DraftRunState | null][])("reopens the submitted deck from %s and goes back without changes", async (phase, launch, run) => {
    const pool = [card("forest", "Forest")];
    wasm.start_quick_draft.mockReturnValue(started({
      pool, distribution: "PickAndPass", status: "Complete", deck_submission_open: true, submitted_companion: "Lurrus",
    }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));
    act(() => useDraftStore.setState({ phase, runState: run }));
    render(<MemoryRouter><DraftPage /></MemoryRouter>);

    fireEvent.click(screen.getByRole("button", { name: "Edit Deck" }));
    expect(screen.getByTestId("limited-deck-builder")).toBeInTheDocument();
    expect(captured.local!.initialCompanion).toBe("Lurrus");

    act(() => captured.local!.onKeepSubmittedDeck!());
    expect(screen.getByRole("button", { name: launch })).toBeEnabled();
  });

  it("offers no deck edit where the engine takes no submission", async () => {
    wasm.start_quick_draft.mockReturnValue(started({ status: "Complete", deck_submission_open: false }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));
    act(() => useDraftStore.setState({ phase: "launching" }));
    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    expect(screen.getByRole("button", { name: "Start Match" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Edit Deck" })).toBeNull();
  });

  it("offers a first build nothing to go back to", async () => {
    wasm.start_sealed_draft.mockReturnValue(view({ kind: "Sealed", distribution: "AllAtOnce", status: "Deckbuilding" }));
    await act(async () => useDraftStore.getState().startSealedDraft("pool", "TST", "Test", 2));
    act(() => useDraftStore.getState().completeSealedOpening());
    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    expect(captured.local!.onKeepSubmittedDeck).toBeUndefined();
  });

  it("shows a strict Bo3 launch reason, keeps the choice, and allows a later legal retry", async () => {
    wasm.start_quick_draft.mockReturnValue(started({
      pool: [card("forest", "Forest")],
      match_config: { match_type: "Bo3" },
    }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));
    act(() => useDraftStore.setState({ phase: "launching" }));
    formatGate.evaluate.mockImplementation(async (request: unknown) => ({
      compatible: (request as { selected_match_type: string }).selected_match_type !== "Bo3",
      reasons: (request as { selected_match_type: string }).selected_match_type === "Bo3" ? ["BO3 requires a sideboard"] : [],
    }));
    render(<MemoryRouter><DraftPage /></MemoryRouter>);

    fireEvent.click(screen.getByRole("button", { name: /Best of Three/ }));
    expect(useDraftStore.getState().runFormat).toBe("bo3");
    fireEvent.click(screen.getByRole("button", { name: "Start Match" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("BO3 requires a sideboard");
    expect(formatGate.evaluate).toHaveBeenCalledTimes(2);
    expect(persistence.publishInitialDraftMatch).not.toHaveBeenCalled();
    expect(useDraftStore.getState().runFormat).toBe("bo3");
    expect(screen.getByRole("button", { name: "Start Match" })).toBeEnabled();

    fireEvent.click(screen.getByRole("button", { name: /Full Run/ }));
    fireEvent.click(screen.getByRole("button", { name: "Start Match" }));
    await waitFor(() => expect(persistence.publishInitialDraftMatch).toHaveBeenCalledOnce());
    expect(formatGate.evaluate).toHaveBeenLastCalledWith(expect.objectContaining({ selected_match_type: "Bo1" }));
  });

  it("disables the start action and format picker while a strict launch gate is pending", async () => {
    wasm.start_quick_draft.mockReturnValue(started({
      pool: [card("forest", "Forest")],
      match_config: { match_type: "Bo3" },
    }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));
    act(() => useDraftStore.setState({ phase: "launching" }));
    let release!: (result: { compatible: boolean; reasons: string[] }) => void;
    formatGate.evaluate.mockImplementationOnce(() => new Promise((resolve) => { release = resolve; }));
    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    fireEvent.click(screen.getByRole("button", { name: "Start Match" }));
    await waitFor(() => expect(formatGate.evaluate).toHaveBeenCalledTimes(2));
    expect(screen.getByRole("button", { name: "Start Match…" })).toBeDisabled();
    expect(screen.getByRole("button", { name: /Best of Three/ })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: /Best of Three/ }));
    useDraftStore.getState().setRunFormat("bo3");
    expect(useDraftStore.getState().runFormat).toBe("run");
    release({ compatible: false, reasons: ["temporarily rejected"] });
    expect(await screen.findByRole("alert")).toHaveTextContent("temporarily rejected");
    expect(screen.getByRole("button", { name: "Start Match" })).toBeEnabled();
  });

  it("forwards global draft visual preferences while drafting", async () => {
    usePreferencesStore.setState({ draftCardPreviewMode: "side", draftDoubleClickConfirmPick: true });
    wasm.start_quick_draft.mockReturnValue(started());
    await act(async () => {
      await useDraftStore.getState().startDraft("pool", "TST", "Test", 2);
    });

    const { container } = render(<MemoryRouter><DraftPage /></MemoryRouter>);
    const stepsSpacing = container.querySelector("[data-draft-steps-spacing]");
    expect(stepsSpacing).toHaveClass("mb-12");
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));

    expect(stepsSpacing).toHaveClass("mb-4");
    expect(captured.preview).toMatchObject({ mode: "side", hoverDelayMs: 0 });
    expect(captured.pack).toMatchObject({ kind: "local-workspace", doubleClickPick: true });
  });

  it("renders_a_started_quick_draft_as_a_local_fifo_draft", async () => {
    wasm.start_quick_draft.mockReturnValue(started({ current_pack: [card("c1")] }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));

    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));

    expect(screen.getByTestId("pack-display")).toBeInTheDocument();
    const shown = captured.pack?.view;
    if (!shown) throw new Error("the pack display was handed no view");
    expect(draftViewPrompt(shown)).toEqual({ session_id: STARTED_SESSION_ID, seat: 0, generation: 3 });
    expect(useDraftStore.getState().runtime?.kind).toBe("local-fifo");
  });

  it("forwards the engine-published procedure to the draft intro", async () => {
    wasm.start_quick_draft.mockReturnValue(started({
      pack_count: 4,
      cards_per_pack: 12,
      pack_sizes: [12, 12, 12, 12],
      min_deck_size: 35,
    }));
    await act(async () => {
      await useDraftStore.getState().startDraft("pool", "TST", "Test", 2);
    });

    render(<MemoryRouter><DraftPage /></MemoryRouter>);

    expect(captured.intro).toMatchObject({
      mode: "quick",
      podSize: 0,
      packCount: 4,
      cardsPerPack: 12,
      packSizes: [12, 12, 12, 12],
      minDeckSize: 35,
    });
  });

  it("hides_draft_progress_on_phone_viewports", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 430 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 932 });
    wasm.start_quick_draft.mockReturnValue(started({ current_pack: [card("c1")] }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));

    const { container } = render(<MemoryRouter><DraftPage /></MemoryRouter>);
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));

    expect(screen.queryByTestId("draft-progress")).not.toBeInTheDocument();
    expect(screen.getByTestId("pack-display")).toBeInTheDocument();
    expect(container.querySelector('[data-responsive-draft-layout="phone-portrait"]'))
      .toHaveClass("h-[calc(100dvh_-_11rem)]", "min-h-0");
    expect(container.querySelector('[data-responsive-draft-layout="phone-portrait"]'))
      .not.toHaveClass("gap-2", "pb-[112px]");
    expect(container.querySelector('[data-responsive-workspace-layout="phone-portrait"]')?.parentElement)
      .toHaveClass("h-0", "min-h-0");
    expect(captured.menuShell).toMatchObject({ compactTopPadding: true });
    expect(captured.phoneToolbarPinned).toBe(true);
    expect(captured.shellMode).toBe("phone-drafting");
    expect(captured.showProgress).toBe(false);
    expect(captured.steps).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Show Deck workspace" }));
    expect(captured.phoneToolbarPinned).toBe(false);
  });

  it.each([
    ["tablet-portrait", 768, 1024],
    ["tablet-landscape", 1024, 768],
  ])("hides_draft_progress_on_%s", async (responsiveLayout, width, height) => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: height });
    wasm.start_quick_draft.mockReturnValue(started({ current_pack: [card("c1")] }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));

    const { container } = render(<MemoryRouter><DraftPage /></MemoryRouter>);
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));

    expect(screen.queryByTestId("draft-progress")).not.toBeInTheDocument();
    expect(container.querySelector(`[data-responsive-draft-layout="${responsiveLayout}"]`)).toBeInTheDocument();
    expect(screen.getByTestId("pack-display")).toBeInTheDocument();
  });

  it("uses_phone_chrome_and_compact_arrow_steps_while_deckbuilding", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 924 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 412 });
    wasm.start_quick_draft.mockReturnValue(started({ pool: [card("c1")] }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));
    act(() => useDraftStore.setState({ phase: "deckbuilding" }));

    const { container } = render(<MemoryRouter><DraftPage /></MemoryRouter>);

    expect(captured.shellMode).toBe("phone-deckbuilding");
    expect(captured.showProgress).toBe(false);
    expect(captured.steps).toBeNull();
    expect(container.querySelector("[data-draft-steps-spacing]")).not.toBeInTheDocument();
    expect(captured.menuShell).toMatchObject({ compactTopPadding: true });
    expect(screen.getByTestId("limited-deck-builder")).toBeInTheDocument();
  });

  it("forwards embedded fill only for responsive workspace phases", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 768 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 1024 });
    wasm.start_quick_draft.mockReturnValue(started({ current_pack: [card("c1")] }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));

    const { rerender } = render(
      <ShellProvider value>
        <MemoryRouter><DraftPage /></MemoryRouter>
      </ShellProvider>,
    );
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(captured.menuShell).toMatchObject({ fillEmbeddedHeight: true });

    act(() => { useDraftStore.setState({ phase: "deckbuilding" }); });
    rerender(
      <ShellProvider value>
        <MemoryRouter><DraftPage /></MemoryRouter>
      </ShellProvider>,
    );
    expect(captured.menuShell).toMatchObject({ fillEmbeddedHeight: true });
  });

  it("reserves less space above the embedded desktop builder at laptop height", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1280 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 720 });
    wasm.start_quick_draft.mockReturnValue(started({ pool: [card("c1")] }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));
    act(() => useDraftStore.setState({ phase: "deckbuilding" }));

    const { container } = render(
      <ShellProvider value>
        <MemoryRouter><DraftPage /></MemoryRouter>
      </ShellProvider>,
    );

    expect(captured.shellMode).toBe("desktop-deckbuilding");
    expect(captured.menuShell).toMatchObject({ fillEmbeddedHeight: true, compactTopPadding: true });
    expect(container.querySelector("[data-draft-steps-spacing]")).toHaveClass("mb-4", "shrink-0");
    expect(screen.getByTestId("limited-deck-builder")).toBeInTheDocument();
  });

  it("grows the scrolling desktop builder column with its content", async () => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: 1280 });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: 320 });
    wasm.start_quick_draft.mockReturnValue(started({ pool: [card("c1")] }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));
    act(() => useDraftStore.setState({ phase: "deckbuilding" }));

    const { container } = render(
      <ShellProvider value>
        <MemoryRouter><DraftPage /></MemoryRouter>
      </ShellProvider>,
    );

    // The scene scrolls, and neither the shell column nor the page column is
    // held at the scene's height, so scrolling reaches the bottom of Submit.
    expect(container.querySelector(".menu-scene")).toHaveClass("overflow-y-auto");
    expect(captured.menuShell).toMatchObject({ fillEmbeddedHeight: true, embeddedOverflow: "grow" });
    const column = screen.getByTestId("limited-deck-builder").parentElement!;
    expect(column).toHaveClass("flex", "flex-col", "flex-1");
    expect(column).not.toHaveClass("h-full");
    expect(column).not.toHaveClass("min-h-0");
  });

  it.each([
    ["tablet-portrait", 768, 1024],
    ["tablet-landscape", 1024, 768],
  ] as const)("uses_compact_shell_steps_while_deckbuilding_on_%s", async (_layout, width, height) => {
    Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
    Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: height });
    wasm.start_quick_draft.mockReturnValue(started({ pool: [card("c1")] }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));
    act(() => useDraftStore.setState({ phase: "deckbuilding" }));

    const { container } = render(<MemoryRouter><DraftPage /></MemoryRouter>);

    expect(captured.shellMode).toBe("tablet-deckbuilding");
    expect(captured.steps).toBeNull();
    expect(container.querySelector("[data-draft-steps-spacing]")).not.toBeInTheDocument();
    expect(captured.menuShell).toMatchObject({ compactTopPadding: true, embeddedOverflow: "contain" });
    expect(screen.getByTestId("limited-deck-builder")).toBeInTheDocument();
  });

  it("places_a_local_auto_pick_with_the_active_sort_resolver", async () => {
    const defaults = createDefaultDraftWorkspacePreferences();
    localStorage.setItem(DRAFT_WORKSPACE_PREFERENCES_KEY, JSON.stringify({
      ...defaults,
      sideboard: { ...defaults.sideboard, sort: "cmc", order: "none" },
    }));
    const candidate = { ...card("three-drop"), cmc: 3, type_line: "Creature" };
    wasm.start_quick_draft.mockReturnValue(started({ current_pack: [candidate] }));
    await act(async () => {
      await useDraftStore.getState().startDraft("pool", "TST", "Test", 2);
    });
    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    if (captured.pack?.kind !== "local-workspace") throw new Error("workspace controller not installed");
    wasm.local_fifo_auto_select.mockReturnValue(fifoView({ pool: [candidate], current_pack: [] }));

    await act(async () => { await captured.pack!.autoPickCard(); });

    expect(useDraftStore.getState().workspaceState?.placements["three-drop"])
      .toMatchObject({ zone: "sideboard", column: 3, row: 0 });
  });

  it("publishes_the_stored_board_columns_on_mount", () => {
    // The arriving-card placement in `draftStore.installWorkspace` reads the
    // published value, and a `kind: "state"` install can land before the page
    // has changed anything — a resumed draft, a fresh Sealed pool. Without this
    // publication those cards lay out against the module's seeded default
    // rather than the columns this player actually chose.
    localStorage.setItem(DRAFT_WORKSPACE_PREFERENCES_KEY, JSON.stringify({
      ...createDefaultDraftWorkspacePreferences(),
      sideboard: { sort: "color", columnCount: 5, rows: "one", showHeaders: true },
    }));
    arrivingPreferences.mockClear();

    render(<MemoryRouter><DraftPage /></MemoryRouter>);

    expect(arrivingPreferences).toHaveBeenCalledWith(
      expect.objectContaining({ sort: "color", columnCount: 5 }),
    );
  });

  it("publishes_board_columns_during_the_preference_change_not_after_a_commit", async () => {
    // The solo twin of `DraftPodPage.winston.test.tsx`'s "publishes board
    // columns during the preference change, not after a commit". Deliberately
    // NOT wrapped in `act`: were the publication moved into an effect, nothing
    // would have flushed it by the time this assertion runs.
    localStorage.setItem(DRAFT_WORKSPACE_PREFERENCES_KEY, JSON.stringify({
      ...createDefaultDraftWorkspacePreferences(),
      sideboard: { sort: "rarity", columnCount: 4, rows: "one", showHeaders: true },
    }));
    wasm.start_quick_draft.mockReturnValue(started({ current_pack: [card("c1")] }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));
    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    arrivingPreferences.mockClear();

    // `setPackScale` routes through `handleWorkspacePreferencesChange`, the one
    // path that publishes, spreading the rest of the preferences unchanged.
    captured.presentation!.setPackScale(1.2);

    expect(arrivingPreferences).toHaveBeenCalledTimes(1);
    expect(arrivingPreferences).toHaveBeenCalledWith({
      sort: "rarity", order: "cmc", columnCount: 4, rows: "one", showHeaders: true,
    });
  });

  it("uses_the_frozen_full_width_shell_fragment", () => {
    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    expect(captured.menuShell).toMatchObject({ layout: "stacked", contentWidthClass: "max-w-none" });
    const source = readFileSync(join(process.cwd(), "src/pages/DraftPage.tsx"), "utf8");
    expect(source).toContain(`        {/* Keep the shell's responsive padding while allowing card-heavy draft
          phases to use all available width. Narrow setup phases retain their
          own local max-widths. */}
        <MenuShell
          layout="stacked"
          contentWidthClass="max-w-none"
          compactTopPadding={
            (phoneLayout && (phase === "drafting" || phase === "deckbuilding"))
            || tabletDeckbuilding || scrollsInPage
          }
          fillEmbeddedHeight={fillEmbeddedHeight}
          embeddedOverflow={scrollsInPage ? "grow" : "contain"}
        >`);
  });

  it("keeps a Settings layout choice made while a pick holds the lock, and saves it after", async () => {
    localStorage.setItem(DRAFT_WORKSPACE_PREFERENCES_KEY, JSON.stringify(createDefaultDraftWorkspacePreferences()));
    wasm.start_quick_draft.mockReturnValue(started({ current_pack: [card("c1")] }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));
    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    act(() => { useDraftStore.setState({ pickInteractionLocked: true }); });

    // The Settings popup saves the choice and tells the mounted draft workspace;
    // the page's guarded owner keeps it although a pick holds the lock.
    act(() => { saveDraftBuilderLayoutChoices({ builderLayout: "list", phoneBuilderLayout: "drawer" }); });
    act(() => { useDraftStore.setState({ pickInteractionLocked: false }); });
    await act(async () => captured.presentation!.setPackScale(1.2));

    // The page's next save carries the newer choice instead of its older copy.
    const saved = JSON.parse(localStorage.getItem(DRAFT_WORKSPACE_PREFERENCES_KEY)!);
    expect(saved).toMatchObject({ packScale: 1.2, builderLayout: "list", phoneBuilderLayout: "drawer" });
  });

  it("repairs_and_persists_scale_through_the_quick_page_setter", async () => {
    wasm.start_quick_draft.mockReturnValue(started({ current_pack: [card("c1")] }));
    await act(async () => useDraftStore.getState().startDraft("pool", "TST", "Test", 2));
    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    const setItem = vi.spyOn(Storage.prototype, "setItem");

    for (const [raw, repaired] of [[1.11, 1.11], [0.734, 0.73], [0, 0.4], [3, 2.9], [Number.NaN, DRAFT_WORKSPACE_PACK_SCALE_DEFAULT]] as const) {
      setItem.mockClear();
      await act(async () => captured.presentation!.setPackScale(raw));
      expect(captured.presentation!.packScale).toBe(repaired);
      expect(JSON.parse(localStorage.getItem(DRAFT_WORKSPACE_PREFERENCES_KEY) ?? "null").packScale).toBe(repaired);
      if (Number.isFinite(raw) && raw !== repaired) {
        expect(setItem.mock.calls.map(([, value]) => JSON.parse(value).packScale)).not.toContain(raw);
      }
    }
  });

  it("keeps Settings layouts saved in setup through Sealed and the next preference save", async () => {
    useDraftStore.setState({ phase: "setup", view: null, adapter: null });
    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    fireEvent.click(await screen.findByRole("button", { name: "Sealed" }));
    expect(captured.local).toBeNull();
    const choices = { builderLayout: "inspector", phoneBuilderLayout: "drawer" } as const;
    act(() => { saveDraftBuilderLayoutChoices(choices); });
    wasm.start_sealed_draft.mockReturnValue(view({ kind: "Sealed", status: "Deckbuilding" }));
    await act(async () => { await useDraftStore.getState().startSealedDraft("pool", "TST", "Test", 2); });
    fireEvent.click(screen.getByTestId("complete-opening"));
    await screen.findByTestId("limited-deck-builder");
    expect(captured.local!.preferences).toMatchObject(choices);
    act(() => captured.local!.onPreferencesChange({ ...captured.local!.preferences, packScale: 1.2 }));
    expect(JSON.parse(localStorage.getItem(DRAFT_WORKSPACE_PREFERENCES_KEY)!)).toMatchObject({ ...choices, packScale: 1.2 });
  });

  it("preserves the workspace across the sealed opening to deckbuilding transition", async () => {
    wasm.start_sealed_draft.mockReturnValue(view({ kind: "Sealed", status: "Deckbuilding" }));
    await act(async () => {
      await useDraftStore.getState().startSealedDraft("pool", "TST", "Test", 2);
    });
    expect(useDraftStore.getState().phase).toBe("opening");
    const openingWorkspace = useDraftStore.getState().workspaceState;
    expect(openingWorkspace).not.toBeNull();

    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    expect(screen.getByTestId("complete-opening")).toBeInTheDocument();
    expect(screen.queryByTestId("limited-deck-builder")).toBeNull();
    // The opening scrolls below the shell chrome rather than underneath it.
    expect(captured.shellMode).toBe("sealed-opening");

    fireEvent.click(screen.getByTestId("complete-opening"));

    expect(useDraftStore.getState().phase).toBe("deckbuilding");
    // The opening phase performs no workspace mutation: the exact instance
    // survives into deckbuilding.
    expect(useDraftStore.getState().workspaceState).toBe(openingWorkspace);
    await waitFor(() => expect(screen.getByTestId("limited-deck-builder")).toBeInTheDocument());
    expect(captured.local!.workspace).toBe(openingWorkspace);
  });

  it.each(["playing", "complete"] as const)("keeps %s visible and retries End Run with the same ID after cleanup rejects", async (phase) => {
    const run = { format: "run" as const, results: phase === "complete"
      ? [{ gameId: "finished", result: "win" as const }] : [],
      playerDeck: ["Player"], opponentDeck: ["Opponent"], usedBotSeats: [1], booster_pack_pool: [] };
    useDraftStore.setState({ draftId: "retained-run", phase, runState: run, runFormat: "run" });
    persistence.cleanupQuickDraftLifecycle.mockRejectedValueOnce(new Error("meta delete failed"));
    render(<MemoryRouter><DraftPage /></MemoryRouter>);
    fireEvent.click(screen.getByRole("button", { name: "End Run" }));
    expect(await screen.findByRole("alert")).toHaveTextContent("meta delete failed");
    expect(useDraftStore.getState().draftId).toBe("retained-run");
    expect(useDraftStore.getState().phase).toBe(phase);
    fireEvent.click(screen.getByRole("button", { name: "Retry End Run" }));
    await waitFor(() => expect(persistence.cleanupQuickDraftLifecycle).toHaveBeenCalledTimes(2));
    expect(persistence.cleanupQuickDraftLifecycle.mock.calls).toEqual([["retained-run"], ["retained-run"]]);
    await waitFor(() => expect(useDraftStore.getState().draftId).toBeNull());
  });

  it("shows the exact draft start error only for the matching Resume run and clears it on a launch attempt", async () => {
    const run = { format: "run" as const, results: [], playerDeck: ["Player"],
      opponentDeck: ["Opponent"], usedBotSeats: [1], booster_pack_pool: [],
      activeMatch: { draftId: "matching-run", gameId: "game", format: "run" as const,
        resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Opponent"] } };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "matching-run", setCode: "custom-cube", difficulty: 2, kind: "Quick", phase: "playing",
    });
    persistence.loadDraftRun.mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    render(<MemoryRouter initialEntries={[{ pathname: "/draft/quick", search: "?resume=1",
      state: { draftId: "matching-run", draftStartError: "Contract from Below requires ante" } }]}>
      <DraftPage />
    </MemoryRouter>);
    expect(await screen.findByRole("alert")).toHaveTextContent("Contract from Below requires ante");
    fireEvent.click(screen.getByRole("button", { name: "Next Match" }));
    await waitFor(() => expect(screen.queryByText("Contract from Below requires ante")).toBeNull());
  });

  it("offers End Run for a legacy submitted session without a durable run and retries cleanup", async () => {
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "legacy-run", setCode: "TST", difficulty: 2, kind: "Quick", phase: "launching",
    });
    persistence.loadDraftRun.mockResolvedValue(null);
    persistence.loadQuickDraftSession.mockResolvedValue({
      sessionJson: "saved Pairing session", mainDeck: ["Player"], landCounts: {},
      poolSortMode: "name", poolPanelOpen: false, workspace: null,
    });
    wasm.import_draft_session.mockReturnValue(view({ status: "Pairing" }));
    let rejectCleanup!: (error: Error) => void;
    persistence.cleanupQuickDraftLifecycle.mockReturnValueOnce(new Promise<undefined>((_resolve, reject) => {
      rejectCleanup = reject;
    }));
    render(<MemoryRouter initialEntries={[{ pathname: "/draft/quick", search: "?resume=1",
      state: { draftId: "legacy-run", draftStartError: "exact ante error" } }]}><Routes>
      <Route path="/draft/quick" element={<DraftPage />} />
      <Route path="/draft" element={<div data-testid="draft-home" />} />
    </Routes></MemoryRouter>);
    expect(await screen.findByRole("button", { name: "Start Match" })).toBeEnabled();
    expect(wasm.import_draft_session).toHaveBeenCalledWith("saved Pairing session", 2);
    expect(useDraftStore.getState().phase).toBe("launching");
    expect(screen.getByRole("alert")).toHaveTextContent("exact ante error");
    fireEvent.click(screen.getByRole("button", { name: "End Run" }));
    await waitFor(() => expect(screen.getByRole("button", { name: /Start Match/ })).toBeDisabled());
    expect(screen.getByRole("button", { name: "End Run" })).toBeDisabled();
    fireEvent.click(screen.getByRole("button", { name: "End Run" }));
    expect(persistence.cleanupQuickDraftLifecycle).toHaveBeenCalledTimes(1);
    await act(async () => { rejectCleanup(new Error("cleanup failed")); });
    expect(await screen.findByRole("alert")).toHaveTextContent("cleanup failed");
    expect(screen.queryByTestId("draft-home")).toBeNull();
    expect(useDraftStore.getState().draftId).toBe("legacy-run");
    fireEvent.click(screen.getByRole("button", { name: "Retry End Run" }));
    expect(await screen.findByTestId("draft-home")).toBeInTheDocument();
    expect(persistence.cleanupQuickDraftLifecycle.mock.calls).toEqual([["legacy-run"], ["legacy-run"]]);
  });

  it("offers Retry Resume and End Run after a run read rejects, then recovers the same ID", async () => {
    const run = { format: "run" as const, results: [], playerDeck: ["Player"],
      opponentDeck: ["Opponent"], usedBotSeats: [1] };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "read-again", setCode: "TST", difficulty: 2, kind: "Quick", phase: "playing",
    });
    persistence.loadDraftRun.mockRejectedValueOnce(new Error("Storage read failed")).mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    render(<MemoryRouter initialEntries={["/draft/quick?resume=1"]}><DraftPage /></MemoryRouter>);
    expect(await screen.findByRole("alert")).toHaveTextContent("Storage read failed");
    expect(screen.getByRole("button", { name: "Retry Resume" })).toBeEnabled();
    expect(screen.getByRole("button", { name: "End Run" })).toBeEnabled();
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Retry Resume" }));
    expect(await screen.findByRole("button", { name: "Next Match" })).toBeEnabled();
    expect(useDraftStore.getState().draftId).toBe("read-again");
    expect(screen.queryByText("Storage read failed")).toBeNull();
  });

  it.each([
    { routeId: "route-run", endRun: true },
    { routeId: undefined, endRun: false },
  ])("shows Retry Resume after metadata inspection rejects with route ID $routeId", async ({ routeId, endRun }) => {
    const run = { format: "run" as const, results: [], playerDeck: ["Player"],
      opponentDeck: ["Opponent"], usedBotSeats: [1] };
    persistence.inspectActiveQuickDraftLifecycle
      .mockRejectedValueOnce(new Error("Metadata read failed"))
      .mockResolvedValue({ id: "route-run", setCode: "TST", difficulty: 2, kind: "Quick", phase: "playing" });
    persistence.loadDraftRun.mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    render(<MemoryRouter initialEntries={[{ pathname: "/draft/quick", search: "?resume=1",
      state: routeId ? { draftId: routeId } : null }]}><DraftPage /></MemoryRouter>);
    expect(await screen.findByRole("alert")).toHaveTextContent("Metadata read failed");
    expect(screen.getByRole("button", { name: "Retry Resume" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: "End Run" }) !== null).toBe(endRun);
    expect(useDraftStore.getState().draftId).toBeNull();
    expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();
    if (endRun) {
      fireEvent.click(screen.getByRole("button", { name: "End Run" }));
      await waitFor(() => expect(persistence.cleanupQuickDraftLifecycle).toHaveBeenCalledWith("route-run"));
    } else {
      fireEvent.click(screen.getByRole("button", { name: "Retry Resume" }));
      expect(await screen.findByRole("button", { name: "Next Match" })).toBeEnabled();
      expect(persistence.loadDraftRun).toHaveBeenCalledWith("route-run");
      expect(persistence.cleanupQuickDraftLifecycle).not.toHaveBeenCalled();
    }
  });

  it("excludes double-clicked Next Match while publication waits and retries after rejection", async () => {
    const run = { format: "run" as const, results: [], playerDeck: ["Player"],
      opponentDeck: ["Opponent"], usedBotSeats: [1],
      activeMatch: { draftId: "next-run", gameId: "next-game", format: "run" as const,
        resultCountAtLaunch: 0, botSeat: 1, opponentDeck: ["Opponent"] } };
    useDraftStore.setState({ draftId: "next-run", selectedSet: "TST", difficulty: 2,
      phase: "playing", runFormat: "run", runState: run });
    persistence.loadDraftRun.mockResolvedValue(run);
    let rejectWrite!: (reason: Error) => void;
    persistence.publishStagedDraftMatch.mockReturnValueOnce(new Promise<void>((_resolve, reject) => {
      rejectWrite = reject;
    }));
    render(<MemoryRouter initialEntries={["/draft/quick"]}><Routes>
      <Route path="/draft/quick" element={<DraftPage />} />
      <Route path="/game/:id" element={<div data-testid="launched-game" />} />
    </Routes></MemoryRouter>);
    fireEvent.click(screen.getByRole("button", { name: "Next Match" }));
    await waitFor(() => expect(persistence.publishStagedDraftMatch).toHaveBeenCalledOnce());
    fireEvent.click(screen.getByRole("button", { name: /Next Match/ }));
    expect(persistence.publishStagedDraftMatch).toHaveBeenCalledOnce();
    expect(screen.queryByTestId("launched-game")).toBeNull();
    rejectWrite(new Error("handoff write failed"));
    expect(await screen.findByRole("alert")).toHaveTextContent("handoff write failed");
    fireEvent.click(screen.getByRole("button", { name: "Next Match" }));
    await waitFor(() => expect(persistence.publishStagedDraftMatch).toHaveBeenCalledTimes(2));
    expect(await screen.findByTestId("launched-game")).toBeInTheDocument();
  });

  it.each([
    { search: "?resume=1", routeId: "other-run" },
    { search: "", routeId: "matching-run" },
  ])("ignores a draft error for a different run or a non-Resume route: $search/$routeId", async ({ search, routeId }) => {
    const run = { format: "run" as const, results: [], playerDeck: ["Player"],
      opponentDeck: ["Opponent"], usedBotSeats: [1] };
    persistence.inspectActiveQuickDraftLifecycle.mockResolvedValue({
      id: "matching-run", setCode: "TST", difficulty: 2, kind: "Quick", phase: "playing",
    });
    persistence.loadDraftRun.mockResolvedValue(run);
    persistence.loadQuickDraftSession.mockResolvedValue(null);
    render(<MemoryRouter initialEntries={[{ pathname: "/draft/quick", search,
      state: { draftId: routeId, draftStartError: "wrong run error" } }]}><DraftPage /></MemoryRouter>);
    if (search) expect(await screen.findByRole("button", { name: "Next Match" })).toBeEnabled();
    expect(screen.queryByText("wrong run error")).toBeNull();
  });
});
