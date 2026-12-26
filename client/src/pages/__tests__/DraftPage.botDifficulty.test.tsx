// @vitest-environment happy-dom

import type { ReactNode } from "react";
import { act, cleanup, render, screen, waitFor } from "@testing-library/react";
import userEvent from "@testing-library/user-event";
import { MemoryRouter } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import type { DraftPlayerView } from "../../adapter/draft-adapter";
import type * as SetSelectorModule from "../../components/draft/SetSelector";

/**
 * Bot difficulty across a solo start, driven through the real setup screen: the
 * selector, set picker, cube panel, Start handler and draft store. Only the
 * WASM module, the persistence service and the network are stood in for.
 */
const wasm = vi.hoisted(() => ({
  ...(() => {
    Object.assign(globalThis, {
      __DEFAULT_MULTIPLAYER_SERVER_URL__: "wss://lobby.phase-rs.dev/ws",
      __TELEMETRY_URL__: "",
    });
    return {};
  })(),
  default: vi.fn(async () => undefined),
  start_quick_draft: vi.fn(),
  start_sealed_draft: vi.fn(),
  start_quick_cube_draft: vi.fn(),
  load_card_database: vi.fn(() => 0),
  set_draft_pick_enhancements: vi.fn(),
  export_draft_session: vi.fn(() => "session"),
  export_local_fifo_session: vi.fn(() => "fifo-export"),
}));

const persistence = vi.hoisted(() => ({
  cleanupQuickDraftLifecycle: vi.fn(async () => undefined),
  drainQuickDraftPersistence: vi.fn(async () => undefined),
  inspectActiveQuickDraftLifecycle: vi.fn(async () => null),
  persistQuickDraftSnapshot: vi.fn(async () => undefined),
}));

/** The set-draft start in flight. `SetSelector` discards its handler's promise. */
const setStart = vi.hoisted(() => ({ settled: null as Promise<unknown> | null }));

vi.mock("@wasm/draft", () => wasm);
vi.mock("../../services/quickDraftPersistence", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/quickDraftPersistence")>(),
  ...persistence,
}));
vi.mock("../../components/draft/SetSelector", async (importOriginal) => {
  const { SetSelector } = await importOriginal<typeof SetSelectorModule>();
  return {
    // The real picker; the wrapper only observes the start it would discard.
    SetSelector: (props: Parameters<typeof SetSelector>[0]) => (
      <SetSelector
        {...props}
        onStartDraft={(packs) => {
          setStart.settled = Promise.resolve(props.onStartDraft(packs)).catch((error: unknown) => error);
        }}
      />
    ),
  };
});
vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));
vi.mock("../../components/menu/MenuShell", () => ({ MenuShell: ({ children }: { children: ReactNode }) => <>{children}</> }));
vi.mock("../../components/draft/PackDisplay", () => ({ PackDisplay: () => null }));
vi.mock("../../components/draft/DraftIntro", () => ({ DraftIntro: () => <div data-testid="draft-started" /> }));
vi.mock("../../components/draft/SealedPackOpening", () => ({ SealedPackOpening: () => <div data-testid="draft-started" /> }));

import { DIFFICULTY_NAMES, useDraftStore } from "../../stores/draftStore";
import { DraftPage } from "../DraftPage";

const SESSION_ID = "local-0123456789abcdef";
const EASY = DIFFICULTY_NAMES.indexOf("Easy");
const HARD = DIFFICULTY_NAMES.indexOf("Hard");

function view(): DraftPlayerView {
  return {
    status: "Drafting", kind: "Quick", launch_capability: "None", distribution: "PickAndPass",
    commanders_required: 0, pool: [], current_pack: [], draft_effects: [],
    pool_groups: {
      color_groups: [], type_groups: [], cmc_groups: [], rarity_groups: [],
      type_filter_options: [], color_filter_options: [],
      color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
      workspace_capabilities: { rarity_group_order: null },
      workspace_row_classification: { creature_instance_ids: [], noncreature_instance_ids: [] },
    },
    seats: [], current_pack_number: 0, pick_number: 0, pass_direction: "Left",
    cards_per_pack: 14, required_pick_count: 1, pick_selection_mode: "Direct", pick_steps_per_pack: 14, pack_count: 3, min_deck_size: 40, addable_cards: [],
    timer_remaining_ms: null, standings: [], current_round: 0, next_pairing_round: 1, tournament_format: "Swiss",
    pod_policy: "Casual", pairings: [], match_config: { match_type: "Bo1" },
  };
}

function fifoStart(): { owner: number; view: DraftPlayerView } {
  return {
    owner: 7,
    view: {
      ...view(),
      flow: "FifoAsync",
      fifo: {
        state: { session_id: SESSION_ID, revision: 1, paused: null, review_clock: null },
        progress: { completed_steps: 0, round_completed_steps: 0 },
        queue_count: 1,
        head: { pack_id: 0, opening_seat: 0, round: 0, original_size: 14 },
        prompt_id: { session_id: SESSION_ID, seat: 0, generation: 3 },
        requirements: { picks: 1, burns: 0 },
        effects: null,
        clock: null,
      },
    },
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason: unknown) => void;
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  return { promise, resolve, reject };
}

const POOLS = JSON.stringify({ isd: { name: "Innistrad" } });

/** Every fetch a start makes, held until the test settles it. */
let poolFetch: ReturnType<typeof deferred<Response>>;
let databaseFetch: ReturnType<typeof deferred<Response>>;
let holdPoolFetch: boolean;

const MODES = [
  { mode: "quick", start: "Start Draft", packs: 3, construct: wasm.start_quick_draft, difficultyArgument: 1 },
  { mode: "sealed", start: "Start Sealed", packs: 6, construct: wasm.start_sealed_draft, difficultyArgument: 1 },
  { mode: "cube", start: "Start Cube Draft", packs: 0, construct: wasm.start_quick_cube_draft, difficultyArgument: 3 },
] as const;
type Mode = (typeof MODES)[number];

async function choose(name: string) {
  await userEvent.click(screen.getByRole("button", { name }));
}

function selectedDifficulty(): string[] {
  return ["Very Easy", "Easy", "Medium", "Hard", "Very Hard"].filter((name) =>
    screen.getByRole("button", { name }).getAttribute("aria-pressed") === "true");
}

/** Opens setup, chooses Hard over the Medium default, and presses Start. */
async function startAtHard({ mode, start, packs }: Mode) {
  render(<MemoryRouter initialEntries={[`/draft/quick?mode=${mode}`]}><DraftPage /></MemoryRouter>);
  expect(selectedDifficulty()).toEqual(["Medium"]);
  await choose("Hard");
  if (mode === "cube") {
    await userEvent.type(screen.getByPlaceholderText(/1 Lightning Bolt/), "1 Opt");
  } else {
    const tile = await screen.findByRole("button", { name: "Add a pack of Innistrad" });
    for (let pack = 0; pack < packs; pack += 1) await userEvent.click(tile);
  }
  holdPoolFetch = true;
  await choose(start);
}

/** Lets the start past its pool fetch (set drafts only) to the card database fetch. */
async function reachDatabaseFetch() {
  await act(async () => { poolFetch.resolve(new Response(POOLS)); });
  await waitFor(() => expect(fetch).toHaveBeenCalledWith(__CARD_DATA_URL__));
}

async function failStart({ mode }: Mode) {
  await act(async () => { databaseFetch.reject(new Error("card database unavailable")); });
  if (mode === "cube") {
    expect(await screen.findByText("card database unavailable")).toBeInTheDocument();
  } else {
    expect(await setStart.settled).toEqual(new Error("card database unavailable"));
  }
}

describe("DraftPage bot difficulty through a solo start", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    setStart.settled = null;
    holdPoolFetch = false;
    poolFetch = deferred();
    databaseFetch = deferred();
    wasm.start_quick_draft.mockReturnValue(fifoStart());
    wasm.start_quick_cube_draft.mockReturnValue(fifoStart());
    wasm.start_sealed_draft.mockReturnValue({ ...view(), kind: "Sealed" });
    vi.stubGlobal("fetch", vi.fn((url: string) => {
      if (url === __CARD_DATA_URL__) return databaseFetch.promise;
      if (url === __DRAFT_POOLS_URL__) {
        return holdPoolFetch ? poolFetch.promise : Promise.resolve(new Response(POOLS));
      }
      return Promise.resolve(new Response("{}"));
    }));
    useDraftStore.getState().reset();
    // `reset()` keeps the chosen difficulty, so pin the default between tests.
    useDraftStore.getState().setDifficulty(DIFFICULTY_NAMES.indexOf("Medium"));
  });

  afterEach(async () => {
    cleanup();
    useDraftStore.getState().reset();
    // Concurrent starts share one database fetch, so a start a failed test left
    // pending must settle here or the next test would join it.
    poolFetch.promise.catch(() => undefined);
    poolFetch.reject(new Error("test ended"));
    databaseFetch.resolve(new Response("db"));
    await setStart.settled;
    vi.unstubAllGlobals();
  });

  it.each(MODES)("keeps the chosen difficulty selected while a $mode start loads and after it fails", async (mode) => {
    await startAtHard(mode);
    await reachDatabaseFetch();
    expect(selectedDifficulty()).toEqual(["Hard"]);

    await failStart(mode);
    expect(mode.construct).not.toHaveBeenCalled();
    expect(selectedDifficulty()).toEqual(["Hard"]);
  });

  it.each(MODES)("keeps a difficulty chosen during a pending $mode start when that start fails", async (mode) => {
    await startAtHard(mode);
    // A set draft is still waiting on its pool fetch here, before the store's
    // lifecycle reset. A cube has no pool fetch and is already past that reset.
    await choose("Easy");
    await reachDatabaseFetch();
    expect(selectedDifficulty()).toEqual(["Easy"]);

    await failStart(mode);
    expect(mode.construct).not.toHaveBeenCalled();
    expect(selectedDifficulty()).toEqual(["Easy"]);
    expect(useDraftStore.getState()).toMatchObject({ phase: "setup", difficulty: EASY });
  });

  it.each(MODES)("runs a $mode start at the submitted difficulty when the selection changes meanwhile", async (mode) => {
    await startAtHard(mode);
    await choose("Easy");
    await reachDatabaseFetch();
    await act(async () => { databaseFetch.resolve(new Response("db")); });

    expect(await screen.findByTestId("draft-started")).toBeInTheDocument();
    expect(mode.construct).toHaveBeenCalledOnce();
    expect(mode.construct.mock.calls[0]![mode.difficultyArgument]).toBe(HARD);
    expect(useDraftStore.getState().difficulty).toBe(HARD);
  });
});
