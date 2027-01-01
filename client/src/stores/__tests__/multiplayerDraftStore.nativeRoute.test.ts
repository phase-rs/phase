import "fake-indexeddb/auto";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { clear as idbClear } from "idb-keyval";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

/*
 * A server-hosted seat on the real lifecycle store and the real
 * `ServerDraftAdapter`, over a scripted socket. The adapter is the real class;
 * the module boundary only records each instance it constructs. Storage is
 * real on fake-indexeddb. The shared engine answers no codec session, so the
 * draft socket delivers snapshots; deck art decoration answers no printings.
 * The game runtime's remote delivery and loop controller are doubled, and so
 * is the gameplay preference sender, since the real dispatch layer needs a
 * live engine.
 */

const recorded = vi.hoisted(() => ({ adapters: [] as unknown[] }));

// The draft engine's workspace policy and analysis, as contract-faithful
// fakes: the native adapter prepares the policy before it attaches.
vi.mock("../../adapter/draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../adapter/draft-adapter")>(),
  ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
}));
vi.mock("../../adapter/server-draft-adapter", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../adapter/server-draft-adapter")>();
  class RecordedServerDraftAdapter extends actual.ServerDraftAdapter {
    constructor(...args: ConstructorParameters<typeof actual.ServerDraftAdapter>) {
      super(...args);
      recorded.adapters.push(this);
    }
  }
  return { ...actual, ServerDraftAdapter: RecordedServerDraftAdapter };
});

vi.mock("../../adapter/wasm-adapter", () => ({
  WasmAdapter: class {},
  getSharedAdapter: () => ({
    openStateCodecSession: async () => null,
    getCardFaceData: async (name: string) => ({ scryfall_oracle_id: name }),
    checkDeckPrintingsBounds: async () => undefined,
    resolveDeckPrintingFinishes: async () => undefined,
  }),
}));

vi.mock("../../services/scryfall", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../services/scryfall")>(),
  getCardPrintings: async () => [],
}));

const runtime = vi.hoisted(() => ({
  processRemoteUpdate: vi.fn(async (..._args: unknown[]) => {}),
  preferenceSend: vi.fn(async (..._args: unknown[]) => true),
  controller: { start: () => {}, dispose: () => {} },
}));

vi.mock("../../game/dispatch", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../game/dispatch")>(),
  processRemoteUpdate: runtime.processRemoteUpdate,
  dispatchActionForGameSession: runtime.preferenceSend,
}));

vi.mock("../../game/controllers/gameLoopController", () => ({
  createGameLoopController: () => runtime.controller,
}));

const autosave = vi.hoisted(() => ({ calls: [] as unknown[] }));
vi.mock("../../services/draftDeckAutosave", () => ({
  autosaveDraftDeck: async (input: unknown) => {
    autosave.calls.push(input);
  },
}));

class MockWebSocket extends EventTarget {
  static OPEN = 1;
  static CLOSED = 3;
  static last: MockWebSocket | null = null;
  readyState = MockWebSocket.OPEN;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: (() => void) | null = null;
  send = vi.fn();
  close = vi.fn();
  constructor(public url: string) {
    super();
    MockWebSocket.last = this;
  }
}

vi.stubGlobal("WebSocket", MockWebSocket);

import { act, cleanup, renderHook } from "@testing-library/react";

import type { DraftCardInstance, DraftPlayerView, FifoPlayerView, FifoPromptId, SeatPublicView } from "../../adapter/draft-adapter";
import { repoRoot } from "../../adapter/__tests__/rustEnumVariants";
import { EMPTY_DRAFT_POOL_GROUPS } from "../../adapter/draft-adapter";
import {
  createDefaultDraftWorkspacePreferences,
  setArrivingCardBoardPreferences,
} from "../../components/draft/workspace/workspacePreferences";
import type { NativeDraftReadings, ServerDraftAdapter } from "../../adapter/server-draft-adapter";
import { nextSnapshotSeq } from "../../adapter/types";
import type { GameState, PriorityPassingMode } from "../../adapter/types";
import { PROTOCOL_VERSION } from "../../adapter/ws-adapter";
import { useGameplayPreferencesSync } from "../../hooks/useGameplayPreferencesSync";
import {
  getDraftStore,
  inspectActiveNativeDraft,
  loadPendingNativeDraftCommand,
  publishActiveNativeDraft,
  saveNativeDraftCapability,
  savePendingNativeDraftCommand,
} from "../../services/draftPersistence";
import {
  currentDraftOwnerGeneration,
  DRAFT_START_SEATS_UNFILLED,
  isMultiplayerDraftPodLive,
  useMultiplayerDraftStore,
} from "../multiplayerDraftStore";
import { useEffectivePriorityPassingMode } from "../effectivePriorityPassingMode";
import { useGameStore } from "../gameStore";
import { useMultiplayerStore } from "../multiplayerStore";
import { usePreferencesStore } from "../preferencesStore";

const ENDPOINT = "wss://native.example/ws";
const SESSION = "native-session-1";
const SEAT = 3;
const FULL_KEY_M1 = { game_code: "GAME-M1", generation: 1 };
const FULL_KEY_M2 = { game_code: "GAME-M2", generation: 1 };

const store = () => useMultiplayerDraftStore.getState();

/** The created host's seat and the joined guest's, as their saved commands are keyed. */
const HOST_SEAT = { endpoint: ENDPOINT, draftCode: "NAT001", seatIndex: 0, playerToken: "tok-host" };
const GUEST_SEAT = { endpoint: ENDPOINT, draftCode: "NAT001", seatIndex: SEAT, playerToken: "tok-seat-3" };

/**
 * Reach for a row that sends nothing: the seat saved no command, so none is
 * on its way to the socket behind its save.
 */
async function expectNothingSaved(seat: typeof HOST_SEAT): Promise<void> {
  await expect(loadPendingNativeDraftCommand(seat)).resolves.toEqual({ type: "absent" });
}

function nativeAdapter(): ServerDraftAdapter {
  const adapter = recorded.adapters.at(-1);
  if (!adapter) throw new Error("No native adapter was constructed");
  return adapter as ServerDraftAdapter;
}

// ── Socket script ─────────────────────────────────────────────────────

interface Frame {
  type: string;
  data?: { request_id?: number; action?: { type: string; data?: Record<string, unknown> }; [key: string]: unknown };
}

function frames(ws: MockWebSocket): Frame[] {
  return ws.send.mock.calls.map(([raw]) => JSON.parse(raw as string) as Frame);
}

function draftActions(ws: MockWebSocket): Frame["data"][] {
  return frames(ws).filter(({ type }) => type === "DraftAction").map(({ data }) => data);
}

function actionTypes(ws: MockWebSocket): string[] {
  return draftActions(ws).map((data) => data?.action?.type ?? "");
}

/** The exact text of every draft action written on `ws`. */
function actionTexts(ws: MockWebSocket): string[] {
  return ws.send.mock.calls
    .map(([raw]) => raw as string)
    .filter((raw) => (JSON.parse(raw) as Frame).type === "DraftAction");
}

function receive(ws: MockWebSocket, type: string, data: unknown): void {
  ws.onmessage?.({ data: JSON.stringify({ type, data }) });
}

function lastRequestId(ws: MockWebSocket, type: string): number {
  const ids = frames(ws).filter((frame) => frame.type === type).map((frame) => frame.data?.request_id);
  const id = ids.at(-1);
  if (typeof id !== "number") throw new Error(`No ${type} was written`);
  return id;
}

function accept(ws: MockWebSocket, type: string, result: unknown): void {
  receive(ws, "DraftCommandAccepted", { request_id: lastRequestId(ws, type), result });
}

function applied(
  ws: MockWebSocket,
  view: DraftPlayerView,
  promptId: FifoPromptId | null = null,
  readings?: NativeDraftReadings,
): void {
  accept(ws, "DraftAction", { type: "Applied", data: { prompt_id: promptId, view, ...(readings ? { readings } : {}) } });
}

function refused(ws: MockWebSocket, reason = "refused by core"): void {
  receive(ws, "DraftCommandRefused", {
    request_id: lastRequestId(ws, "DraftAction"),
    refusal: { type: "Rejected", data: { reason } },
  });
}

function push(ws: MockWebSocket, view: DraftPlayerView, readings?: NativeDraftReadings): void {
  receive(ws, "DraftStateUpdate", { view, ...(readings ? { readings } : {}) });
}

/** Readings as the server publishes them beside a view: offers on the host's seat alone. */
function readingsOf(
  filled: number[],
  start: NativeDraftReadings["start"]["start"],
  replace?: number[],
  override: string[] = [],
): NativeDraftReadings {
  return {
    start: { filled_seats: filled, start },
    ...(replace === undefined ? {} : { host_offers: { replace_seats: replace, override_matches: override } }),
  };
}

async function openSocket(setupType: string): Promise<MockWebSocket> {
  await vi.waitFor(() => expect(MockWebSocket.last).not.toBeNull());
  const ws = MockWebSocket.last!;
  ws.onmessage?.({ data: JSON.stringify({
    type: "ServerHello",
    data: { server_version: "0.0.0-test", build_commit: "test", protocol_version: PROTOCOL_VERSION, mode: "Full" },
  }) });
  await vi.waitFor(() => expect(frames(ws).map(({ type }) => type)).toContain(setupType));
  return ws;
}

// ── Views ─────────────────────────────────────────────────────────────

function card(instanceId: string, cmc = 1, name = instanceId): DraftCardInstance {
  return {
    instance_id: instanceId, name, set_code: "TST", collector_number: instanceId,
    rarity: "common", colors: [], cmc, type_line: "Creature",
  };
}

const LIBRARIAN: DraftCardInstance = { ...card("cogwork", 4, "Cogwork Librarian"), draft_effect: "additional_pick" };

function legacyView(overrides: Partial<DraftPlayerView> = {}): DraftPlayerView {
  return {
    status: "Drafting",
    kind: "Premier",
    launch_capability: "None",
    distribution: "PickAndPass",
    commanders_required: 0,
    current_pack_number: 0,
    pick_number: 0,
    pass_direction: "Left",
    current_pack: null,
    required_pick_count: 0,
    pick_selection_mode: "Direct",
    pool: [],
    draft_effects: [],
    pool_groups: EMPTY_DRAFT_POOL_GROUPS,
    seats: [],
    cards_per_pack: 14,
    pack_sizes: [14, 14, 14],
    pack_set_codes: ["TST", "TST", "TST"],
    pack_pick_steps: [14, 14, 14],
    pick_steps_per_pack: 14,
    pack_count: 3,
    min_deck_size: 40,
    addable_cards: ["Plains", "Island", "Swamp", "Mountain", "Forest"],
    timer_remaining_ms: null,
    standings: [],
    current_round: 0,
    next_pairing_round: 1,
    tournament_format: "Swiss",
    pod_policy: "Competitive",
    pairings: [],
    match_config: { match_type: "Bo1" },
    ...overrides,
  } as DraftPlayerView;
}

function prompt(generation: number): FifoPromptId {
  return { session_id: SESSION, seat: SEAT, generation };
}

interface FifoOptions {
  revision: number;
  prompt?: FifoPromptId | null;
  status?: DraftPlayerView["status"];
  pool?: DraftCardInstance[];
  pack?: DraftCardInstance[] | null;
  queue?: number;
  fifo?: Partial<FifoPlayerView>;
  paused?: FifoPlayerView["state"]["paused"];
  reviewClock?: FifoPlayerView["state"]["review_clock"];
}

/** A complete FIFO view for seat 3 of `SESSION`, spelled as core publishes it. */
function fifoView(options: FifoOptions): DraftPlayerView {
  const fifo: FifoPlayerView = {
    state: {
      session_id: SESSION,
      revision: options.revision,
      paused: options.paused ?? null,
      review_clock: options.reviewClock ?? null,
    },
    progress: { completed_steps: 0, round_completed_steps: 0 },
    queue_count: options.queue ?? 1,
    head: options.prompt === null ? null : { pack_id: 7, opening_seat: SEAT, round: 1, original_size: 14 },
    prompt_id: options.prompt === undefined ? prompt(3) : options.prompt,
    requirements: { picks: 1, burns: 0 },
    effects: null,
    clock: null,
    ...options.fifo,
  };
  return {
    ...legacyView({
      status: options.status ?? "Drafting",
      pool: options.pool ?? [],
      current_pack: options.pack === undefined ? [card("a"), card("b"), card("c")] : options.pack,
    }),
    flow: "FifoAsync",
    fifo,
  } as DraftPlayerView;
}

/** The Commander Draft head of section 12: picks 2, or 3 with the Librarian. */
function commanderView(revision: number, generation: number, pool: DraftCardInstance[], effectIds = ["cogwork"]): DraftPlayerView {
  return {
    ...fifoView({
      revision,
      prompt: prompt(generation),
      pool,
      fifo: {
        requirements: { picks: 2, burns: 0 },
        effects: { card_instance_ids: effectIds, requirements: [{ picks: 3, burns: 0 }] },
      },
    }),
    kind: "CommanderDraft",
  } as DraftPlayerView;
}

function revisionOf(view: DraftPlayerView | null | undefined): number | null {
  return view?.flow === "FifoAsync" ? view.fifo.state.revision : null;
}

// ── Seats ─────────────────────────────────────────────────────────────

const createSettings = {
  displayName: "Host",
  setCodes: ["TST"],
  kind: "Premier" as const,
  public: false,
  tournamentFormat: "Swiss" as const,
  podPolicy: "Competitive" as const,
  podSize: 8,
};

/** A native creator (seat 0) on the real store; the route signal, when given, ends it. */
async function createdSeat(signal?: AbortSignal): Promise<MockWebSocket> {
  MockWebSocket.last = null;
  const opening = store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings, signal });
  const ws = await openSocket("CreateDraftWithSettings");
  accept(ws, "CreateDraftWithSettings", {
    type: "Created", data: { draft_code: "NAT001", player_token: "tok-host", seat_index: 0, stream_generation: 1 },
  });
  await expect(opening).resolves.toEqual({ status: "opened" });
  return ws;
}

/** A native guest holding seat 3, joined on a FIFO lobby view. */
async function joinedSeat(signal?: AbortSignal): Promise<MockWebSocket> {
  MockWebSocket.last = null;
  const opening = store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Cara", signal });
  const ws = await openSocket("JoinDraftWithPassword");
  accept(ws, "JoinDraftWithPassword", {
    type: "Joined",
    data: {
      draft_code: "NAT001", player_token: "tok-seat-3", seat_index: SEAT,
      view: fifoView({ revision: 1, status: "Lobby", prompt: null, pack: null }),
      stream_generation: 1,
    },
  });
  await expect(opening).resolves.toEqual({ status: "opened" });
  return ws;
}

/** A seat-3 guest at prompt g3 whose pool holds `cheap` (mana value 1), placed. */
async function fifoSeatAtG3(): Promise<MockWebSocket> {
  const ws = await joinedSeat();
  push(ws, fifoView({ revision: 2, prompt: prompt(3), pool: [card("cheap", 1)] }));
  expect(store().phase).toBe("drafting");
  expect(store().workspaceState?.placements.cheap).toBeDefined();
  return ws;
}

/**
 * A resume from the connection-lost screen: a new adapter writes
 * `ReconnectDraft` on its own socket, and its answer is installed.
 */
async function resumeReattaches(view: DraftPlayerView, readings?: NativeDraftReadings): Promise<void> {
  const built = recorded.adapters.length;
  MockWebSocket.last = null;
  const resuming = store().resumeNativeDraft();
  const ws = await openSocket("ReconnectDraft");
  expect(recorded.adapters.length).toBe(built + 1);
  accept(ws, "ReconnectDraft", { type: "Reconnected", data: { view, stream_generation: 2, ...(readings ? { readings } : {}) } });
  await expect(resuming).resolves.toEqual({ status: "resumed" });
}

beforeEach(async () => {
  localStorage.clear();
  // These rows place arrivals by mana value; fresh profiles group the Pool by
  // color, so pin the Pool geometry the page would publish. Module state, so
  // reset it for every row.
  setArrivingCardBoardPreferences({
    ...createDefaultDraftWorkspacePreferences().sideboard,
    sort: "cmc",
    order: "none",
  });
  await idbClear(getDraftStore());
  recorded.adapters.length = 0;
  autosave.calls.length = 0;
  runtime.processRemoteUpdate.mockClear();
  runtime.preferenceSend.mockClear();
  MockWebSocket.last = null;
});

afterEach(async () => {
  await store().leave(true);
  vi.useRealTimers();
  vi.restoreAllMocks();
});

// ── Rows ──────────────────────────────────────────────────────────────

describe("native start through the lifecycle store", () => {
  it("starts a created pod with StartDraft and installs the view the server displays", async () => {
    const ws = await createdSeat();
    const starting = store().startDraft();
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["StartDraft"]));
    expect(draftActions(ws)[0]?.action).toEqual({ type: "StartDraft" });
    applied(ws, legacyView({ status: "Drafting", current_pack: [card("a")], required_pick_count: 1 }));
    await starting;
    expect(store().phase).toBe("drafting");
    expect(store().view).toBe(nativeAdapter().currentDraftView);
  });

  it("sends no start for a native guest", async () => {
    const ws = await joinedSeat();
    await store().startDraft();
    await expectNothingSaved(GUEST_SEAT);
    expect(actionTypes(ws)).toEqual([]);
  });

  it("writes nothing once the route ends while its StartDraft is pending", async () => {
    const route = new AbortController();
    const ws = await createdSeat(route.signal);
    const starting = store().startDraft();
    // Reach: the StartDraft frame was written.
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["StartDraft"]));
    route.abort();
    const afterAbort = { ...store() };
    await starting;
    expect(store().error).toBeNull();
    expect({ ...store() }).toEqual(afterAbort);
  });

  it("installs nothing into a reset store when a pending StartDraft is applied", async () => {
    const ws = await createdSeat();
    const starting = store().startDraft();
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["StartDraft"]));
    store().reset();
    const resetPhase = store().phase;
    applied(ws, legacyView({ status: "Drafting", current_pack: [card("a")], required_pick_count: 1 }));
    await starting;
    expect(store().view).toBeNull();
    expect(store().phase).toBe(resetPhase);
  });
});

describe("native FIFO selections by prompt", () => {
  it("selects on the view's prompt and installs the adapter's displayed view", async () => {
    const ws = await fifoSeatAtG3();
    const picking = store().submitPick("a");
    await vi.waitFor(() => expect(draftActions(ws)).toHaveLength(1));
    expect(draftActions(ws)).toEqual([expect.objectContaining({
      action: {
        type: "Select",
        data: {
          seat: SEAT, prompt_id: prompt(3), picked_card_instance_ids: ["a"],
          burned_card_instance_ids: [], effect_card_instance_ids: [],
        },
      },
    })]);
    applied(ws, fifoView({ revision: 3, prompt: prompt(4), pool: [card("cheap", 1), card("a")] }), prompt(3));
    await expect(picking).resolves.toEqual({ status: "acknowledged" });
    expect(store().view).toBe(nativeAdapter().currentDraftView);
    // Pool-first: a drafted card lands in the Pool.
    expect(store().workspaceState?.placements.a?.zone).toBe("sideboard");
  });

  it("refuses an auto-pick and a view with no prompt before anything is sent", async () => {
    const ws = await fifoSeatAtG3();
    await expect(store().autoPickCard()).resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    push(ws, fifoView({ revision: 3, prompt: null, pool: [card("cheap", 1)] }));
    await expect(store().submitPick("a")).resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expectNothingSaved(GUEST_SEAT);
    expect(actionTypes(ws)).toEqual([]);
  });

  it("classifies and places a Commander Draft selection that uses Cogwork Librarian", async () => {
    const ws = await joinedSeat();
    push(ws, commanderView(2, 3, [card("kept"), LIBRARIAN]));

    // Hostile: the published counts, 3 with the Librarian and 2 without.
    await expect(store().submitPickWithDraftEffect("cogwork", ["a", "b"]))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expect(store().submitPickStep(["a", "b", "c"]))
      .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    await expectNothingSaved(GUEST_SEAT);
    expect(actionTypes(ws)).toEqual([]);

    const picking = store().submitPickWithDraftEffect("cogwork", ["a", "b", "c"]);
    await vi.waitFor(() => expect(draftActions(ws)).toHaveLength(1));
    expect(draftActions(ws)[0]?.action?.data).toMatchObject({
      picked_card_instance_ids: ["a", "b", "c"], effect_card_instance_ids: ["cogwork"],
    });
    applied(ws, commanderView(3, 4, [card("kept"), card("a"), card("b"), card("c")]), prompt(3));
    await expect(picking).resolves.toEqual({ status: "acknowledged" });
    const placements = store().workspaceState!.placements;
    expect(Object.keys(placements).sort()).toEqual(["a", "b", "c", "kept"]);
    expect(placements.cogwork).toBeUndefined();
  });

  it("acknowledges a Librarian selection while a second Librarian stays in the pool", async () => {
    const second: DraftCardInstance = { ...LIBRARIAN, instance_id: "cogwork-2" };
    const ws = await joinedSeat();
    push(ws, commanderView(2, 3, [LIBRARIAN, second], ["cogwork", "cogwork-2"]));
    const picking = store().submitPickWithDraftEffect("cogwork", ["a", "b", "c"]);
    await vi.waitFor(() => expect(draftActions(ws)).toHaveLength(1));
    applied(ws, commanderView(3, 4, [second, card("a"), card("b"), card("c")], []), prompt(3));
    await expect(picking).resolves.toEqual({ status: "acknowledged" });
    expect(store().view?.pool.map((entry) => entry.instance_id)).toEqual(["cogwork-2", "a", "b", "c"]);
  });

  it("changes nothing when core refuses a burn-requiring prompt and nothing was pushed", async () => {
    const ws = await joinedSeat();
    push(ws, fifoView({ revision: 2, prompt: prompt(3), fifo: { requirements: { picks: 1, burns: 1 } } }));
    store().selectCard("a");
    const before = store();
    const picking = store().submitPick("a");
    // Reach: the Select frame was written, composing no burn.
    await vi.waitFor(() => expect(draftActions(ws)[0]?.action?.data).toMatchObject({ burned_card_instance_ids: [] }));
    refused(ws, "the prompt requires a burn");
    await expect(picking).resolves.toEqual({ status: "rejected", reason: "adapter" });
    expect(store().view).toBe(before.view);
    expect(store().selectedCard).toBe("a");
    expect(store().interactionGeneration).toBe(before.interactionGeneration);
  });
});

describe("native legacy picks", () => {
  it("keeps the legacy reducer's own actions on a legacy native view", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ current_pack: [card("a"), card("b")], required_pick_count: 1, pool: [{ ...LIBRARIAN, instance_id: "cog" }] }));
    const effect = store().submitPickWithDraftEffect("cog", ["a", "b"]);
    await vi.waitFor(() => expect(draftActions(ws)).toHaveLength(1));
    expect(draftActions(ws)[0]?.action).toEqual({
      type: "PickWithDraftEffect", data: { seat: 0, effect_card_instance_id: "cog", card_instance_ids: ["a", "b"] },
    });
    applied(ws, legacyView({ pool: [card("a"), card("b")], pick_number: 1 }));
    await expect(effect).resolves.toEqual({ status: "acknowledged" });

    push(ws, legacyView({
      kind: "CommanderDraft", pick_number: 1, current_pack: [card("c"), card("d"), card("e")],
      required_pick_count: 2, pool: [card("a"), card("b")],
    }));
    const step = store().submitPickStep(["c", "d"]);
    await vi.waitFor(() => expect(draftActions(ws)).toHaveLength(2));
    expect(draftActions(ws)[1]?.action).toEqual({ type: "Pick", data: { seat: 0, card_instance_ids: ["c", "d"] } });
    applied(ws, legacyView({ kind: "CommanderDraft", pick_number: 2, pool: [card("a"), card("b"), card("c"), card("d")] }));
    await expect(step).resolves.toEqual({ status: "acknowledged" });
  });
});

describe("the prompt fence", () => {
  it("moves the interaction generation with the engine's prompt only", async () => {
    const ws = await fifoSeatAtG3();
    const owner = currentDraftOwnerGeneration();
    store().selectCard("a");
    const g3 = store().interactionGeneration;

    // A tail arrival: the same prompt, one more queued pack.
    push(ws, fifoView({ revision: 3, prompt: prompt(3), pool: [card("cheap", 1)], queue: 2 }));
    expect(store().selectedCard).toBe("a");
    expect(store().interactionGeneration).toBe(g3);

    push(ws, fifoView({ revision: 4, prompt: prompt(4), pool: [card("cheap", 1)] }));
    expect(store().selectedCard).toBeNull();
    expect(store().interactionGeneration).toBeGreaterThan(g3);
    expect(store().interactionGenerationCause).toBe("engine-prompt");
    const g4 = store().interactionGeneration;

    const unlocks: { generation: number; cause: string }[] = [];
    const unsubscribe = useMultiplayerDraftStore.subscribe((state, previous) => {
      if (previous.pickInteractionLocked && !state.pickInteractionLocked) {
        unlocks.push({ generation: state.interactionGeneration, cause: state.interactionGenerationCause });
      }
    });
    const picking = store().submitPick("a");
    await vi.waitFor(() => expect(draftActions(ws)).toHaveLength(1));
    applied(ws, fifoView({ revision: 5, prompt: prompt(5), pool: [card("cheap", 1), card("a")] }), prompt(4));
    await expect(picking).resolves.toEqual({ status: "acknowledged" });
    unsubscribe();
    expect(unlocks).toEqual([{ generation: expect.any(Number), cause: "accepted-selection" }]);
    expect(unlocks[0]!.generation).toBeGreaterThan(g4);
    expect(currentDraftOwnerGeneration()).toBe(owner);
  });

  it("never moves it on a legacy view", async () => {
    const ws = await createdSeat();
    const generation = store().interactionGeneration;
    push(ws, legacyView({ current_pack: [card("a")], required_pick_count: 1 }));
    push(ws, legacyView({ pick_number: 1, current_pack: [card("b")], required_pick_count: 1, pool: [card("a")] }));
    // Reach: both views were installed.
    expect(store().view?.pick_number).toBe(1);
    expect(store().interactionGeneration).toBe(generation);
  });

  it("never reissues a published generation", async () => {
    // A fresh module, so the store's counters start from their initial values.
    vi.resetModules();
    const fresh = await import("../multiplayerDraftStore");
    const published: number[] = [];
    const unsubscribe = fresh.useMultiplayerDraftStore.subscribe((state, previous) => {
      if (state.interactionGeneration !== previous.interactionGeneration) published.push(state.interactionGeneration);
    });
    MockWebSocket.last = null;
    const opening = fresh.useMultiplayerDraftStore.getState().joinNativeDraft({
      endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Cara",
    });
    const ws = await openSocket("JoinDraftWithPassword");
    accept(ws, "JoinDraftWithPassword", {
      type: "Joined",
      data: {
        draft_code: "NAT001", player_token: "tok-seat-3", seat_index: SEAT,
        view: fifoView({ revision: 1, status: "Lobby", prompt: null, pack: null }),
      },
    });
    await expect(opening).resolves.toEqual({ status: "opened" });
    push(ws, fifoView({ revision: 2, prompt: prompt(3) }));
    push(ws, fifoView({ revision: 3, prompt: prompt(4) }));
    // Reach: both prompt moves were published.
    expect(fresh.useMultiplayerDraftStore.getState().interactionGenerationCause).toBe("engine-prompt");
    fresh.useMultiplayerDraftStore.getState().reset();
    unsubscribe();
    await fresh.useMultiplayerDraftStore.getState().leave(true);
    expect(published.length).toBeGreaterThanOrEqual(4);
    expect(new Set(published).size).toBe(published.length);
  });
});

describe("native deck submission", () => {
  async function deckbuildingSeat(signal?: AbortSignal): Promise<MockWebSocket> {
    const ws = await createdSeat(signal);
    push(ws, legacyView({ status: "Deckbuilding", pool: [card("spell", 2, "Spell")], deck_submission_open: true }));
    expect(store().phase).toBe("deckbuilding");
    // Pool-first: the drafted card starts in the Pool; the deck holds it once moved.
    store().setWorkspacePlacement("spell", { zone: "deck", row: 0, column: 0, order: 0 });
    expect(store().workspaceState?.placements.spell?.zone).toBe("deck");
    return ws;
  }

  it("submits the deck and records it once the server applies it", async () => {
    const ws = await deckbuildingSeat();
    const submitting = store().submitDeck();
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["SubmitDeck"]));
    applied(ws, legacyView({ status: "Deckbuilding", pool: [card("spell", 2, "Spell")], deck_submission_open: true }));
    await submitting;
    expect(store().submittedDeck).toEqual(["Spell"]);
    expect(store().view).toBe(nativeAdapter().currentDraftView);
  });

  it("records nothing when the server refuses the deck", async () => {
    const ws = await deckbuildingSeat();
    const submitting = store().submitDeck();
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["SubmitDeck"]));
    refused(ws, "deck too small");
    await expect(submitting).rejects.toThrow("deck too small");
    expect(store().submittedDeck).toEqual([]);
    expect(store().error).toBe("deck too small");
  });

  it("writes nothing once the route ends while its SubmitDeck is pending", async () => {
    const route = new AbortController();
    const ws = await deckbuildingSeat(route.signal);
    const submitting = store().submitDeck();
    // Reach: the SubmitDeck frame was written.
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["SubmitDeck"]));
    route.abort();
    await expect(submitting).rejects.toThrow();
    expect(store().submittedDeck).toEqual([]);
    expect(store().error).toBeNull();
    expect(autosave.calls).toEqual([]);
  });
});

describe("native shared-stack decisions", () => {
  function winstonView(options: {
    decisions: number;
    activeSeat: number;
    pool: DraftCardInstance[];
    timer?: number | null;
  }): DraftPlayerView {
    return legacyView({
      kind: "Winston",
      pool: options.pool,
      timer_remaining_ms: options.timer ?? null,
      shared_stack: {
        main_stack_remaining: 40,
        total_cards: 42,
        active_seat: options.activeSeat,
        active_pile: 0,
        piles: [0, 1, 2].map((index) => ({
          index,
          total: 1,
          revealed: [],
          legality: [
            { decision: "Take" as const, refusal: null },
            { decision: "Decline" as const, refusal: null },
          ],
        })),
        decisions: options.decisions,
        history: [],
        forced_draw: null,
      },
    });
  }

  it("sends a decision and acknowledges it on the applied counter", async () => {
    const ws = await createdSeat();
    push(ws, winstonView({ decisions: 4, activeSeat: 0, pool: [card("cheap", 1)] }));
    const deciding = store().submitSharedStackDecision(0, "Take");
    await vi.waitFor(() => expect(draftActions(ws)[0]?.action).toEqual({ type: "SharedStackDecision", data: { seat: 0, pile: 0, decision: "Take" } }));
    applied(ws, winstonView({ decisions: 5, activeSeat: 1, pool: [card("cheap", 1), card("taken", 3)] }));
    await expect(deciding).resolves.toEqual({ status: "acknowledged" });
  });

  it("installs the timer's forced decision pushed under the token once its own decision is refused", async () => {
    const ws = await createdSeat();
    push(ws, winstonView({ decisions: 4, activeSeat: 0, pool: [card("cheap", 1)] }));
    const deciding = store().submitSharedStackDecision(0, "Take");
    // Guard: the SharedStackDecision frame was written.
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["SharedStackDecision"]));
    push(ws, winstonView({ decisions: 5, activeSeat: 1, pool: [card("cheap", 1), card("costly", 5)], timer: 45000 }));
    // Guard: the push reached the adapter while the store skipped it.
    expect(nativeAdapter().currentDraftView?.shared_stack?.active_seat).toBe(1);
    expect(store().view?.shared_stack?.active_seat).toBe(0);
    refused(ws, "not your turn");
    await expect(deciding).resolves.toEqual({ status: "rejected", reason: "adapter" });
    expect(store().view?.shared_stack?.active_seat).toBe(1);
    expect(store().timerRemainingMs).toBe(45000);
    const placements = store().workspaceState!.placements;
    expect(placements.costly.column).toBeGreaterThan(placements.cheap.column);
  });

  it("keeps the connection-lost screen when a decision the close rejected settles", async () => {
    const ws = await createdSeat();
    push(ws, winstonView({ decisions: 4, activeSeat: 0, pool: [card("cheap", 1)] }));
    const deciding = store().submitSharedStackDecision(0, "Take");
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["SharedStackDecision"]));
    push(ws, winstonView({ decisions: 5, activeSeat: 1, pool: [card("cheap", 1), card("costly", 5)] }));
    // Reach: the adapter displays the frame the decision held back.
    expect(nativeAdapter().currentDraftView?.shared_stack?.active_seat).toBe(1);
    ws.onclose?.();
    expect(store().phase).toBe("error");
    // Reach: the close rejected the decision, so its settle ran.
    await expect(deciding).resolves.toEqual({ status: "rejected", reason: "adapter" });
    expect(store().phase).toBe("error");
    expect(store().view?.shared_stack?.active_seat).toBe(0);
  });

  it("keeps the connection-lost screen when an accepted decision arrives with the close, and a resume reattaches", async () => {
    const ws = await createdSeat();
    push(ws, winstonView({ decisions: 4, activeSeat: 0, pool: [card("cheap", 1)] }));
    const deciding = store().submitSharedStackDecision(0, "Take");
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["SharedStackDecision"]));
    const answered = winstonView({ decisions: 5, activeSeat: 1, pool: [card("cheap", 1), card("taken", 3)] });
    // The answer and the close in one task, before the decision's continuation
    // runs: the order a compressed answer and a close held during its inflate arrive in.
    applied(ws, answered);
    ws.onclose?.();
    expect(store().phase).toBe("error");
    // Reach: the accepted answer settled the decision.
    await expect(deciding).resolves.toEqual({ status: "acknowledged" });
    expect(store().phase).toBe("error");
    expect(isMultiplayerDraftPodLive(store())).toBe(false);
    expect(store().view?.shared_stack?.active_seat).toBe(0);
    expect(store().pickInteractionLocked).toBe(false);
    await resumeReattaches(answered);
    expect(store().phase).toBe("drafting");
    expect(store().view?.shared_stack?.active_seat).toBe(1);
  });
});

describe("native FIFO pause publication", () => {
  it("publishes a paused FIFO view's pause and clears it on the resumed view", async () => {
    const ws = await fifoSeatAtG3();
    push(ws, fifoView({
      revision: 3, status: "Paused", prompt: prompt(3), pool: [card("cheap", 1)],
      paused: { phase: "Drafting", reason: "PausedByHost" },
    }));
    // Guard: the paused view is the displayed one.
    expect(store().view).toBe(nativeAdapter().currentDraftView);
    expect(store().paused).toBe(true);
    expect(store().pauseReason).toBe("PausedByHost");
    push(ws, fifoView({ revision: 4, prompt: prompt(3), pool: [card("cheap", 1)] }));
    expect(store().paused).toBe(false);
    expect(store().pauseReason).toBeNull();
  });
});

describe("the native match seat", () => {
  function matchStart(ws: MockWebSocket, matchId: string, fullKey: typeof FULL_KEY_M1): void {
    receive(ws, "DraftMatchStart", {
      match_id: matchId, round: 1, game_code: fullKey.game_code, full_key: fullKey,
      player_token: "tok-host", your_player: 1, opponent_name: "Bo", opponent_player: 0,
    });
  }

  /** The seat's `GameStarted`, its board spelled as the server sends one, with `board`'s fields over it. */
  function gameStarted(ws: MockWebSocket, fullKey: typeof FULL_KEY_M1, label: string, board: Partial<GameState> = {}): void {
    receive(ws, "GameStarted", {
      state: {
        label, turn_number: 1, active_player: 0, priority_player: 0, phase: "PreCombatMain",
        waiting_for: { type: "Priority", data: { player: 0 } }, players: [], objects: {}, ...board,
      },
      your_player: 1,
      full_key: fullKey,
    });
  }

  it("installs the runtime on the accepted GameStarted and seats the game from the server", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ status: "MatchInProgress", current_round: 1 }));
    const adapter = nativeAdapter();
    const dispose = vi.spyOn(adapter, "dispose");

    matchStart(ws, "m1", FULL_KEY_M1);
    expect(store().nativeMatchSeat).toBeNull();
    // Hostile: a GameStarted for another key installs nothing.
    gameStarted(ws, FULL_KEY_M2, "stale");
    await Promise.resolve();
    expect(store().nativeMatchSeat).toBeNull();
    expect(useGameStore.getState().adapter).not.toBe(adapter);

    gameStarted(ws, FULL_KEY_M1, "m1");
    await vi.waitFor(() => expect(store().nativeMatchSeat).not.toBeNull());
    expect(useGameStore.getState().gameId).toBe("draft-match-m1");
    expect(useGameStore.getState().adapter).toBe(adapter);
    expect(store().nativeMatchSeat).toMatchObject({
      gameId: "draft-match-m1", matchId: "m1", yourPlayer: 1, opponentPlayer: 0, opponentName: "Bo",
    });
    const m1Session = useGameStore.getState().gameSessionGeneration;
    await expect(store().startMatch()).resolves.toBe("draft-match-m1");

    receive(ws, "StateUpdate", {
      state: { label: "next", turn_number: 2, players: [], objects: {} }, events: [], full_key: FULL_KEY_M1,
    });
    await vi.waitFor(() => expect(runtime.processRemoteUpdate).toHaveBeenCalledTimes(1));
    expect((runtime.processRemoteUpdate.mock.calls[0]![0] as { state: { label: string } }).state.label).toBe("next");

    matchStart(ws, "m2", FULL_KEY_M2);
    expect(store().nativeMatchSeat).toBeNull();
    gameStarted(ws, FULL_KEY_M2, "m2");
    await vi.waitFor(() => expect(store().nativeMatchSeat?.matchId).toBe("m2"));
    // The later match's game runs on the same adapter, as a new session.
    expect(useGameStore.getState().adapter).toBe(adapter);
    expect(useGameStore.getState().gameSessionGeneration).not.toBe(m1Session);

    await store().leave(true);
    expect(store().nativeMatchSeat).toBeNull();
    expect(dispose).toHaveBeenCalledTimes(1);
  });

  /**
   * A reload's tab: the host's seat stored, recovered on a route that `route`
   * ends. `begun` runs right after the resume is called, before its socket opens.
   */
  async function recoveredOnRoute(
    route: AbortController,
    answer: (ws: MockWebSocket) => void,
    begun?: () => void,
  ): Promise<MockWebSocket> {
    const pointer = await saveNativeDraftCapability({
      capabilityId: "cap-route", endpoint: ENDPOINT, draftCode: "NAT001",
      playerToken: "tok-host", seatIndex: 0, participant: "host",
    });
    await publishActiveNativeDraft(pointer);
    MockWebSocket.last = null;
    const resuming = store().resumeNativeDraft({ signal: route.signal });
    begun?.();
    const ws = await openSocket("ReconnectDraft");
    answer(ws);
    accept(ws, "ReconnectDraft", {
      type: "Reconnected",
      data: { view: legacyView({ status: "MatchInProgress", current_round: 1 }), stream_generation: 2 },
    });
    await expect(resuming).resolves.toEqual({ status: "resumed" });
    return ws;
  }

  it("refuses Start Match for an installed match while its seat is being left", async () => {
    await recoveredOnRoute(new AbortController(), (ws) => {
      matchStart(ws, "m1", FULL_KEY_M1);
      gameStarted(ws, FULL_KEY_M1, "m1");
    });
    await vi.waitFor(() => expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1"));

    const leaving = store().leave(false);
    await expect(store().startMatch()).resolves.toBeNull();
    expect(store().error).toBe("podError.ending");
    await leaving;
    expect(store()).toMatchObject({ role: null, phase: "idle", error: null });
  });

  it("ends a recovered seat with its route while no match is installed", async () => {
    const route = new AbortController();
    const ws = await recoveredOnRoute(route, () => {});
    const dispose = vi.spyOn(nativeAdapter(), "dispose");
    // Reach: the recovered seat is installed and live.
    expect(store().transport).toBe("native");
    expect(isMultiplayerDraftPodLive(store())).toBe(true);
    await expect(store().startMatch()).resolves.toBeNull();

    route.abort();
    await vi.waitFor(() => expect(dispose).toHaveBeenCalledTimes(1));
    expect(ws.close).toHaveBeenCalled();
    expect(store().transport).toBeNull();
    expect(store().phase).toBe("idle");
  });

  it("keeps a recovered seat past its route once Start Match opens its installed match", async () => {
    const route = new AbortController();
    await recoveredOnRoute(route, (ws) => {
      matchStart(ws, "m1", FULL_KEY_M1);
      gameStarted(ws, FULL_KEY_M1, "m1");
    });
    await vi.waitFor(() => expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1"));
    const dispose = vi.spyOn(nativeAdapter(), "dispose");
    await expect(store().startMatch()).resolves.toBe("draft-match-m1");

    route.abort();
    expect(dispose).not.toHaveBeenCalled();
    expect(store().transport).toBe("native");
    expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1");
    expect(useGameStore.getState().gameId).toBe("draft-match-m1");
    expect(useGameStore.getState().adapter).toBe(nativeAdapter());
  });

  it("publishes the lost connection of a match whose socket closed while its runtime installed", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ status: "MatchInProgress", current_round: 1 }));
    matchStart(ws, "m1", FULL_KEY_M1);
    gameStarted(ws, FULL_KEY_M1, "m1");
    ws.onclose?.();
    // Reach: the closed socket's match still installed its runtime.
    await vi.waitFor(() => expect(store().nativeMatchSeat).not.toBeNull());
    expect(useGameStore.getState().gameId).toBe("draft-match-m1");
    expect(store().nativeMatchSeat).toMatchObject({ gameId: "draft-match-m1", connection: "lost" });
    expect(store().phase).toBe("error");
  });

  describe("the saved return mode of a reattached match board", () => {
    /** Seat 1's board as the engine saved it: a live Auto-pass over FullControl. */
    const AUTO_PASS_OVER_FULL_CONTROL: Partial<GameState> = {
      priority_passing_modes: { 1: "AutoPass" },
      priority_passing_returns: { 1: "FullControl" },
    };
    const initialPreference = usePreferencesStore.getState();

    beforeEach(() => {
      usePreferencesStore.setState({ priorityPassingMode: "Standard" });
      useMultiplayerStore.getState().setActivePlayerId(1);
    });

    afterEach(() => {
      cleanup();
      usePreferencesStore.setState({
        priorityPassingMode: initialPreference.priorityPassingMode,
        priorityPassingModePicks: initialPreference.priorityPassingModePicks,
      });
      useMultiplayerStore.getState().setActivePlayerId(null);
    });

    /** The action types the preference sync sent, in order. */
    function preferenceSends(): string[] {
      return runtime.preferenceSend.mock.calls.map(([action]) => (action as { type: string }).type);
    }

    /** The base modes the preference sync sent, in order. */
    function modeSends(): Array<string | undefined> {
      return runtime.preferenceSend.mock.calls.flatMap(([action]) => {
        const preference = action as { type?: string; data?: { mode?: string } };
        return preference.type === "SetPriorityPassingMode" ? [preference.data?.mode] : [];
      });
    }

    /** The preference sync and the effective mode, mounted together as the game screen mounts them. */
    function renderPreferenceHooks() {
      return renderHook(() => {
        useGameplayPreferencesSync();
        return useEffectivePriorityPassingMode();
      });
    }

    /**
     * Where a pick lands in the reattach: right after the resume is called,
     * before its socket opens; inside the socket's answer, after
     * `ReconnectDraft` is written and before the match's frames; or while the
     * install fetches the board.
     */
    type ReattachWindow = "resumeCalled" | "socketAnswer" | "install";

    /**
     * A reload's reattach to the running match m1, whose `GameStarted` carries
     * `board`. `during.run` runs once, in `during.window`.
     */
    async function reattachedTo(
      board: Partial<GameState>,
      during?: { readonly window: ReattachWindow; readonly run: () => void },
    ): Promise<void> {
      const runIn = (window: ReattachWindow) => {
        if (during?.window === window) during.run();
      };
      await recoveredOnRoute(new AbortController(), (ws) => {
        runIn("socketAnswer");
        if (during?.window === "install") {
          const adapter = nativeAdapter();
          const fetch = adapter.getSnapshot.bind(adapter);
          vi.spyOn(adapter, "getSnapshot").mockImplementationOnce(async () => {
            runIn("install");
            return fetch();
          });
        }
        matchStart(ws, "m1", FULL_KEY_M1);
        gameStarted(ws, FULL_KEY_M1, "m1", board);
      }, () => runIn("resumeCalled"));
      await vi.waitFor(() => expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1"));
    }

    /** The engine ended seat 1's Auto-pass and gave back `mode`: the installed board's next state commits. */
    async function autoPassEnds(mode: PriorityPassingMode): Promise<void> {
      const installed = useGameStore.getState().gameState!;
      const legalResult = await nativeAdapter().getLegalActions();
      act(() => {
        useGameStore.getState().commitEngineSnapshot({
          seq: nextSnapshotSeq(),
          state: { ...installed, priority_passing_modes: { 1: mode }, priority_passing_returns: {} },
          legalResult,
        }, {});
      });
    }

    /** The player changes the mode and changes it back: the value is unchanged. */
    const pickAndRevert = () => {
      const { setPriorityPassingMode } = usePreferencesStore.getState();
      setPriorityPassingMode("SkipLowUseWindows");
      setPriorityPassingMode("Standard");
    };

    it("adopts the board's saved return mode for the seat", async () => {
      const view = renderPreferenceHooks();
      await reattachedTo(AUTO_PASS_OVER_FULL_CONTROL);
      // Reach: the installed game is the reattached match's, on its saved Auto-pass.
      expect(useGameStore.getState().gameId).toBe("draft-match-m1");
      expect(useGameStore.getState().gameState?.priority_passing_modes?.[1]).toBe("AutoPass");
      await vi.waitFor(() => expect(view.result.current).toBe("AutoPass"));
      expect(usePreferencesStore.getState().priorityPassingMode).toBe("FullControl");
    });

    it("sends the saved return mode, not the profile's, once the Auto-pass ends", async () => {
      const view = renderPreferenceHooks();
      await reattachedTo(AUTO_PASS_OVER_FULL_CONTROL);
      // Reach: the sync ran for the reattached board, and wrote no mode over its live Auto-pass.
      await vi.waitFor(() => expect(preferenceSends()).toContain("SetPhaseStops"));
      expect(modeSends()).toEqual([]);

      await autoPassEnds("FullControl");
      await vi.waitFor(() => expect(modeSends()).toEqual(["FullControl"]));
      expect(view.result.current).toBe("FullControl");
    });

    it("keeps a mode picked again while the reattach installs its board", async () => {
      const view = renderPreferenceHooks();
      let pickedDuringLoad = 0;
      await reattachedTo(AUTO_PASS_OVER_FULL_CONTROL, {
        window: "install",
        run: () => {
          pickAndRevert();
          pickedDuringLoad += 1;
        },
      });
      // Reach: the pick was made once, during the install, and the board holds the saved Auto-pass.
      expect(pickedDuringLoad).toBe(1);
      expect(useGameStore.getState().gameState?.priority_passing_modes?.[1]).toBe("AutoPass");
      await vi.waitFor(() => expect(view.result.current).toBe("AutoPass"));
      expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");

      await autoPassEnds("FullControl");
      await vi.waitFor(() => expect(modeSends()).toEqual(["Standard"]));
    });

    it.each([
      ["right after the resume is called", "resumeCalled"],
      ["while the reattach's socket answers", "socketAnswer"],
    ] as const)("keeps a mode picked again %s", async (_title, window) => {
      const view = renderPreferenceHooks();
      let picked = 0;
      await reattachedTo(AUTO_PASS_OVER_FULL_CONTROL, {
        window,
        run: () => {
          pickAndRevert();
          picked += 1;
        },
      });
      // Reach: the pick was made once, the seat is published for the reattached
      // match, and its board holds the saved Auto-pass.
      expect(picked).toBe(1);
      expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1");
      expect(useGameStore.getState().gameState?.priority_passing_modes?.[1]).toBe("AutoPass");
      await vi.waitFor(() => expect(view.result.current).toBe("AutoPass"));
      expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");

      await autoPassEnds("FullControl");
      await vi.waitFor(() => expect(modeSends()).toEqual(["Standard"]));
    });

    it.each([
      ["a reattached board with no Auto-pass", () => reattachedTo({ priority_passing_modes: { 1: "FullControl" } })],
      ["a new match's first board", async () => {
        const ws = await createdSeat();
        push(ws, legacyView({ status: "MatchInProgress", current_round: 1 }));
        matchStart(ws, "m1", FULL_KEY_M1);
        gameStarted(ws, FULL_KEY_M1, "m1");
        await vi.waitFor(() => expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1"));
      }],
    ] as const)("keeps the preference on %s", async (_title, install) => {
      renderPreferenceHooks();
      await install();
      // Reach: the installed game is match m1's, and its board holds no Auto-pass for the seat.
      expect(useGameStore.getState().gameId).toBe("draft-match-m1");
      expect(useGameStore.getState().gameState?.priority_passing_modes?.[1]).not.toBe("AutoPass");
      expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
      await vi.waitFor(() => expect(modeSends()).toEqual(["Standard"]));
    });
  });
});

describe("a view pushed during an in-flight native pick", () => {
  async function pickRefusedAfterPush(pushed: DraftPlayerView): Promise<MockWebSocket> {
    const ws = await fifoSeatAtG3();
    store().selectCard("a");
    const picking = store().submitPick("a");
    // Guard: the Select frame was written.
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["Select"]));
    push(ws, pushed);
    // Guard: the push reached the adapter while the store skipped it.
    expect(nativeAdapter().currentDraftView).toEqual(pushed);
    expect(revisionOf(store().view)).toBe(2);
    refused(ws, "stale prompt");
    await expect(picking).resolves.toEqual({ status: "rejected", reason: "adapter" });
    return ws;
  }

  it("installs a clock expiry's next head as its event would have, after the refusal", async () => {
    const before = { generation: 0 };
    const unsubscribe = useMultiplayerDraftStore.subscribe((state, previous) => {
      if (previous.selectedCard === null && state.selectedCard === "a") before.generation = state.interactionGeneration;
    });
    await pickRefusedAfterPush(fifoView({ revision: 3, prompt: prompt(4), pool: [card("cheap", 1), card("costly", 5)] }));
    unsubscribe();

    expect(revisionOf(store().view)).toBe(3);
    expect(store().view).toBe(nativeAdapter().currentDraftView);
    expect(before.generation).toBeGreaterThan(0);
    expect(store().interactionGeneration).toBeGreaterThan(before.generation);
    expect(store().interactionGenerationCause).toBe("engine-prompt");
    expect(store().selectedCard).toBeNull();
    const placements = store().workspaceState!.placements;
    expect(placements.costly.column).toBeGreaterThan(placements.cheap.column);
  });

  it("takes the final head's phase: deckbuilding", async () => {
    await pickRefusedAfterPush(fifoView({
      revision: 3, status: "Deckbuilding", prompt: null, pack: null, pool: [card("cheap", 1), card("costly", 5)],
    }));
    expect(store().phase).toBe("deckbuilding");
  });

  it("takes the final head's phase: review", async () => {
    await pickRefusedAfterPush(fifoView({
      revision: 3, status: "Review", prompt: null, pack: null, pool: [card("cheap", 1), card("costly", 5)],
      reviewClock: { target: { type: "Review", next_round: 2 }, state: { type: "Running", deadline_ms: Date.now() + 60000 } },
    }));
    expect(store().phase).toBe("review");
  });

  it("publishes a pause pushed before the selection's refusal", async () => {
    await pickRefusedAfterPush(fifoView({
      revision: 3, status: "Paused", prompt: prompt(3), pool: [card("cheap", 1)],
      paused: { phase: "Drafting", reason: "PausedByHost" },
    }));
    expect(store().paused).toBe(true);
    expect(store().pauseReason).toBe("PausedByHost");
  });

  it("installs a legacy auto-pick pushed during an in-flight Pick, with its clock", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ current_pack: [card("a"), card("costly", 5)], required_pick_count: 1, pool: [card("cheap", 1)] }));
    const picking = store().submitPick("a");
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["Pick"]));
    const pushed = legacyView({
      pick_number: 1, current_pack: [card("b")], required_pick_count: 1,
      pool: [card("cheap", 1), card("costly", 5)], timer_remaining_ms: 45000,
    });
    push(ws, pushed);
    expect(nativeAdapter().currentDraftView).toEqual(pushed);
    refused(ws, "the timer already picked");
    await expect(picking).resolves.toEqual({ status: "rejected", reason: "adapter" });
    expect(store().view).toEqual(pushed);
    expect(store().timerRemainingMs).toBe(45000);
    const placements = store().workspaceState!.placements;
    expect(placements.costly.column).toBeGreaterThan(placements.cheap.column);
  });
});

describe("a reload's native resume", () => {
  // Core's own views of one session, seat 2: Q holds the seat's prompt
  // (revision 2); W is the later review (revision 5, no prompt).
  const contract = JSON.parse(readFileSync(resolve(
    dirname(fileURLToPath(import.meta.url)),
    "../../../../fixtures/draft-contract/fifo_legacy_admission.json",
  ), "utf8")) as { queued_view: DraftPlayerView; review_view: DraftPlayerView };
  const Q = contract.queued_view;
  const W = contract.review_view;
  const Q_PROMPT = (Q as DraftPlayerView & { fifo: FifoPlayerView }).fifo.prompt_id!;
  const RELOADED_SEAT = { endpoint: ENDPOINT, draftCode: "NAT001", seatIndex: 2, playerToken: "tok-seat-2" };

  /** The stored seat, and a selection on Q's prompt saved under generation 3 and never sent. */
  async function reloadedTab(): Promise<number> {
    const pointer = await saveNativeDraftCapability({
      capabilityId: "cap-reloaded", endpoint: ENDPOINT, draftCode: "NAT001",
      playerToken: "tok-seat-2", seatIndex: 2, participant: "guest",
    });
    await publishActiveNativeDraft(pointer);
    const requestId = 4;
    const action = {
      type: "Select",
      data: {
        seat: 2, prompt_id: Q_PROMPT, picked_card_instance_ids: ["s2-r0-a"],
        burned_card_instance_ids: [], effect_card_instance_ids: [],
      },
    };
    await expect(savePendingNativeDraftCommand({
      ...RELOADED_SEAT, generation: 3, requestId,
      frame: JSON.stringify({
        type: "DraftAction", data: { draft_code: "NAT001", action, request_id: requestId, stream_generation: 3 },
      }),
    })).resolves.toBe("saved");
    return requestId;
  }

  it.each([
    ["not committed", Q, { type: "NotCommitted" }, 2],
    ["committed, in the production order", W, { type: "Committed", data: { prompt_id: Q_PROMPT, view: Q } }, 5],
    // Labelled: the order in which a reattach's view is read before its grant.
    ["committed, the reattach's view read first", Q, { type: "Committed", data: { prompt_id: Q_PROMPT, view: W } }, 5],
  ] as const)("a reload asks about the command it never sent: %s", async (_label, view, outcome, revision) => {
    const requestId = await reloadedTab();
    const resuming = store().resumeNativeDraft();
    const ws = await openSocket("ReconnectDraft");
    expect(frames(ws).filter(({ type }) => type === "ReconnectDraft").map(({ data }) => data?.pending_command))
      .toEqual([{ stream_generation: 3, request_id: requestId }]);
    accept(ws, "ReconnectDraft", {
      type: "Reconnected", data: { view, stream_generation: 4, pending_command: outcome },
    });
    await expect(resuming).resolves.toEqual({ status: "resumed" });
    expect(revisionOf(store().view)).toBe(revision);
    await vi.waitFor(async () => expect(await loadPendingNativeDraftCommand(RELOADED_SEAT)).toEqual({ type: "absent" }));
  });

  it.each([
    ["not committed", Q, { type: "NotCommitted" }, 2],
    ["receipt expired", Q, { type: "ReceiptExpired" }, 2],
    ["committed", W, { type: "Committed", data: { prompt_id: Q_PROMPT, view: Q } }, 5],
  ] as const)("a reload four hours after the save still asks about the command: %s", async (_label, view, outcome, revision) => {
    const requestId = await reloadedTab();
    // Only the wall clock moves, so the store's own IndexedDB keeps running.
    vi.useFakeTimers({ toFake: ["Date"] });
    vi.setSystemTime(Date.now() + 4 * 60 * 60 * 1000 + 60 * 1000);
    // Reach: the seat's pointer reads as lapsed, which a reload still resumes.
    expect(inspectActiveNativeDraft().type).toBe("lapsed");
    const resuming = store().resumeNativeDraft();
    const ws = await openSocket("ReconnectDraft");
    expect(frames(ws).filter(({ type }) => type === "ReconnectDraft").map(({ data }) => data?.pending_command))
      .toEqual([{ stream_generation: 3, request_id: requestId }]);
    accept(ws, "ReconnectDraft", {
      type: "Reconnected", data: { view, stream_generation: 4, pending_command: outcome },
    });
    await expect(resuming).resolves.toEqual({ status: "resumed" });
    expect(revisionOf(store().view)).toBe(revision);
    await vi.waitFor(async () => expect(await loadPendingNativeDraftCommand(RELOADED_SEAT)).toEqual({ type: "absent" }));
  });
});

describe("the native host's controls", () => {
  /** A seat spelled as core publishes it: an open seat is unnamed and disconnected. */
  function seat(seatIndex: number, displayName: string, overrides: Partial<SeatPublicView> = {}): SeatPublicView {
    return {
      seat_index: seatIndex,
      display_name: displayName,
      is_bot: false,
      connected: displayName !== "",
      has_submitted_deck: false,
      pick_status: "NotDrafting",
      active_pack_count: 0,
      drafted_card_count: 0,
      face_up_draft_cards: [],
      ...overrides,
    };
  }

  function lobby(seats: SeatPublicView[]): DraftPlayerView {
    return legacyView({ status: "Lobby", seats });
  }

  /** A server-core constant's text, read from the Rust source. */
  function serverReason(name: string): string {
    const source = readFileSync(resolve(repoRoot(), "crates/server-core/src/draft_session.rs"), "utf8");
    const match = new RegExp(`pub const ${name}: &str =\\s*"([^"]*)";`).exec(source);
    if (!match) throw new Error(`${name} was not found in draft_session.rs`);
    return match[1]!;
  }

  /** Lets a settled command's continuation run. */
  async function settle(): Promise<void> {
    await new Promise((done) => setTimeout(done, 0));
  }

  const FILLED = [seat(0, "Host"), seat(1, "Alice"), seat(2, "Bob"), seat(3, "Seat 4", { is_bot: true })];
  const WITH_OPEN = [seat(0, "Host"), seat(1, "Alice"), seat(2, ""), seat(3, "Seat 4", { is_bot: true })];

  it("routes the native host's controls through its adapter", async () => {
    const ws = await createdSeat();
    // The host's own FIFO view (seat 0 holds no prompt here).
    const hostView = (revision: number) => fifoView({ revision, status: "Lobby", prompt: null, pack: null });
    push(ws, hostView(2));
    expect(store().view?.flow).toBe("FifoAsync");

    const commands: [() => void, unknown][] = [
      [() => store().replaceSeatWithBot(1), { type: "ReplaceSeatWithBot", data: { seat: 1 } }],
      [() => store().advanceRound(), { type: "AdvanceRound" }],
      [() => store().overrideMatchResult("m1", 2), { type: "ReportMatchResult", data: { match_id: "m1", winner_seat: 2 } }],
      [() => store().requestPause(), { type: "Control", data: { control: { type: "Pause", reason: "PausedByHost" } } }],
      [() => store().requestResume(), { type: "Control", data: { control: { type: "Resume" } } }],
    ];
    for (const [index, [act, action]] of commands.entries()) {
      act();
      await vi.waitFor(() => expect(draftActions(ws)).toHaveLength(index + 1));
      expect(draftActions(ws)[index]?.action).toEqual(action);
      applied(ws, hostView(3 + index));
      await settle();
    }
    expect(store().error).toBeNull();

    // Kick is never sent on the native route; the Replace frame above is its reach.
    await vi.waitFor(() => expectNothingSaved(HOST_SEAT));
    store().kickPlayer(1);
    await settle();
    await expectNothingSaved(HOST_SEAT);
    expect(actionTypes(ws)).toHaveLength(commands.length);
  });

  it("pauses only a FIFO view", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ status: "Drafting", current_pack: [card("a")], required_pick_count: 1 }));
    // Reach: the legacy view is the store's.
    expect(store().view?.flow).toBeUndefined();
    expect(store().phase).toBe("drafting");
    store().requestPause();
    store().requestResume();
    await expectNothingSaved(HOST_SEAT);
    expect(actionTypes(ws)).toEqual([]);
    // The same host's other control is sent.
    store().replaceSeatWithBot(1);
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["ReplaceSeatWithBot"]));
  });

  it("sends none of the host's controls for a native guest", async () => {
    const ws = await joinedSeat();
    push(ws, fifoView({ revision: 2, prompt: prompt(3) }));
    store().replaceSeatWithBot(1);
    store().advanceRound();
    store().overrideMatchResult("m1", 2);
    store().requestPause();
    store().requestResume();
    await expectNothingSaved(GUEST_SEAT);
    expect(actionTypes(ws)).toEqual([]);
    // Reach: the same seat's own selection is sent.
    void store().submitPick("a");
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["Select"]));
  });

  it("records a start refused for an unfilled seat as the seat count", async () => {
    const reason = serverReason("START_NEEDS_EVERY_SEAT_FILLED");

    // A published open seat: the refusal reads as the seat count.
    const ws = await createdSeat();
    push(ws, lobby(WITH_OPEN), readingsOf([0, 1, 3], "WaitsForSeats", [1, 2]));
    const starting = store().startDraft();
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["StartDraft"]));
    refused(ws, reason);
    await starting;
    expect(store().error).toBe(DRAFT_START_SEATS_UNFILLED);

    // Every published seat filled: the refusal's own message.
    push(ws, lobby(FILLED), readingsOf([0, 1, 2, 3], "Admitted", [1, 2]));
    const filled = store().startDraft();
    await vi.waitFor(() => expect(draftActions(ws)).toHaveLength(2));
    refused(ws, reason);
    await filled;
    expect(store().error).toBe(reason);

    // The server's order: the departure is published, then the start refused.
    const departing = store().startDraft();
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["StartDraft", "StartDraft", "StartDraft"]));
    push(
      ws,
      lobby([seat(0, "Host"), seat(1, "Alice"), seat(2, "Bob", { connected: false }), seat(3, "Seat 4", { is_bot: true })]),
      readingsOf([0, 1, 3], "WaitsForSeats", [1, 2]),
    );
    refused(ws, reason);
    await departing;
    expect(store().error).toBe(DRAFT_START_SEATS_UNFILLED);
  });

  it("keeps a start that could not be sent as its own error", async () => {
    const ws = await createdSeat();
    push(ws, lobby(WITH_OPEN));
    ws.readyState = MockWebSocket.CLOSED;
    await store().startDraft();
    expect(store().error).toBe("Failed to send draft action");
  });

  it("records a replacement refused while its seat's game runs", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ status: "MatchInProgress", current_round: 1, seats: FILLED }));
    store().replaceSeatWithBot(1);
    // Reach: the frame was written.
    await vi.waitFor(() => expect(draftActions(ws)[0]?.action).toEqual({ type: "ReplaceSeatWithBot", data: { seat: 1 } }));
    refused(ws, serverReason("REPLACE_WAITS_FOR_THE_SEATS_GAME"));
    await settle();
    expect(store().error).toBe("Waiting for match results...");
  });

  it("records a refused host control and keeps the displayed view", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ status: "MatchInProgress", current_round: 1, seats: FILLED }));
    const before = store().view;
    store().advanceRound();
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["AdvanceRound"]));
    refused(ws, "the round is not complete");
    await settle();
    expect(store().error).toBe("the round is not complete");
    expect(store().view).toBe(before);
  });

  it("writes nothing once the route ends while a host control is pending", async () => {
    const route = new AbortController();
    const ws = await createdSeat(route.signal);
    push(ws, legacyView({ status: "MatchInProgress", current_round: 1, seats: FILLED }));
    store().advanceRound();
    // Reach: the AdvanceRound frame was written.
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["AdvanceRound"]));
    route.abort();
    const afterAbort = { ...store() };
    await settle();
    expect(store().error).toBeNull();
    expect({ ...store() }).toEqual(afterAbort);
  });

  it("keeps a newer view over a host command's own result", async () => {
    const ws = await createdSeat();
    push(ws, fifoView({ revision: 3, status: "Lobby", prompt: null, pack: null }));
    store().replaceSeatWithBot(1);
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["ReplaceSeatWithBot"]));
    push(ws, fifoView({ revision: 5, status: "Lobby", prompt: null, pack: null }));
    expect(revisionOf(store().view)).toBe(5);
    applied(ws, fifoView({ revision: 4, status: "Lobby", prompt: null, pack: null }));
    await settle();
    expect(revisionOf(store().view)).toBe(5);
    expect(store().view).toBe(nativeAdapter().currentDraftView);
  });

  it("refuses a host control while the host's own pick is pending", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ current_pack: [card("a"), card("b")], required_pick_count: 1 }));
    const picking = store().submitPick("a");
    // Reach: the pick's frame.
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["Pick"]));
    const pick = await loadPendingNativeDraftCommand(HOST_SEAT);
    store().replaceSeatWithBot(1);
    await settle();
    // The seat's saved command is still the pick's: no replacement was saved behind it.
    await expect(loadPendingNativeDraftCommand(HOST_SEAT)).resolves.toEqual(pick);
    expect(pick).toMatchObject({ type: "present", record: { frame: actionTexts(ws)[0] } });
    expect(actionTypes(ws)).toEqual(["Pick"]);
    expect(store().error).toBe("Another draft action is still in flight; ReplaceSeatWithBot was not sent");
    applied(ws, legacyView({ pick_number: 1, pool: [card("a")] }));
    await expect(picking).resolves.toEqual({ status: "acknowledged" });
  });

  it("records the displaced tab's refusal", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ status: "MatchInProgress", current_round: 1, seats: FILLED }));
    const before = store().view;
    store().replaceSeatWithBot(2);
    // Reach: the frame was written before the refusal.
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["ReplaceSeatWithBot"]));
    refused(ws, "This socket's draft session identity is no longer current");
    await settle();
    // The refusal cleared the saved command, and nothing was saved to send again.
    await vi.waitFor(() => expectNothingSaved(HOST_SEAT));
    expect(actionTypes(ws)).toEqual(["ReplaceSeatWithBot"]);
    expect(store().error).toBe("This socket's draft session identity is no longer current");
    expect(store().view).toBe(before);
  });
});

describe("the readings the server publishes beside a native view", () => {
  /** Lets a settled command's continuation run. */
  async function settle(): Promise<void> {
    await new Promise((done) => setTimeout(done, 0));
  }

  const hostPrompt = (generation: number): FifoPromptId => ({ session_id: SESSION, seat: 0, generation });

  it("keeps the readings of the view it installs, on every native path", async () => {
    const READ_A = readingsOf([0], "WaitsForSeats", [1]);
    const READ_B = readingsOf([0, 1], "Admitted", []);
    const READ_C = readingsOf([0, 1], "Admitted", [1]);
    const READ_D = readingsOf([0, 1], "PastLobby", []);
    const ws = await createdSeat();
    const lobbyAt = (revision: number) => fifoView({ revision, status: "Lobby", prompt: null, pack: null });

    // An event's view.
    push(ws, lobbyAt(2), READ_A);
    expect(store().nativeReadings).toEqual(READ_A);
    expect(store().view).toBe(nativeAdapter().currentDraftView);

    // A host command's settle.
    store().replaceSeatWithBot(1);
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["ReplaceSeatWithBot"]));
    applied(ws, lobbyAt(3), null, READ_B);
    await settle();
    expect(store().nativeReadings).toEqual(READ_B);
    expect(store().view).toBe(nativeAdapter().currentDraftView);

    // An equal revision's newer readings.
    push(ws, lobbyAt(3), READ_C);
    expect(store().nativeReadings).toEqual(READ_C);
    expect(store().view).toBe(nativeAdapter().currentDraftView);

    // A pick's acknowledgement.
    push(ws, fifoView({ revision: 4, prompt: hostPrompt(3) }), READ_C);
    const picking = store().submitPick("a");
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["ReplaceSeatWithBot", "Select"]));
    applied(ws, fifoView({ revision: 5, prompt: hostPrompt(4), pool: [card("a")] }), hostPrompt(3), READ_D);
    await expect(picking).resolves.toEqual({ status: "acknowledged" });
    expect(store().nativeReadings).toEqual(READ_D);
    expect(store().view).toBe(nativeAdapter().currentDraftView);
  });

  it("holds none for a view without readings, and none once its owner leaves", async () => {
    const READ_A = readingsOf([0], "WaitsForSeats", [1]);
    const ws = await createdSeat();
    const lobby = legacyView({ status: "Lobby" });
    push(ws, lobby, READ_A);
    expect(store().nativeReadings).toEqual(READ_A);
    push(ws, lobby);
    expect(store().nativeReadings).toBeNull();
    push(ws, lobby, READ_A);
    expect(store().nativeReadings).toEqual(READ_A);

    await store().leave(true);
    // Reach: the leave reset the store.
    expect(store().transport).toBeNull();
    expect(store().nativeReadings).toBeNull();
  });

  it("reads a refused start from the published readiness, not from the seats", async () => {
    const reason = "refused by core";
    const seat = (index: number, name: string, connected = name !== "") => ({
      seat_index: index, display_name: name, is_bot: false, connected, has_submitted_deck: false,
      pick_status: "NotDrafting" as const, active_pack_count: 0, drafted_card_count: 0, face_up_draft_cards: [],
    });
    const ws = await createdSeat();

    // Every seat reads filled, but the server says the pod waits for seats.
    push(ws, legacyView({ status: "Lobby", seats: [seat(0, "Host"), seat(1, "Alice")] }), readingsOf([0], "WaitsForSeats"));
    const waiting = store().startDraft();
    await vi.waitFor(() => expect(draftActions(ws)).toHaveLength(1));
    refused(ws, reason);
    await waiting;
    expect(store().error).toBe(DRAFT_START_SEATS_UNFILLED);

    // A seat reads open, but the server admitted the start it then refused.
    push(ws, legacyView({ status: "Lobby", seats: [seat(0, "Host"), seat(1, "")] }), readingsOf([0, 1], "Admitted"));
    const admitted = store().startDraft();
    await vi.waitFor(() => expect(draftActions(ws)).toHaveLength(2));
    refused(ws, reason);
    await admitted;
    expect(store().error).toBe(reason);
    // Reach: both StartDraft frames were written.
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["StartDraft", "StartDraft"]));
  });

  it("drops its readings when the attachment ends or its view is refused, and keeps the view", async () => {
    const READ_A = readingsOf([0, 1], "PastLobby", [1]);
    const READ_B = readingsOf([0, 1], "PastLobby", [1, 2]);
    const ws = await createdSeat();
    push(ws, legacyView({ current_pack: [card("a")], required_pick_count: 1 }), READ_A);
    expect(store().nativeReadings).toEqual(READ_A);

    // A FIFO view whose prompt names another seat: the classifier refuses it.
    push(ws, fifoView({ revision: 2 }), READ_B);
    expect(store().phase).toBe("error");
    expect(store().view).not.toBeNull();
    expect(store().nativeReadings).toBeNull();

    // The attachment is live: a later compatible view installs with its readings.
    push(ws, legacyView({ pick_number: 1, current_pack: [card("b")], required_pick_count: 1 }), READ_B);
    expect(store().phase).toBe("drafting");
    expect(store().nativeReadings).toEqual(READ_B);

    ws.onclose?.();
    expect(store().phase).toBe("error");
    expect(store().view).not.toBeNull();
    expect(store().nativeReadings).toBeNull();
  });

  it("keeps a FIFO seat on the connection-lost screen when a selection the close rejected settles", async () => {
    const ws = await fifoSeatAtG3();
    store().selectCard("a");
    const picking = store().submitPick("a");
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["Select"]));
    push(ws, fifoView({ revision: 3, prompt: prompt(4), pool: [card("cheap", 1)] }), readingsOf([0, 1, 2, 3], "PastLobby"));
    // Reach: the token held the frame back from the store.
    expect(nativeAdapter().currentDraftView).not.toBe(store().view);
    ws.onclose?.();
    expect(store().phase).toBe("error");
    // Reach: the close rejected the selection, so its settle ran.
    await expect(picking).resolves.toEqual({ status: "rejected", reason: "adapter" });
    expect(store().phase).toBe("error");
    expect(store().view).not.toBe(nativeAdapter().currentDraftView);
    expect(revisionOf(store().view)).toBe(2);
    expect(store().nativeReadings).toBeNull();
  });

  it("keeps a legacy seat on the connection-lost screen when a pick the close rejected settles", async () => {
    const READ_A = readingsOf([0, 1], "PastLobby", [1]);
    const ws = await createdSeat();
    push(ws, legacyView({ current_pack: [card("a"), card("b")], required_pick_count: 1 }), READ_A);
    const picking = store().submitPick("a");
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["Pick"]));
    push(ws, legacyView({ pick_number: 1, current_pack: [card("b")], required_pick_count: 1 }), READ_A);
    // Reach: the token held the frame back from the store.
    expect(nativeAdapter().currentDraftView).not.toBe(store().view);
    ws.onclose?.();
    expect(store().phase).toBe("error");
    await expect(picking).resolves.toEqual({ status: "rejected", reason: "adapter" });
    expect(store().phase).toBe("error");
    expect(store().view).not.toBe(nativeAdapter().currentDraftView);
    expect(store().view?.pick_number).toBe(0);
    expect(store().nativeReadings).toBeNull();
  });

  it("revives no readings when the workspace is edited after the close", async () => {
    const READ_A = readingsOf([0, 1], "PastLobby", [1]);
    const ws = await createdSeat();
    push(ws, legacyView({ current_pack: [card("a"), card("b")], required_pick_count: 1, pool: [card("cheap", 1)] }), READ_A);
    expect(store().nativeReadings).toEqual(READ_A);
    ws.onclose?.();
    const held = store().workspaceState!;
    store().setWorkspaceState({ ...held });
    // Reach: the edit installed a new workspace.
    expect(store().workspaceState).not.toBe(held);
    expect(store().phase).toBe("error");
    expect(store().nativeReadings).toBeNull();
  });
});

// The answer and the close in one task, before the command's continuation
// runs: the order a compressed answer and a close held during its inflate arrive in.
describe("an accepted answer that arrives with its socket's close", () => {
  it("keeps a legacy host on the connection-lost screen after its accepted pick, and a resume reattaches", async () => {
    const READ_A = readingsOf([0, 1], "PastLobby", [1]);
    const ws = await createdSeat();
    push(ws, legacyView({ current_pack: [card("a"), card("b")], required_pick_count: 1 }), READ_A);
    const picking = store().submitPick("a");
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["Pick"]));
    const answered = legacyView({ pick_number: 1, current_pack: [card("b")], required_pick_count: 1, pool: [card("a")] });
    applied(ws, answered, null, READ_A);
    ws.onclose?.();
    expect(store().phase).toBe("error");
    // Reach: the accepted answer settled the pick.
    await expect(picking).resolves.toEqual({ status: "acknowledged" });
    expect(store().phase).toBe("error");
    expect(isMultiplayerDraftPodLive(store())).toBe(false);
    expect(store().view?.pick_number).toBe(0);
    expect(store().nativeReadings).toBeNull();
    expect(store().pickInteractionLocked).toBe(false);
    await resumeReattaches(answered, READ_A);
    expect(store().phase).toBe("drafting");
    expect(store().view?.pick_number).toBe(1);
    expect(store().nativeReadings).toEqual(READ_A);
  });

  it("keeps a FIFO guest on the connection-lost screen after its accepted selection, and a resume reattaches", async () => {
    const READ = readingsOf([0, 1, 2, 3], "PastLobby");
    const ws = await fifoSeatAtG3();
    store().selectCard("a");
    const picking = store().submitPick("a");
    await vi.waitFor(() => expect(actionTypes(ws)).toEqual(["Select"]));
    const answered = fifoView({ revision: 3, prompt: prompt(4), pool: [card("cheap", 1), card("a")] });
    applied(ws, answered, prompt(3), READ);
    ws.onclose?.();
    expect(store().phase).toBe("error");
    // Reach: the accepted answer settled the selection.
    await expect(picking).resolves.toEqual({ status: "acknowledged" });
    expect(store().phase).toBe("error");
    expect(isMultiplayerDraftPodLive(store())).toBe(false);
    expect(revisionOf(store().view)).toBe(2);
    expect(store().nativeReadings).toBeNull();
    expect(store().pickInteractionLocked).toBe(false);
    await resumeReattaches(answered, READ);
    expect(store().phase).toBe("drafting");
    expect(revisionOf(store().view)).toBe(3);
    expect(store().nativeReadings).toEqual(READ);
  });

  it("keeps a joining guest on the connection-lost screen after its accepted join, and a resume reattaches", async () => {
    const READ = readingsOf([0, 3], "WaitsForSeats");
    const lobby = fifoView({ revision: 1, status: "Lobby", prompt: null, pack: null });
    MockWebSocket.last = null;
    const opening = store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Cara" });
    const ws = await openSocket("JoinDraftWithPassword");
    accept(ws, "JoinDraftWithPassword", {
      type: "Joined",
      data: { draft_code: "NAT001", player_token: "tok-seat-3", seat_index: SEAT, view: lobby, readings: READ },
    });
    ws.onclose?.();
    expect(store().phase).toBe("error");
    // Reach: the accepted answer settled the join, and its seat was saved.
    await expect(opening).resolves.toEqual({ status: "opened" });
    expect(store().phase).toBe("error");
    expect(isMultiplayerDraftPodLive(store())).toBe(false);
    expect(store().view).toBeNull();
    expect(store().nativeReadings).toBeNull();
    await resumeReattaches(lobby, READ);
    expect(store().phase).toBe("lobby");
    expect(revisionOf(store().view)).toBe(1);
    expect(store().nativeReadings).toEqual(READ);
  });
});

describe("a granted seat's actions on the store's route", () => {
  /** The one draft action written on `ws`, its stream generation, and the seat's saved record of it. */
  async function writtenAndSaved(ws: MockWebSocket, seat: typeof HOST_SEAT) {
    await vi.waitFor(() => expect(actionTexts(ws)).toHaveLength(1));
    const text = actionTexts(ws)[0]!;
    const loaded = await loadPendingNativeDraftCommand(seat);
    const record = loaded.type === "present" ? loaded.record : null;
    return { text, frame: JSON.parse(text) as Frame, record };
  }

  it("saves a created seat's StartDraft under its grant before it writes it", async () => {
    const ws = await createdSeat();
    const starting = store().startDraft();
    const { text, frame, record } = await writtenAndSaved(ws, HOST_SEAT);
    expect(frame.data?.action).toEqual({ type: "StartDraft" });
    expect(frame.data?.stream_generation).toBe(1);
    expect(record?.frame).toBe(text);
    expect(record?.generation).toBe(1);
    applied(ws, legacyView({ status: "Drafting", current_pack: [card("a")], required_pick_count: 1 }));
    await starting;
    expect(store().phase).toBe("drafting");
    expect(store().view).toBe(nativeAdapter().currentDraftView);
  });

  it("saves a joined FIFO seat's selection under its grant before it writes it", async () => {
    const ws = await fifoSeatAtG3();
    const picking = store().submitPick("a");
    const { text, frame, record } = await writtenAndSaved(ws, GUEST_SEAT);
    expect(frame.data?.action?.type).toBe("Select");
    expect(frame.data?.stream_generation).toBe(1);
    expect(record?.frame).toBe(text);
    expect(record?.generation).toBe(1);
    applied(ws, fifoView({ revision: 3, prompt: prompt(4), pool: [card("cheap", 1), card("a")] }), prompt(3));
    await expect(picking).resolves.toEqual({ status: "acknowledged" });
  });

  it("saves a resumed seat's selection under the reconnect's grant, not the join's", async () => {
    const lost = await fifoSeatAtG3();
    lost.onclose?.();
    expect(store().phase).toBe("error");
    await resumeReattaches(fifoView({ revision: 3, prompt: prompt(3), pool: [card("cheap", 1)] }));
    const ws = MockWebSocket.last!;
    // Reach: the resumed seat drafts on its own new socket.
    expect(ws).not.toBe(lost);
    expect(store().phase).toBe("drafting");
    const picking = store().submitPick("a");
    const { text, frame, record } = await writtenAndSaved(ws, GUEST_SEAT);
    expect(frame.data?.action?.type).toBe("Select");
    expect(frame.data?.stream_generation).toBe(2);
    expect(record?.frame).toBe(text);
    expect(record?.generation).toBe(2);
    applied(ws, fifoView({ revision: 4, prompt: prompt(4), pool: [card("cheap", 1), card("a")] }), prompt(3));
    await expect(picking).resolves.toEqual({ status: "acknowledged" });
  });

  it("saves a legacy pick step under its grant before it writes it", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ kind: "CommanderDraft", current_pack: [card("c"), card("d"), card("e")], required_pick_count: 2 }));
    const step = store().submitPickStep(["c", "d"]);
    const { text, frame, record } = await writtenAndSaved(ws, HOST_SEAT);
    expect(frame.data?.action).toEqual({ type: "Pick", data: { seat: 0, card_instance_ids: ["c", "d"] } });
    expect(frame.data?.stream_generation).toBe(1);
    expect(record?.frame).toBe(text);
    expect(record?.generation).toBe(1);
    applied(ws, legacyView({ kind: "CommanderDraft", pick_number: 1, pool: [card("c"), card("d")] }));
    await expect(step).resolves.toEqual({ status: "acknowledged" });
  });

  it("shows a resumed seat the refusal of its match attachment and drafts under the reconnect's grant", async () => {
    const REFUSAL = "Reconnect grace period expired";
    const lost = await fifoSeatAtG3();
    lost.onclose?.();
    await resumeReattaches(fifoView({ revision: 3, prompt: prompt(3), pool: [card("cheap", 1)] }));
    const ws = MockWebSocket.last!;
    // Reach: the resume settled before the refusal arrived.
    expect(store().phase).toBe("drafting");
    expect(store().error).toBeNull();
    receive(ws, "RequestRejected", { reason: REFUSAL });
    expect(store().error).toBe(REFUSAL);
    void store().submitPick("a");
    await vi.waitFor(() => expect(draftActions(ws)).toHaveLength(1));
    expect(draftActions(ws)[0]?.stream_generation).toBe(2);
  });
});
