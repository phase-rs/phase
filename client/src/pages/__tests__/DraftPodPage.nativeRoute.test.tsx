import "fake-indexeddb/auto";
import { act, cleanup, configure, fireEvent, getConfig, render, screen, waitFor, within } from "@testing-library/react";
import { MotionGlobalConfig } from "framer-motion";
import { clear as idbClear, createStore } from "idb-keyval";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import type { ReactNode } from "react";
import { MemoryRouter, Route, Routes, useLocation, useNavigate } from "react-router";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";

/*
 * The pod page on a server-hosted seat: the real `DraftPodPage`, the real
 * lifecycle and pod stores, storage on fake-indexeddb, and the real
 * `ServerDraftAdapter` over a scripted socket (the module boundary only records
 * each instance). The doubles, each stated here:
 * - the shared engine answers no codec session, and deck art decoration finds
 *   no printings;
 * - `fetch` never settles, so card images stay on their name placeholder;
 * - the page chrome: `ScreenChrome` renders only its Back control, when the
 *   page gives it one, `MenuShell` its children, `HostControls` nothing.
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
  subscribeSharedCardDbReady: () => () => {},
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

vi.mock("../../components/chrome/ScreenChrome", () => ({
  ScreenChrome: ({ onBack }: { onBack?: () => void }) => (onBack ? <button onClick={onBack}>Back</button> : null),
}));
vi.mock("../../components/menu/MenuShell", () => ({
  MenuShell: ({ children }: { children: ReactNode }) => <>{children}</>,
}));
vi.mock("../../components/draft/HostControls", () => {
  const empty: readonly [] = [];
  return { HostControls: () => null, useHostDraftTopActions: () => empty };
});

class MockWebSocket extends EventTarget {
  static OPEN = 1;
  static CLOSED = 3;
  static last: MockWebSocket | null = null;
  /** Every socket opened since the row began, in order: draft sockets and terminal-only ones. */
  static opened: MockWebSocket[] = [];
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
    MockWebSocket.opened.push(this);
  }
}

vi.stubGlobal("WebSocket", MockWebSocket);

import type {
  DraftCardInstance, DraftPlayerView, FifoClock, FifoPausedState, FifoPlayerView, FifoPromptId,
} from "../../adapter/draft-adapter";
import type { PairingView } from "../../adapter/draft-adapter";
import { EMPTY_DRAFT_POOL_GROUPS } from "../../adapter/draft-adapter";
import { repoRoot } from "../../adapter/__tests__/rustEnumVariants";
import { ServerDraftAdapter, type ServerDraftAdapterEvent } from "../../adapter/server-draft-adapter";
import type { CardType, Keyword, ObjectAction } from "../../adapter/types";
import { PROTOCOL_VERSION } from "../../adapter/ws-adapter";
import { dispatchAction, isDispatchIdle } from "../../game/dispatch";
import {
  getDraftStore,
  inspectActiveNativeDraft,
  loadNativeDraftCapability,
  loadNativeDraftMatch,
  loadPendingNativeDraftCommand,
  publishActiveNativeDraft,
  saveNativeDraftCapability,
  savePendingNativeDraftCommand,
  type NativeDraftCapabilityHold,
} from "../../services/draftPersistence";
import { recoverFullTerminal } from "../../services/fullTerminalRecovery";
import {
  loadFullTerminalDelivery, type FullTerminalDelivery, type FullTerminalRecipient,
} from "../../services/fullTerminalResult";
import { useConnectivityStore } from "../../stores/connectivityStore";
import { useDraftPodStore } from "../../stores/draftPodStore";
import { useGameStore } from "../../stores/gameStore";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { useUiStore } from "../../stores/uiStore";
import { buildGameObject, gameObjectFactory } from "../../test/factories/gameObjectFactory";
import { buildGameState, gameStateFactory } from "../../test/factories/gameStateFactory";
import { DraftLandingPage } from "../DraftLandingPage";
import { DraftPodPage } from "../DraftPodPage";
import { GamePage } from "../GamePage";

vi.setConfig({ testTimeout: 30_000 });

beforeAll(() => {
  const { asyncUtilTimeout } = getConfig();
  configure({ asyncUtilTimeout: 8_000 });
  return () => configure({ asyncUtilTimeout });
});

const waitForCondition = (check: () => void | Promise<void>) => vi.waitFor(check, { timeout: 8_000 });

const ENDPOINT = "wss://native.example/ws";
/** Another server, which issues its own deliveries under the same Full keys. */
const OTHER_ENDPOINT = "wss://other.example/ws";
const SESSION = "native-session-1";
const SEAT = 3;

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

/**
 * The `index`th draft action written on `ws`: written under `generation`, and
 * saved for `seat` as the exact text written, all before any reply.
 */
async function sentUnder(
  ws: MockWebSocket,
  seat: typeof HOST_SEAT,
  index: number,
  generation: number,
): Promise<Frame["data"]> {
  const texts = () => ws.send.mock.calls
    .map(([raw]) => raw as string)
    .filter((raw) => (JSON.parse(raw) as Frame).type === "DraftAction");
  await waitFor(() => expect(texts().length).toBeGreaterThan(index));
  const text = texts()[index]!;
  const frame = JSON.parse(text) as Frame;
  expect(frame.data?.stream_generation).toBe(generation);
  const loaded = await loadPendingNativeDraftCommand(seat);
  expect(loaded.type === "present" ? loaded.record.frame : null).toBe(text);
  return frame.data;
}

/** The game actions written on `ws`, by type. */
function gameActionTypes(ws: MockWebSocket): string[] {
  return frames(ws).filter(({ type }) => type === "Action").map(({ data }) => data?.action?.type ?? "");
}

/** The actions the game page sends as it mounts on each match game, each awaiting its reply before the next. */
const MOUNT_ACTIONS = ["SetPhaseStops", "SetPhaseStops", "SetPriorityPassingMode", "UnAction"];

/**
 * Answers each of the `MOUNT_ACTIONS` the game page sent on `ws`, after the
 * `before` game actions written for earlier games, under the match's full
 * key; then sends a standing command through the dispatch queue, waits for
 * it to be written on `ws`, and answers it.
 */
async function playAnAction(
  ws: MockWebSocket,
  fullKey: { game_code: string; generation: number },
  { before = 0 }: { before?: number } = {},
): Promise<void> {
  const answer = () => receive(ws, "StateUpdate", { state: buildGameState({ turn_number: 2 }), events: [], full_key: fullKey });
  for (let index = 0; index < MOUNT_ACTIONS.length; index += 1) {
    await waitFor(() => expect(gameActionTypes(ws).length).toBe(before + index + 1));
    answer();
  }
  expect(gameActionTypes(ws).slice(before)).toEqual(MOUNT_ACTIONS);
  let sending: Promise<unknown> = Promise.resolve();
  act(() => {
    sending = dispatchAction({ type: "CancelAutoPass" });
  });
  await waitFor(() => expect(gameActionTypes(ws).slice(before)).toEqual([...MOUNT_ACTIONS, "CancelAutoPass"]));
  answer();
  await act(async () => {
    await sending;
  });
  await waitFor(() => expect(isDispatchIdle()).toBe(true));
}

function receive(ws: MockWebSocket, type: string, data: unknown): void {
  act(() => {
    ws.onmessage?.({ data: JSON.stringify({ type, data }) });
  });
}

function lastRequestId(ws: MockWebSocket, type: string): number {
  const id = frames(ws).filter((frame) => frame.type === type).map((frame) => frame.data?.request_id).at(-1);
  if (typeof id !== "number") throw new Error(`No ${type} was written`);
  return id;
}

function accept(ws: MockWebSocket, type: string, result: unknown): void {
  receive(ws, "DraftCommandAccepted", { request_id: lastRequestId(ws, type), result });
}

/** The pod's update of `view`, with the server's clock reading when it was sent, if one is given. */
function push(ws: MockWebSocket, view: DraftPlayerView, serverNowMs?: number): void {
  receive(ws, "DraftStateUpdate", { view, ...(serverNowMs === undefined ? {} : { server_now_ms: serverNowMs }) });
}

const SERVER_HELLO = JSON.stringify({
  type: "ServerHello",
  data: { server_version: "0.0.0-test", build_commit: "test", protocol_version: PROTOCOL_VERSION, mode: "Full" },
});

async function openSocket(setupType: string): Promise<MockWebSocket> {
  await waitForCondition(() => expect(MockWebSocket.last).not.toBeNull());
  const ws = MockWebSocket.last!;
  ws.onmessage?.({ data: SERVER_HELLO });
  await waitForCondition(() => expect(frames(ws).map(({ type }) => type)).toContain(setupType));
  return ws;
}

/**
 * The terminal-only socket opened `index`th in the row, through its
 * handshake, once its `type` request is written on it.
 */
async function terminalRequest(index: number, type: string): Promise<{ socket: MockWebSocket; request: Frame }> {
  await waitForCondition(() => expect(MockWebSocket.opened.length).toBeGreaterThan(index));
  const socket = MockWebSocket.opened[index]!;
  socket.onmessage?.({ data: SERVER_HELLO });
  await waitForCondition(() => expect(frames(socket).map(({ type: written }) => written)).toContain(type));
  return { socket, request: frames(socket).find(({ type: written }) => written === type)! };
}

/**
 * The terminal-only socket opened `index`th in the row, through its
 * handshake, once it has written its first request: the first frame that is
 * not the handshake's `ClientHello`.
 */
async function firstRequest(index: number): Promise<{ socket: MockWebSocket; request: Frame }> {
  await waitForCondition(() => expect(MockWebSocket.opened.length).toBeGreaterThan(index));
  const socket = MockWebSocket.opened[index]!;
  socket.onmessage?.({ data: SERVER_HELLO });
  const request = () => frames(socket).find(({ type }) => type !== "ClientHello");
  await waitForCondition(() => expect(request()).toBeDefined());
  return { socket, request: request()! };
}

// ── Views ─────────────────────────────────────────────────────────────

function card(instanceId: string, name: string, cmc = 2): DraftCardInstance {
  return {
    instance_id: instanceId, name, set_code: "TST", collector_number: instanceId,
    rarity: "common", colors: [], cmc, type_line: "Creature",
  };
}

const LIBRARIAN: DraftCardInstance = { ...card("cogwork", "Cogwork Librarian", 4), draft_effect: "additional_pick" };
const ALPHA = card("alpha", "Alpha Card");
const BETA = card("beta", "Beta Card");
const GAMMA = card("gamma", "Gamma Card");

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

/** A Commander Draft FIFO view for seat 3: picks 2, or 3 with the Librarian when it is offered. */
function commanderView(options: {
  revision: number;
  generation: number | null;
  pool: DraftCardInstance[];
  pack?: DraftCardInstance[] | null;
  queue?: number;
  status?: DraftPlayerView["status"];
  clock?: FifoClock | null;
  reviewClock?: FifoClock | null;
  paused?: FifoPausedState | null;
}): DraftPlayerView {
  const offersLibrarian = options.pool.some((entry) => entry.instance_id === LIBRARIAN.instance_id);
  const fifo: FifoPlayerView = {
    state: {
      session_id: SESSION, revision: options.revision, paused: options.paused ?? null,
      review_clock: options.reviewClock ?? null,
    },
    progress: { completed_steps: 0, round_completed_steps: 0 },
    queue_count: options.queue ?? 1,
    head: options.generation === null ? null : { pack_id: 7, opening_seat: SEAT, round: 1, original_size: 14 },
    prompt_id: options.generation === null ? null : prompt(options.generation),
    requirements: { picks: 2, burns: 0 },
    effects: offersLibrarian ? { card_instance_ids: ["cogwork"], requirements: [{ picks: 3, burns: 0 }] } : null,
    clock: options.clock ?? null,
  };
  return {
    ...legacyView({
      kind: "CommanderDraft",
      status: options.status ?? "Drafting",
      pool: options.pool,
      current_pack: options.pack === undefined ? [ALPHA, BETA, GAMMA] : options.pack,
    }),
    flow: "FifoAsync",
    fifo,
  } as DraftPlayerView;
}

// ── Seats and the page ────────────────────────────────────────────────

/** The display names the created host and the joined guest give the server. */
const HOST_NAME = "Host";
const GUEST_NAME = "Cara";

/** A native guest holding seat 3, joined on a FIFO lobby view. */
async function joinedSeat(): Promise<MockWebSocket> {
  MockWebSocket.last = null;
  const opening = store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: GUEST_NAME });
  const ws = await openSocket("JoinDraftWithPassword");
  accept(ws, "JoinDraftWithPassword", {
    type: "Joined",
    data: {
      draft_code: "NAT001", player_token: "tok-seat-3", seat_index: SEAT,
      view: commanderView({ revision: 1, generation: null, pool: [], pack: null, status: "Lobby" }),
      stream_generation: 1,
    },
  });
  await expect(opening).resolves.toEqual({ status: "opened" });
  return ws;
}

/** A native creator (seat 0). */
async function createdSeat(): Promise<MockWebSocket> {
  MockWebSocket.last = null;
  const opening = store().createNativeDraft({
    endpoint: ENDPOINT,
    settings: {
      displayName: HOST_NAME, setCodes: ["TST"], kind: "Premier", public: false,
      tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
    },
  });
  const ws = await openSocket("CreateDraftWithSettings");
  accept(ws, "CreateDraftWithSettings", {
    type: "Created", data: { draft_code: "NAT001", player_token: "tok-host", seat_index: 0, stream_generation: 1 },
  });
  await expect(opening).resolves.toEqual({ status: "opened" });
  return ws;
}

/** A reload's tab: the seat stored with its pointer, and no seat held. */
async function storedSeat(participant: "host" | "guest", seatIndex: number, playerToken: string): Promise<void> {
  const pointer = await saveNativeDraftCapability({
    capabilityId: "cap-stored", endpoint: ENDPOINT, draftCode: "NAT001", playerToken, seatIndex, participant,
  });
  await publishActiveNativeDraft(pointer);
}

let pathname = "";
let navigateTo: (to: string) => void = () => {
  throw new Error("No page is rendered");
};
function Where() {
  const location = useLocation();
  pathname = location.pathname + location.search;
  navigateTo = useNavigate();
  return null;
}

/** The pod page on the native entry, which keeps the seat this tab holds; the game route is the real one. */
async function renderPage(entry = "/draft-pod?entry=native"): Promise<void> {
  render(
    <MemoryRouter initialEntries={[entry]}>
      <Where />
      <Routes>
        <Route path="/draft" element={<DraftLandingPage />} />
        <Route path="/draft-pod" element={<DraftPodPage />} />
        <Route path="/game/:id" element={<GamePage />} />
        <Route path="/" element={<div data-testid="home" />} />
      </Routes>
    </MemoryRouter>,
  );
  await act(async () => { await new Promise((done) => setTimeout(done, 20)); });
}

async function enterDrafting(): Promise<void> {
  fireEvent.click(await screen.findByRole("button", { name: "Start Drafting" }));
}

const librarianToggle = () => screen.queryByRole("checkbox", { name: "Cogwork Librarian" });
const packCard = (name: string) => screen.getByRole("button", { name, pressed: undefined });
const isSelected = (name: string) => packCard(name).getAttribute("aria-pressed") === "true";

beforeEach(async () => {
  localStorage.clear();
  await idbClear(getDraftStore());
  recorded.adapters.length = 0;
  MockWebSocket.last = null;
  MockWebSocket.opened = [];
  vi.stubGlobal("fetch", vi.fn(() => new Promise<Response>(() => {})));
  useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  useDraftPodStore.getState().reset();
});

afterEach(async () => {
  cleanup();
  vi.useRealTimers();
  await store().leave(true);
  vi.restoreAllMocks();
});

// ── Rows ──────────────────────────────────────────────────────────────

describe("the prompt fence on the real page", () => {
  it("keeps the effect choice and the selection on a tail arrival and drops them on a new prompt", async () => {
    const ws = await joinedSeat();
    push(ws, commanderView({ revision: 2, generation: 3, pool: [LIBRARIAN] }));
    await renderPage();
    await enterDrafting();

    // Reach: the Librarian's toggle rendered and toggles.
    fireEvent.click(librarianToggle()!);
    expect(librarianToggle()).toBeChecked();
    fireEvent.click(packCard("Alpha Card"));
    fireEvent.click(packCard("Beta Card"));
    expect(isSelected("Alpha Card")).toBe(true);
    expect(isSelected("Beta Card")).toBe(true);

    // A tail arrival: the same prompt, one more queued pack.
    push(ws, commanderView({ revision: 3, generation: 3, pool: [LIBRARIAN], queue: 2 }));
    expect(librarianToggle()).toBeChecked();
    expect(isSelected("Alpha Card")).toBe(true);
    expect(isSelected("Beta Card")).toBe(true);

    // A new prompt on the same pack and pick numbers.
    push(ws, commanderView({ revision: 4, generation: 4, pool: [LIBRARIAN] }));
    await waitFor(() => expect(librarianToggle()).not.toBeChecked());
    expect(isSelected("Alpha Card")).toBe(false);
    expect(isSelected("Beta Card")).toBe(false);
  });
});

describe("a Cogwork Librarian selection through the page", () => {
  it("selects with the Librarian, places the three cards in request order and returns the Librarian", async () => {
    const ws = await joinedSeat();
    push(ws, commanderView({ revision: 2, generation: 3, pool: [LIBRARIAN] }));
    await renderPage();
    await enterDrafting();

    fireEvent.click(librarianToggle()!);
    // Hostile: with two cards selected the three-card pick is not offered.
    fireEvent.click(packCard("Gamma Card"));
    fireEvent.click(packCard("Alpha Card"));
    fireEvent.click(screen.getByRole("button", { name: "Pick Gamma Card to Deck" }));
    expect(draftActions(ws)).toEqual([]);
    await expectNothingSaved(GUEST_SEAT);
    expect(draftActions(ws)).toEqual([]);

    fireEvent.click(packCard("Beta Card"));
    fireEvent.click(screen.getByRole("button", { name: "Pick Gamma Card to Deck" }));
    expect((await sentUnder(ws, GUEST_SEAT, 0, 1))?.action).toEqual({
      type: "Select",
      data: {
        seat: SEAT, prompt_id: prompt(3), picked_card_instance_ids: ["gamma", "alpha", "beta"],
        burned_card_instance_ids: [], effect_card_instance_ids: ["cogwork"],
      },
    });

    accept(ws, "DraftAction", {
      type: "Applied",
      data: { prompt_id: prompt(3), view: commanderView({ revision: 3, generation: 4, pool: [ALPHA, BETA, GAMMA], pack: [card("delta", "Delta Card")] }) },
    });
    await waitFor(() => expect(store().pickInteractionLocked).toBe(false));
    const placements = store().workspaceState!.placements;
    expect([placements.gamma, placements.alpha, placements.beta].map((placement) => placement?.zone))
      .toEqual(["deck", "deck", "deck"]);
    // The accepted selection's own placement: the request's order, not the pool's.
    expect([placements.gamma, placements.alpha, placements.beta].map((placement) => placement?.order))
      .toEqual([0, 1, 2]);
    expect(placements.cogwork).toBeUndefined();
    expect(screen.queryByText("Cogwork Librarian")).toBeNull();
  });
});

describe("a legacy pick through the page", () => {
  it("saves the pick under the seat's grant before it writes it", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ current_pack: [ALPHA, BETA], required_pick_count: 1 }));
    await renderPage();
    await enterDrafting();

    fireEvent.click(packCard("Alpha Card"));
    fireEvent.click(screen.getByRole("button", { name: "Pick Alpha Card to Deck" }));
    expect((await sentUnder(ws, HOST_SEAT, 0, 1))?.action).toEqual({
      type: "Pick", data: { seat: 0, card_instance_ids: ["alpha"] },
    });

    accept(ws, "DraftAction", {
      type: "Applied",
      data: { prompt_id: null, view: legacyView({ pick_number: 1, current_pack: [GAMMA], required_pick_count: 1, pool: [ALPHA] }) },
    });
    await waitFor(() => expect(store().pickInteractionLocked).toBe(false));
    expect(store().view?.pool.map(({ instance_id }) => instance_id)).toEqual(["alpha"]);
  });
});

describe("the engine-published clock", () => {
  const REVIEW_TARGET: FifoClock["target"] = { type: "Review", next_round: 2 };

  it("counts a running pick clock down and shows the review clock in Review", async () => {
    const ws = await joinedSeat();
    vi.useFakeTimers({ toFake: ["Date", "performance", "setInterval", "clearInterval"] });
    const running: FifoClock = {
      target: { type: "Pick", prompt_id: prompt(3) },
      state: { type: "Running", deadline_ms: Date.now() + 30000 },
    };
    push(ws, commanderView({ revision: 2, generation: 3, pool: [], clock: running }), Date.now());
    await renderPage();
    await enterDrafting();
    expect(screen.getByText("Pick Timer")).toBeInTheDocument();
    expect(screen.getByText("30s")).toBeInTheDocument();
    act(() => { vi.advanceTimersByTime(1000); });
    expect(screen.getByText("29s")).toBeInTheDocument();

    push(ws, commanderView({
      revision: 3, generation: null, pool: [], pack: null, status: "Review",
      reviewClock: { target: REVIEW_TARGET, state: { type: "Running", deadline_ms: Date.now() + 45000 } },
    }), Date.now());
    await waitFor(() => expect(screen.getByText("Review Timer")).toBeInTheDocument());
    expect(screen.getByText("45s")).toBeInTheDocument();
  });

  it("holds the frozen pick clock of a pick paused by its host", async () => {
    const ws = await joinedSeat();
    vi.useFakeTimers({ toFake: ["Date", "performance", "setInterval", "clearInterval"] });
    const target: FifoClock["target"] = { type: "Pick", prompt_id: prompt(3) };
    push(ws, commanderView({
      revision: 2, generation: 3, pool: [],
      clock: { target, state: { type: "Running", deadline_ms: Date.now() + 30000 } },
    }), Date.now());
    await renderPage();
    await enterDrafting();
    // Reach: the drafting page shows the running pick clock.
    expect(screen.getByText("30s")).toBeInTheDocument();

    push(ws, commanderView({
      revision: 3, generation: 3, pool: [], status: "Paused",
      paused: { phase: "Drafting", reason: "PausedByHost" },
      clock: { target, state: { type: "Frozen", remaining_ms: 12000 } },
    }), Date.now());
    // Reach: the paused view is the store's.
    expect(store().paused).toBe(true);
    expect(store().view?.status).toBe("Paused");
    expect(screen.getByText("Pick Timer")).toBeInTheDocument();
    expect(screen.getByText("12s")).toBeInTheDocument();
    act(() => { vi.advanceTimersByTime(3000); });
    expect(screen.getByText("12s")).toBeInTheDocument();
  });

  it("holds the frozen review clock of a Review paused by its host", async () => {
    const ws = await joinedSeat();
    vi.useFakeTimers({ toFake: ["Date", "performance", "setInterval", "clearInterval"] });
    push(ws, commanderView({
      revision: 2, generation: null, pool: [], pack: null, status: "Review",
      reviewClock: { target: REVIEW_TARGET, state: { type: "Running", deadline_ms: Date.now() + 45000 } },
    }), Date.now());
    await renderPage();
    await enterDrafting();
    // Reach: the page shows the running review clock.
    await waitFor(() => expect(screen.getByText("Review Timer")).toBeInTheDocument());
    expect(screen.getByText("45s")).toBeInTheDocument();

    push(ws, commanderView({
      revision: 3, generation: null, pool: [], pack: null, status: "Paused",
      paused: { phase: "Review", reason: "PausedByHost" },
      reviewClock: { target: REVIEW_TARGET, state: { type: "Frozen", remaining_ms: 20000 } },
    }), Date.now());
    // Reach: the paused Review is the store's.
    expect(store().paused).toBe(true);
    expect(store().view?.status).toBe("Paused");
    expect(screen.getByText("Review Timer")).toBeInTheDocument();
    expect(screen.getByText("20s")).toBeInTheDocument();
    act(() => { vi.advanceTimersByTime(3000); });
    expect(screen.getByText("Review Timer")).toBeInTheDocument();
    expect(screen.getByText("20s")).toBeInTheDocument();
  });

  describe("on a device whose wall clock is off the server's", () => {
    /** The server's clock when it sent each publication below, in the domain of its deadlines. */
    const SERVER_NOW = 1_800_000_000_000;
    const SKEWS = [["30 s behind", -30_000], ["exact", 0], ["30 s ahead", 30_000]] as const;

    /** A joined seat whose device wall clock reads the server's time plus `skewMs`. */
    async function skewedSeat(skewMs: number): Promise<MockWebSocket> {
      const ws = await joinedSeat();
      vi.useFakeTimers({ toFake: ["Date", "performance", "setInterval", "clearInterval"] });
      vi.setSystemTime(SERVER_NOW + skewMs);
      return ws;
    }

    it.each(SKEWS)("counts a running pick clock from the server's reading (%s)", async (_label, skewMs) => {
      const ws = await skewedSeat(skewMs);
      push(ws, commanderView({
        revision: 2, generation: 3, pool: [],
        clock: { target: { type: "Pick", prompt_id: prompt(3) }, state: { type: "Running", deadline_ms: SERVER_NOW + 30000 } },
      }), SERVER_NOW);
      await renderPage();
      await enterDrafting();
      // Reach: the drafting page shows the pick clock.
      expect(screen.getByText("Pick Timer")).toBeInTheDocument();
      expect(screen.getByText("30s")).toBeInTheDocument();
      act(() => { vi.advanceTimersByTime(10000); });
      expect(screen.getByText("20s")).toBeInTheDocument();
    });

    it("keeps a frozen pick clock's published remaining time", async () => {
      const ws = await skewedSeat(-30_000);
      const target: FifoClock["target"] = { type: "Pick", prompt_id: prompt(3) };
      push(ws, commanderView({
        revision: 2, generation: 3, pool: [],
        clock: { target, state: { type: "Running", deadline_ms: SERVER_NOW + 30000 } },
      }), SERVER_NOW);
      await renderPage();
      await enterDrafting();
      // Reach: the drafting page shows the pick clock.
      expect(screen.getByText("Pick Timer")).toBeInTheDocument();
      push(ws, commanderView({
        revision: 3, generation: 3, pool: [], status: "Paused",
        paused: { phase: "Drafting", reason: "PausedByHost" },
        clock: { target, state: { type: "Frozen", remaining_ms: 12000 } },
      }), SERVER_NOW);
      expect(screen.getByText("12s")).toBeInTheDocument();
      act(() => { vi.advanceTimersByTime(3000); });
      expect(screen.getByText("12s")).toBeInTheDocument();
    });

    it("counts the review clock from the server's reading", async () => {
      const ws = await skewedSeat(30_000);
      push(ws, commanderView({
        revision: 2, generation: null, pool: [], pack: null, status: "Review",
        reviewClock: { target: REVIEW_TARGET, state: { type: "Running", deadline_ms: SERVER_NOW + 45000 } },
      }), SERVER_NOW);
      await renderPage();
      await enterDrafting();
      // Reach: the page shows the review clock.
      await waitFor(() => expect(screen.getByText("Review Timer")).toBeInTheDocument());
      expect(screen.getByText("45s")).toBeInTheDocument();
      act(() => { vi.advanceTimersByTime(10000); });
      expect(screen.getByText("35s")).toBeInTheDocument();
    });
  });

  it("keeps a legacy Competitive view's pick timer and shows none on a Casual one", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ current_pack: [ALPHA, BETA], required_pick_count: 1, timer_remaining_ms: 41000 }));
    await renderPage();
    await enterDrafting();
    expect(screen.getByText("Pick Timer")).toBeInTheDocument();
    expect(screen.getByText("41s")).toBeInTheDocument();

    push(ws, legacyView({ pick_number: 1, current_pack: [BETA], required_pick_count: 1, timer_remaining_ms: 40000, pod_policy: "Casual" }));
    await waitFor(() => expect(screen.queryByText("Pick Timer")).toBeNull());
  });
});

describe("the native deck builder", () => {
  it("offers no land suggestion on a native session", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ status: "Deckbuilding", pool: [ALPHA], deck_submission_open: true }));
    await renderPage();
    // Reach: the deck builder rendered, and its land picker opened.
    expect(await screen.findByRole("button", { name: "Submit Deck" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Add Lands" }));
    expect(screen.getByRole("dialog", { name: "Add Lands" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Auto Lands" })).toBeNull();
  });
});

const FULL_KEY = { game_code: "GAME-M1", generation: 1 };
const FULL_KEY_M2 = { game_code: "GAME-M2", generation: 1 };
const GAME_M1 = "/game/draft-match-m1?mode=draft-match";

describe("one match identity seats the game", () => {
  /** A created seat whose match m1 the server announced (game players `yourPlayer` and `opponentPlayer`) and started. */
  async function seatInMatchM1(yourPlayer = 1, opponentPlayer = 0): Promise<MockWebSocket> {
    const ws = await createdSeat();
    push(ws, legacyView({ status: "MatchInProgress", current_round: 1 }));
    receive(ws, "DraftMatchStart", {
      match_id: "m1", round: 1, game_code: FULL_KEY.game_code, full_key: FULL_KEY,
      player_token: "tok-host", your_player: yourPlayer, opponent_name: "Bo", opponent_player: opponentPlayer,
    });
    receive(ws, "GameStarted", {
      state: buildGameState(), your_player: yourPlayer, full_key: FULL_KEY, legal_actions: [],
    });
    await waitFor(() => expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1"));
    return ws;
  }

  beforeEach(() => {
    useMultiplayerStore.setState({ activePlayerId: null, playerNames: new Map(), playerAvatars: new Map() });
  });

  it("starts the announced match and seats the game from the server's your_player", async () => {
    const ws = await seatInMatchM1();
    await renderPage();
    expect(screen.getByText("vs Bo")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Start Match" }));
    await waitFor(() => expect(pathname).toBe("/game/draft-match-m1?mode=draft-match"));
    await waitFor(() => expect(useMultiplayerStore.getState().activePlayerId).toBe(1));
    expect(useMultiplayerStore.getState().playerNames.get(0)).toBe("Bo");
    expect(useMultiplayerStore.getState().playerAvatars.get(0)).toEqual({ kind: "card", cardName: expect.any(String) });
    await playAnAction(ws, FULL_KEY);
  });

  it("keys the opponent's name and avatar to the opponent's player the server assigned", async () => {
    // Labelled: no two-seat server sends a pair that is not 0 and 1; only this
    // pair tells the server's value from the other seat of `your_player`.
    await seatInMatchM1(0, 3);
    await renderPage();
    fireEvent.click(screen.getByRole("button", { name: "Start Match" }));
    await waitFor(() => expect(pathname).toBe("/game/draft-match-m1?mode=draft-match"));
    await waitFor(() => expect(useMultiplayerStore.getState().activePlayerId).toBe(0));
    const { playerNames, playerAvatars } = useMultiplayerStore.getState();
    expect(playerNames.get(3)).toBe("Bo");
    expect(playerNames.has(1)).toBe(false);
    expect(playerAvatars.get(3)).toEqual({ kind: "card", cardName: expect.any(String) });
    expect(playerAvatars.has(1)).toBe(false);
  });

  it("seats no game whose route names another match", async () => {
    await seatInMatchM1();
    await renderPage("/game/draft-match-m2?mode=draft-match");
    // Reach: the provider ran its draft-match setup for m2, whose missing
    // runtime then sent the route home.
    expect(await screen.findByTestId("home")).toBeInTheDocument();
    expect(pathname).toBe("/");
    expect(useMultiplayerStore.getState().activePlayerId).toBeNull();
  });
});

/** The identities a match attachment uses: this seat's Full player, the opponent's, and the opponent's display name. */
interface Attachment { yourPlayer: 0 | 1; opponentPlayer: 0 | 1; opponentName: string }
/** The attachment every match start below uses unless a row names another: player 1 against Bo, Full player 0. */
const ATTACHMENT: Attachment = { yourPlayer: 1, opponentPlayer: 0, opponentName: "Bo" };

/**
 * The server announcing match `matchId` to the seat holding `playerToken`,
 * with `attachment`'s identities, and starting it; `started` adds to or
 * replaces the `GameStarted` fields.
 */
function matchStarts(
  ws: MockWebSocket,
  playerToken: string,
  matchId = "m1",
  fullKey = FULL_KEY,
  started: Record<string, unknown> = {},
  attachment = ATTACHMENT,
): void {
  receive(ws, "DraftMatchStart", {
    match_id: matchId, round: 1, game_code: fullKey.game_code, full_key: fullKey, player_token: playerToken,
    your_player: attachment.yourPlayer, opponent_name: attachment.opponentName, opponent_player: attachment.opponentPlayer,
  });
  receive(ws, "GameStarted", {
    state: buildGameState(), your_player: attachment.yourPlayer, full_key: fullKey, legal_actions: [], ...started,
  });
}

/**
 * The native route's recovery of a stored seat whose match m1 is live: its
 * `ReconnectDraft` on a new socket, answered in the server's order.
 */
async function recoveredInMatch(
  playerToken: string,
  { view = legacyView({ status: "MatchInProgress", current_round: 1 }), started = {}, attachment = ATTACHMENT }: {
    view?: DraftPlayerView;
    started?: Record<string, unknown>;
    attachment?: Attachment;
  } = {},
): Promise<MockWebSocket> {
  const ws = await openSocket("ReconnectDraft");
  matchStarts(ws, playerToken, "m1", FULL_KEY, started, attachment);
  accept(ws, "ReconnectDraft", {
    type: "Reconnected",
    data: { view, stream_generation: 2 },
  });
  await waitFor(() => expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1"));
  return ws;
}

function seatAdapter(): ServerDraftAdapter {
  const adapter = recorded.adapters.at(-1);
  if (!adapter) throw new Error("No native adapter was constructed");
  return adapter as ServerDraftAdapter;
}

describe("a recovered seat's match", () => {
  it.each([
    ["host", 0, "tok-host"],
    ["guest", SEAT, "tok-seat-3"],
  ] as const)("keeps a recovered %s seated through Start Match and plays its game", async (participant, seatIndex, playerToken) => {
    await storedSeat(participant, seatIndex, playerToken);
    await renderPage();
    const ws = await recoveredInMatch(playerToken);
    const adapter = seatAdapter();
    const dispose = vi.spyOn(adapter, "dispose");

    fireEvent.click(await screen.findByRole("button", { name: "Start Match" }));
    await waitFor(() => expect(pathname).toBe(GAME_M1));
    await playAnAction(ws, FULL_KEY);
    expect(pathname).toBe(GAME_M1);
    expect(dispose).not.toHaveBeenCalled();
    expect(ws.close).not.toHaveBeenCalled();
    expect(useGameStore.getState().adapter).toBe(adapter);
  });

  it("recovers a seat through the draft menu's server pod and plays its match", async () => {
    await storedSeat("guest", SEAT, "tok-seat-3");
    await renderPage("/draft");
    fireEvent.click(await screen.findByRole("button", { name: /Server-Hosted Pod/ }));
    const ws = await recoveredInMatch("tok-seat-3");
    // Reach: the card's entry is the native route, whose recovery wrote ReconnectDraft.
    expect(pathname).toBe("/draft-pod?entry=native");

    fireEvent.click(await screen.findByRole("button", { name: "Start Match" }));
    await waitFor(() => expect(pathname).toBe(GAME_M1));
    await playAnAction(ws, FULL_KEY);
    expect(ws.close).not.toHaveBeenCalled();
  });

  it("starts a later round's match after a return to the pod page", async () => {
    await storedSeat("host", 0, "tok-host");
    await renderPage();
    const ws = await recoveredInMatch("tok-host");
    fireEvent.click(await screen.findByRole("button", { name: "Start Match" }));
    await waitFor(() => expect(pathname).toBe(GAME_M1));
    await playAnAction(ws, FULL_KEY);

    act(() => navigateTo("/draft-pod"));
    await waitFor(() => expect(pathname).toBe("/draft-pod"));
    // Reach: the pod page holds the seat's session.
    expect(store().transport).toBe("native");
    push(ws, legacyView({ status: "MatchInProgress", current_round: 2 }));
    matchStarts(ws, "tok-host", "m2", FULL_KEY_M2);
    await waitFor(() => expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m2"));
    const playedInM1 = gameActionTypes(ws).length;
    fireEvent.click(await screen.findByRole("button", { name: "Start Match" }));
    await waitFor(() => expect(pathname).toBe("/game/draft-match-m2?mode=draft-match"));
    await playAnAction(ws, FULL_KEY_M2, { before: playedInM1 });
    expect(ws.close).not.toHaveBeenCalled();
  });

  it("ends a recovery abandoned before its answer with its route", async () => {
    await storedSeat("host", 0, "tok-host");
    await renderPage();
    const ws = await openSocket("ReconnectDraft");
    // Reach: the route's recovery wrote its ReconnectDraft.
    expect(frames(ws).filter(({ type }) => type === "ReconnectDraft")).toHaveLength(1);

    cleanup();
    await waitFor(() => expect(ws.close).toHaveBeenCalled());
    expect(store().transport).toBeNull();
    expect(store().phase).toBe("idle");
    expect(inspectActiveNativeDraft().type).toBe("present");
    accept(ws, "ReconnectDraft", {
      type: "Reconnected",
      data: { view: legacyView({ status: "MatchInProgress", current_round: 1 }), stream_generation: 2 },
    });
    expect(store().transport).toBeNull();
  });

  it("ends a recovered seat whose route ends before Start Match", async () => {
    await storedSeat("host", 0, "tok-host");
    await renderPage();
    const ws = await recoveredInMatch("tok-host");
    const dispose = vi.spyOn(seatAdapter(), "dispose");
    // Reach: the recovered seat is held before its route ends.
    expect(store().transport).toBe("native");

    act(() => navigateTo("/"));
    await waitFor(() => expect(dispose).toHaveBeenCalledTimes(1));
    expect(ws.close).toHaveBeenCalled();
    expect(store().transport).toBeNull();
    expect(store().phase).toBe("idle");
    expect(inspectActiveNativeDraft().type).toBe("present");
  });
});

describe("a native game whose socket closes", () => {
  /** A created seat playing match m1 on the game page. */
  async function playingM1(): Promise<MockWebSocket> {
    const ws = await createdSeat();
    push(ws, legacyView({ status: "MatchInProgress", current_round: 1 }));
    matchStarts(ws, "tok-host");
    await waitFor(() => expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1"));
    await renderPage();
    fireEvent.click(screen.getByRole("button", { name: "Start Match" }));
    await waitFor(() => expect(pathname).toBe(GAME_M1));
    await playAnAction(ws, FULL_KEY);
    return ws;
  }

  it("shows the lost connection and recovers the seat through Back to Draft", async () => {
    const lost = await playingM1();
    // Reach: the game page is mounted on the seat's open connection.
    expect(store().nativeMatchSeat?.connection).toBe("open");
    expect(screen.queryByText("Connection lost")).toBeNull();

    act(() => {
      lost.onclose?.();
    });
    const sentBeforeClose = lost.send.mock.calls.length;
    expect(await screen.findByText("Connection lost")).toBeInTheDocument();
    MockWebSocket.last = null;
    fireEvent.click(screen.getByRole("button", { name: "Back to Draft" }));
    await waitFor(() => expect(pathname).toBe("/draft-pod?entry=native"));
    const next = await recoveredInMatch("tok-host");
    expect(next).not.toBe(lost);
    expect(frames(next).find(({ type }) => type === "ReconnectDraft")?.data?.pending_command).toBeUndefined();

    fireEvent.click(await screen.findByRole("button", { name: "Start Match" }));
    await waitFor(() => expect(pathname).toBe(GAME_M1));
    await playAnAction(next, FULL_KEY);
    // The replacement's game, under the same game id, shows no loss.
    expect(screen.queryByText("Connection lost")).toBeNull();
    expect(store().nativeMatchSeat?.connection).toBe("open");
    expect(lost.onclose).toBeNull();
    expect(lost.onmessage).toBeNull();
    expect(lost.send.mock.calls.length).toBe(sentBeforeClose);
  });

  it("shows no lost connection for a game that is over", async () => {
    const ws = await playingM1();
    receive(ws, "StateUpdate", { state: gameStateFactory.gameOver(1).build(), events: [], full_key: FULL_KEY });
    await waitFor(() => expect(useGameStore.getState().waitingFor?.type).toBe("GameOver"));

    act(() => {
      ws.onclose?.();
    });
    // Reach: the store marked the seat's connection lost.
    expect(store().nativeMatchSeat?.connection).toBe("lost");
    expect(screen.queryByText("Connection lost")).toBeNull();
    expect(useGameStore.getState().waitingFor?.type).toBe("GameOver");
  });
});

describe("a between-rounds deck edit", () => {
  const roundComplete = () => legacyView({
    status: "RoundComplete", current_round: 1, pod_policy: "Casual", deck_submission_open: true,
    pool: [ALPHA], min_deck_size: 1,
  });

  /** The created seat's standings, its deck editor opened and its submission confirmed. */
  async function confirmEdit(ws: MockWebSocket): Promise<void> {
    push(ws, roundComplete());
    await renderPage();
    fireEvent.click(await screen.findByRole("button", { name: "Edit Deck" }));
    // Pool-first: the drafted card starts in the Pool; the deck holds it once moved.
    act(() => store().setWorkspacePlacement(ALPHA.instance_id, { zone: "deck", row: 0, column: 0, order: 0 }));
    expect(store().workspaceState?.placements[ALPHA.instance_id]?.zone).toBe("deck");
    fireEvent.click(await screen.findByRole("button", { name: "Submit Deck" }));
    fireEvent.click(await screen.findByRole("button", { name: "Confirm Submission" }));
  }

  it("keeps the editor open with the server's refusal", async () => {
    const ws = await createdSeat();
    await confirmEdit(ws);
    expect((await sentUnder(ws, HOST_SEAT, 0, 1))?.action?.type).toBe("SubmitDeck");

    receive(ws, "DraftCommandRefused", {
      request_id: lastRequestId(ws, "DraftAction"),
      refusal: { type: "Rejected", data: { reason: "deck too small" } },
    });
    expect(await screen.findByText("deck too small")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Back to Standings" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Edit Deck" })).toBeNull();
    expect(store().submittedDeck).toEqual([]);
  });

  it("keeps the editor open when another tab displaced the edit's save", async () => {
    const ws = await createdSeat();
    await expect(savePendingNativeDraftCommand({
      ...HOST_SEAT, generation: 5, requestId: 1,
      frame: JSON.stringify({
        type: "DraftAction",
        data: { draft_code: "NAT001", action: { type: "StartDraft" }, request_id: 1, stream_generation: 5 },
      }),
    })).resolves.toBe("saved");
    await confirmEdit(ws);

    // Reach: the edit's own save failed, so the confirmation ran.
    expect((await screen.findAllByText("Could not save draft recovery details")).length).toBeGreaterThan(0);
    expect(screen.getByRole("button", { name: "Back to Standings" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Edit Deck" })).toBeNull();
    expect(draftActions(ws)).toEqual([]);
    const held = await loadPendingNativeDraftCommand(HOST_SEAT);
    expect(held.type === "present" ? held.record.generation : null).toBe(5);
  });

  it("closes the editor once the server applies the deck", async () => {
    const ws = await createdSeat();
    await confirmEdit(ws);
    expect((await sentUnder(ws, HOST_SEAT, 0, 1))?.action?.type).toBe("SubmitDeck");

    accept(ws, "DraftAction", { type: "Applied", data: { prompt_id: null, view: roundComplete() } });
    expect(await screen.findByRole("button", { name: "Edit Deck" })).toBeInTheDocument();
    expect(store().submittedDeck).toEqual(["Alpha Card"]);
  });
});

// ── A native match's endings ──────────────────────────────────────────

/** The Full player token each match attachment below sends, and the credential it makes. */
const FULL_TOKEN = "full-seat-token";
const CREDENTIAL = { fullKey: FULL_KEY, fullToken: FULL_TOKEN };
/** The seat attached with `FULL_TOKEN` at this server, as its retained deliveries name it. */
const RECIPIENT: FullTerminalRecipient = { endpoint: ENDPOINT, playerToken: FULL_TOKEN };
/** The recipient the other endpoint's recovery below retains its delivery for. */
const OTHER_RECIPIENT: FullTerminalRecipient = { endpoint: OTHER_ENDPOINT, playerToken: "other-token" };
/** Two seats of one match, each attached with its own Full player token. */
const FULL_TOKEN_A = "full-seat-token-a";
const FULL_TOKEN_B = "full-seat-token-b";

/** The stored seat's hold, read from the pointer the tab published. */
function storedHold(playerToken: string): NativeDraftCapabilityHold {
  const active = inspectActiveNativeDraft();
  if (active.type !== "present") throw new Error("No native seat is stored");
  return { capabilityId: active.pointer.capabilityId, endpoint: ENDPOINT, draftCode: "NAT001", playerToken };
}

/**
 * Another seat's own terminal recovery of the held key at `endpoint`, as its
 * Full route runs it, up to its first request, which the row checks before
 * `finish` answers it: as the bootstrap of a seat holding `playerToken`,
 * answered with that seat's delivery and then its acknowledgement. The seat's
 * route is released only after the reply to its own acknowledgement.
 */
async function otherSeatRecovery(
  endpoint: string,
  playerToken: string,
  { deliveryId = "del-other", credential = "cred-other" }: { deliveryId?: string; credential?: string } = {},
): Promise<{ request: Frame; finish: () => Promise<void> }> {
  const index = MockWebSocket.opened.length;
  const releaseTerminalRoute = vi.fn();
  const recovering = recoverFullTerminal(
    { serverUrl: endpoint, fullKey: FULL_KEY, playerToken, terminalOnly: false },
    {
      isCancelled: () => false,
      emit: () => {},
      unreadableMessage: "",
      retainTerminalRoute: () => {},
      releaseTerminalRoute,
    },
  );
  const { socket, request } = await firstRequest(index);
  expect(socket.url).toBe(endpoint);
  return {
    request,
    finish: async () => {
      expect(request).toEqual({
        type: "BootstrapTerminalDelivery",
        data: { request: { key: FULL_KEY, playerToken, requestId: expect.any(String) } },
      });
      receive(socket, "TerminalBootstrapResult", {
        delivery: terminalDelivery(0, "Match conceded", { deliveryId, credential }),
      });
      const { socket: ack, request: acknowledgement } = await terminalRequest(index + 1, "AckTerminalDelivery");
      expect(ack.url).toBe(endpoint);
      expect(acknowledgement.data).toEqual({ delivery_id: deliveryId, credential });
      expect(releaseTerminalRoute).not.toHaveBeenCalled();
      receive(ack, "TerminalDeliveryAcknowledged", { delivery_id: deliveryId });
      await waitForCondition(() => expect(releaseTerminalRoute).toHaveBeenCalledTimes(1));
      await expect(recovering).resolves.toBe("settled");
    },
  };
}

/**
 * The settled pairing names as its winner the seat the stored terminal's Full
 * winner plays, by the server's mapping; returns the terminal stored for the
 * seat attached with `playerToken`.
 */
async function expectStoredWinnerShown(playerToken = FULL_TOKEN): Promise<FullTerminalDelivery | null> {
  const stored = await loadFullTerminalDelivery({ endpoint: ENDPOINT, playerToken }, FULL_KEY);
  const pairing = store().view!.pairings[0]!;
  expect(pairing).toMatchObject({ match_id: "m1", status: "Complete" });
  expect(stored).not.toBeNull();
  expect(pairing.winner_seat).toBe(stored!.display.winner === 0 ? pairing.seat_a : pairing.seat_b);
  return stored;
}

/** Match m1's terminal delivery to this seat, as the server's `TerminalResult` carries it. */
function terminalDelivery(winner: number, reason: string, fields: Record<string, unknown> = {}): Record<string, unknown> {
  return {
    key: FULL_KEY, terminalRevision: 3, deliveryId: "del-1", credential: "cred-1",
    display: { winner, reason }, ...fields,
  };
}

/** A pod's public constant from the draft core, read from its source; throws when the declaration is gone. */
function serverReason(name: string): string {
  const source = readFileSync(resolve(repoRoot(), "crates/server-core/src/draft_session.rs"), "utf8");
  const match = new RegExp(`pub const ${name}: &str =\\s*"([^"]*)";`).exec(source);
  if (!match) throw new Error(`${name} was not found in draft_session.rs`);
  return match[1]!;
}

const heldCredential = (hold: NativeDraftCapabilityHold) => loadNativeDraftMatch(hold);
const allFrames = () => MockWebSocket.opened.flatMap((socket) => frames(socket));

/**
 * Match m1, decided, as the server publishes it: the pairing's first seat plays
 * Full player 0 and its second Full player 1. Each seat's id and name come
 * from one identity by the Full player `attachment` gives it: the attached
 * seat's own, and `otherSeat` under the attachment's opponent name. The winner
 * is the seat Full player `fullWinner` plays.
 */
function settledView(
  attachment: Attachment,
  attached: { seat: number; name: string },
  otherSeat: number,
  fullWinner: 0 | 1,
): DraftPlayerView {
  const byPlayer: { seat: number; name: string }[] = [];
  byPlayer[attachment.yourPlayer] = attached;
  byPlayer[attachment.opponentPlayer] = { seat: otherSeat, name: attachment.opponentName };
  const pairing: PairingView = {
    round: 1, table: 1, seat_a: byPlayer[0]!.seat, name_a: byPlayer[0]!.name, seat_b: byPlayer[1]!.seat, name_b: byPlayer[1]!.name,
    match_id: "m1", status: "Complete", winner_seat: byPlayer[fullWinner]!.seat, score_a: null, score_b: null,
  };
  return legacyView({ status: "RoundComplete", current_round: 1, pairings: [pairing] });
}

/** A Traditional best-of-three view, and its first game's state. */
const bo3View = () => legacyView({
  status: "MatchInProgress", current_round: 1, kind: "Traditional", match_config: { match_type: "Bo3" },
} as Partial<DraftPlayerView>);
const bo3GameOne = () => buildGameState({ match_config: { match_type: "Bo3" }, game_number: 1 });

interface PlayingSeat {
  ws: MockWebSocket;
  hold: NativeDraftCapabilityHold;
  /** This seat's and the other seat's draft seats, and this seat's display name. */
  seat: number;
  otherSeat: number;
  name: string;
}

/** The created host (seat 0), playing match m1 on the game page, attached with its Full credential. */
async function hostPlaying(): Promise<PlayingSeat> {
  const ws = await createdSeat();
  push(ws, legacyView({ status: "MatchInProgress", current_round: 1 }));
  matchStarts(ws, "tok-host", "m1", FULL_KEY, { player_token: FULL_TOKEN });
  await waitFor(() => expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1"));
  await renderPage();
  fireEvent.click(screen.getByRole("button", { name: "Start Match" }));
  await waitFor(() => expect(pathname).toBe(GAME_M1));
  await playAnAction(ws, FULL_KEY);
  return { ws, hold: storedHold("tok-host"), seat: 0, otherSeat: 1, name: HOST_NAME };
}

/** A recovered guest (seat 3), playing game one of a Traditional best-of-three match m1, attached with its Full credential. */
async function guestPlayingBo3(): Promise<PlayingSeat> {
  await storedSeat("guest", SEAT, "tok-seat-3");
  await renderPage();
  const ws = await recoveredInMatch("tok-seat-3", { view: bo3View(), started: { player_token: FULL_TOKEN, state: bo3GameOne() } });
  fireEvent.click(await screen.findByRole("button", { name: "Start Match" }));
  await waitFor(() => expect(pathname).toBe(GAME_M1));
  // Reach: the game page is on the first game of a best-of-three match.
  await waitFor(() => expect(useGameStore.getState().gameState?.match_config?.match_type).toBe("Bo3"));
  expect(useGameStore.getState().gameState?.game_number).toBe(1);
  await playAnAction(ws, FULL_KEY);
  return { ws, hold: storedHold("tok-seat-3"), seat: SEAT, otherSeat: 0, name: GUEST_NAME };
}

/** The created host attached to match m1 with its Full credential, then reloaded: no seat held, the route not yet rendered. */
async function attachedThenReloaded(): Promise<NativeDraftCapabilityHold> {
  const ws = await createdSeat();
  push(ws, legacyView({ status: "MatchInProgress", current_round: 1 }));
  matchStarts(ws, "tok-host", "m1", FULL_KEY, { player_token: FULL_TOKEN });
  await waitFor(() => expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1"));
  const hold = storedHold("tok-host");
  await waitForCondition(async () => expect(await heldCredential(hold)).toEqual(CREDENTIAL));
  cleanup();
  await store().leave(true);
  MockWebSocket.last = null;
  return hold;
}

describe("a native match that ends by its terminal", () => {
  // The game-over buttons mount when the title's spring comes to rest, about a second by itself: the whole of the
  // default wait. These rows test what the terminal does, not the animation.
  afterEach(() => {
    MotionGlobalConfig.skipAnimations = false;
  });

  beforeEach(async () => {
    MotionGlobalConfig.skipAnimations = true;
    useMultiplayerStore.setState({ activePlayerId: null, playerNames: new Map(), playerAvatars: new Map() });
    await idbClear(createStore("phase-full-terminal", "phase-full-terminal"));
  });

  /** Whether any frame written on a socket `where` selects carries `credential`. */
  const sentAnywhere = (where: (socket: MockWebSocket) => boolean, credential: string) =>
    MockWebSocket.opened.filter(where).some((socket) => socket.send.mock.calls.some(([raw]) => (raw as string).includes(credential)));

  it.each([
    ["host, Bo1, the other seat's grace lapses", hostPlaying, "Opponent disconnected (grace period expired)"],
    ["guest, Bo3, the other seat's match concession", guestPlayingBo3, "Match conceded"],
  ] as const)("a native match that ends by its terminal alone shows its outcome and Back to Draft (%s)", async (
    _label, seated, reason,
  ) => {
    const { ws, hold } = await seated();
    // Reach: the seat plays m1, and its record holds the match's credential.
    expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1");
    await waitForCondition(async () => expect(await heldCredential(hold)).toEqual(CREDENTIAL));
    // An ability chooser open on a board object whose action the engine still publishes.
    const offered: ObjectAction = { type: "PassPriority" };
    act(() => {
      const live = useGameStore.getState().gameState!;
      useGameStore.setState({
        gameState: {
          ...live,
          objects: { ...live.objects, 7: buildGameObject({ id: 7, zone: "Battlefield", controller: 1, owner: 1 }) },
          battlefield: [...live.battlefield, 7],
        },
        legalActions: [{ type: "PassPriority" }],
        legalActionsByObject: { "7": [offered] },
      });
      useUiStore.getState().setPendingAbilityChoice({ objectId: 7, actions: [offered] });
    });
    // Reach: an open prompt and live legal actions before the terminal.
    expect(useUiStore.getState().pendingAbilityChoice).not.toBeNull();
    expect(useGameStore.getState().legalActions).not.toEqual([]);
    const finalView = gameStateFactory.gameOver(1).build();
    const opened = MockWebSocket.opened.length;

    receive(ws, "TerminalResult", { delivery: terminalDelivery(1, reason, { finalView }) });
    const { socket, request } = await terminalRequest(opened, "AckTerminalDelivery");
    expect(request.data).toEqual({ delivery_id: "del-1", credential: "cred-1" });
    receive(socket, "TerminalDeliveryAcknowledged", { delivery_id: "del-1" });
    await waitForCondition(async () => expect(await heldCredential(hold)).toBeNull());

    expect(await screen.findByText("VICTORY")).toBeInTheDocument();
    const back = await screen.findByRole("button", { name: "Back to Draft" });
    await waitFor(() => expect(back).not.toBeDisabled());
    expect(useUiStore.getState().pendingAbilityChoice).toBeNull();
    expect(useGameStore.getState().legalActions).toEqual([]);
    expect(useGameStore.getState().gameState).toEqual(finalView);
    fireEvent.click(back);
    await waitFor(() => expect(pathname).toBe("/draft-pod"));
    expect(store().transport).toBe("native");
    expect(ws.close).not.toHaveBeenCalled();
  });

  it("opens a board delivered in the old terminal format with Serra Angel's keyword origins unknown", async () => {
    const { ws } = await hostPlaying();
    const entry = readFileSync(resolve(repoRoot(), "crates/engine/tests/fixtures/integration_cards/s.jsonl"), "utf8")
      .split("\n").find((line) => line.startsWith('{"key":"serra angel",'));
    if (!entry) throw new Error("Serra Angel is missing from the integration card fixture");
    const { card } = JSON.parse(entry) as { card: { name: string; card_type: CardType; keywords: Keyword[] } };
    const serra = gameObjectFactory.creature(4, 4).onBattlefield().ownedBy(1).named(card.name)
      .withCost(["White", "White"], 3).colored("White")
      .params({ card_types: card.card_type, keywords: card.keywords, base_keywords: card.keywords }).build();
    const finalView = {
      ...gameStateFactory.withPlayers(0, 1).withObjects(serra).gameOver(1).build(),
      derived: { battlefield_keyword_badges: { [serra.id]: card.keywords } },
    };
    const opened = MockWebSocket.opened.length;

    receive(ws, "TerminalResult", { delivery: terminalDelivery(1, "Match conceded", { finalView }) });
    const { socket } = await terminalRequest(opened, "AckTerminalDelivery");
    receive(socket, "TerminalDeliveryAcknowledged", { delivery_id: "del-1" });

    fireEvent.click(await screen.findByRole("button", { name: "View Board" }));
    const trigger = await screen.findByRole("button", { name: "Keywords of Serra Angel" });
    expect(within(trigger).getByRole("img", { name: "Flying" }).firstElementChild)
      .toHaveAttribute("data-marker-shape", "diamond");
    expect(within(trigger).getByRole("img", { name: "Vigilance" }).firstElementChild)
      .toHaveAttribute("data-marker-shape", "diamond");
    fireEvent.click(trigger);
    const rows = within(screen.getByRole("dialog", { name: "Keywords of Serra Angel" })).getAllByRole("listitem");
    expect(rows.map((row) => row.textContent)).toEqual(["FlyingUnknown", "VigilanceUnknown"]);
  });

  it("a game ended by play is shown once and acknowledged", async () => {
    const { ws, hold } = await hostPlaying();
    receive(ws, "StateUpdate", { state: gameStateFactory.gameOver(1).build(), events: [], full_key: FULL_KEY });
    await waitFor(() => expect(useGameStore.getState().waitingFor?.type).toBe("GameOver"));
    const opened = MockWebSocket.opened.length;

    receive(ws, "TerminalResult", { delivery: terminalDelivery(1, "Life total") });
    const { socket } = await terminalRequest(opened, "AckTerminalDelivery");
    receive(socket, "TerminalDeliveryAcknowledged", { delivery_id: "del-1" });
    await waitForCondition(async () => expect(await heldCredential(hold)).toBeNull());

    expect(await screen.findAllByRole("button", { name: "Back to Draft" })).toHaveLength(1);
    expect(screen.getAllByText("VICTORY")).toHaveLength(1);
    expect(useGameStore.getState().waitingFor?.type).toBe("GameOver");
    // One terminal-only socket, the one acknowledgement.
    expect(MockWebSocket.opened).toHaveLength(opened + 1);
    expect(allFrames().filter(({ type }) => type === "AckTerminalDelivery")).toHaveLength(1);
  });

  it.each([
    ["guest, Traditional Bo3, game one", guestPlayingBo3, { seat_a: 0, name_a: "Bo", seat_b: 3, name_b: "Cara" }],
    ["host, Premier Bo1", hostPlaying, { seat_a: 1, name_a: "Bo", seat_b: 0, name_b: "Host" }],
  ] as const)("Concede in game one of a native match concedes the match and returns to the draft (%s)", async (
    _label, seated, identities,
  ) => {
    const { ws, seat, otherSeat, name } = await seated();
    const sentBefore = frames(ws).length;
    fireEvent.click(screen.getByRole("button", { name: "Game menu" }));
    fireEvent.click(await screen.findByRole("button", { name: "Concede" }));
    await waitFor(() => expect(frames(ws).slice(sentBefore).map(({ type }) => type)).toContain("ConcedeMatch"));
    expect(pathname).toBe(GAME_M1);

    // The server forfeits the whole match to the other seat and publishes the pairing.
    const opened = MockWebSocket.opened.length;
    receive(ws, "TerminalResult", { delivery: terminalDelivery(0, "Match conceded") });
    push(ws, settledView(ATTACHMENT, { seat, name }, otherSeat, 0));
    expect(await screen.findByText("DEFEAT")).toBeInTheDocument();
    const back = await screen.findByRole("button", { name: "Back to Draft" });
    await waitFor(() => expect(back).not.toBeDisabled());
    fireEvent.click(back);
    await waitFor(() => expect(pathname).toBe("/draft-pod"));
    expect(store().view?.pairings).toEqual([
      expect.objectContaining({ match_id: "m1", status: "Complete", winner_seat: otherSeat }),
    ]);
    // Each seat's id and name in the pairing are that seat's own.
    expect(store().view?.pairings[0]).toMatchObject(identities);
    // The press wrote the match's concession and no game action.
    expect(frames(ws).slice(sentBefore).filter(({ type }) => type === "ConcedeMatch" || type === "Action")
      .map(({ type }) => type)).toEqual(["ConcedeMatch"]);
    const { socket } = await terminalRequest(opened, "AckTerminalDelivery");
    receive(socket, "TerminalDeliveryAcknowledged", { delivery_id: "del-1" });
    expect(await expectStoredWinnerShown()).toMatchObject({ deliveryId: "del-1", display: { winner: 0 } });
  });

  it.each([
    ["Back to Draft after its socket closed", async (): Promise<NativeDraftCapabilityHold> => {
      const { ws, hold } = await hostPlaying();
      act(() => {
        ws.onclose?.();
      });
      expect(await screen.findByText("Connection lost")).toBeInTheDocument();
      MockWebSocket.last = null;
      fireEvent.click(screen.getByRole("button", { name: "Back to Draft" }));
      await waitFor(() => expect(pathname).toBe("/draft-pod?entry=native"));
      return hold;
    }],
    ["a reload", async (): Promise<NativeDraftCapabilityHold> => {
      const hold = await attachedThenReloaded();
      await renderPage();
      return hold;
    }],
    ["the draft menu's seat recovery", async (): Promise<NativeDraftCapabilityHold> => {
      const hold = await attachedThenReloaded();
      await renderPage("/draft");
      fireEvent.click(await screen.findByRole("button", { name: /Server-Hosted Pod/ }));
      return hold;
    }],
  ] as const)("a recovered seat retrieves the outcome its lost delivery carried (%s)", async (_label, lose) => {
    const hold = await lose();
    const reattach = await openSocket("ReconnectDraft");
    // Reach: the record held the match's credential before the reattach settled.
    await expect(heldCredential(hold)).resolves.toEqual(CREDENTIAL);
    const opened = MockWebSocket.opened.length;
    accept(reattach, "ReconnectDraft", {
      type: "Reconnected", data: { view: settledView(ATTACHMENT, { seat: 0, name: HOST_NAME }, 1, 0), stream_generation: 2 },
    });

    const { socket, request } = await terminalRequest(opened, "BootstrapTerminalDelivery");
    expect(request.data).toEqual({ request: { key: FULL_KEY, playerToken: FULL_TOKEN, requestId: expect.any(String) } });
    receive(socket, "TerminalBootstrapResult", { delivery: terminalDelivery(0, "Opponent disconnected (grace period expired)") });
    const { socket: ackSocket, request: ack } = await terminalRequest(opened + 1, "AckTerminalDelivery");
    await expect(loadFullTerminalDelivery(RECIPIENT, FULL_KEY)).resolves.toMatchObject({ deliveryId: "del-1", credential: "cred-1" });
    expect(ack.data).toEqual({ delivery_id: "del-1", credential: "cred-1" });
    receive(ackSocket, "TerminalDeliveryAcknowledged", { delivery_id: "del-1" });
    await waitForCondition(async () => expect(await heldCredential(hold)).toBeNull());
    // The pod page shows the view the server published after its settlement.
    expect(pathname).toBe("/draft-pod?entry=native");
    expect(store().view?.pairings).toEqual([expect.objectContaining({ match_id: "m1", status: "Complete", winner_seat: 1 })]);
    expect(await expectStoredWinnerShown()).toMatchObject({ deliveryId: "del-1", display: { winner: 0 } });
  });

  it("a match transition's reattach with no game retrieves the earlier match's retained outcome", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ status: "MatchInProgress", current_round: 1 }));
    matchStarts(ws, "tok-host", "m1", FULL_KEY, { player_token: FULL_TOKEN });
    await waitFor(() => expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1"));
    const hold = storedHold("tok-host");
    await waitForCondition(async () => expect(await heldCredential(hold)).toEqual(CREDENTIAL));
    const opened = MockWebSocket.opened.length;
    receive(ws, "TerminalResult", { delivery: terminalDelivery(1, "Match conceded") });
    const { socket } = await terminalRequest(opened, "AckTerminalDelivery");
    receive(socket, "Error", { message: "not acknowledged" });
    // Reach: the acknowledgement was refused; the delivery stays retained and the credential held.
    await waitFor(() => expect(socket.close).toHaveBeenCalled());
    await expect(loadFullTerminalDelivery(RECIPIENT, FULL_KEY)).resolves.toMatchObject({ deliveryId: "del-1" });
    await expect(heldCredential(hold)).resolves.toEqual(CREDENTIAL);

    // The next match's transition: its reattach settles with no game, then the attachment is refused.
    push(ws, legacyView({ status: "MatchInProgress", current_round: 2 }));
    receive(ws, "DraftMatchStart", {
      match_id: "m2", round: 2, game_code: FULL_KEY_M2.game_code, full_key: FULL_KEY_M2,
      player_token: "tok-host", your_player: 1, opponent_name: "Bo", opponent_player: 0,
    });
    const next = MockWebSocket.opened.length;
    accept(ws, "ReconnectDraft", {
      type: "Reconnected", data: { view: legacyView({ status: "MatchInProgress", current_round: 2 }), stream_generation: 2 },
    });
    receive(ws, "RequestRejected", { reason: "Draft match is no longer active" });

    const { socket: read, request } = await terminalRequest(next, "ReadTerminalResult");
    expect(request.data).toEqual({ credential: "cred-1" });
    receive(read, "TerminalResult", { delivery: terminalDelivery(1, "Match conceded") });
    const { socket: ack } = await terminalRequest(next + 1, "AckTerminalDelivery");
    receive(ack, "TerminalDeliveryAcknowledged", { delivery_id: "del-1" });
    await waitForCondition(async () => expect(await heldCredential(hold)).toBeNull());
  });

  describe("a retrieval keeps or releases the credential by the server's answer", () => {
    /** The reloaded seat's reattach, settled with no game; returns its hold and the next socket's index. */
    async function reattachedWithNoGame(): Promise<{ hold: NativeDraftCapabilityHold; opened: number }> {
      const hold = await attachedThenReloaded();
      await renderPage();
      const reattach = await openSocket("ReconnectDraft");
      const opened = MockWebSocket.opened.length;
      accept(reattach, "ReconnectDraft", {
        type: "Reconnected", data: { view: settledView(ATTACHMENT, { seat: 0, name: HOST_NAME }, 1, 0), stream_generation: 2 },
      });
      return { hold, opened };
    }

    /**
     * The reloaded seat's reattach, answered as the server answers a return its
     * match refused after the grace: the pod's view with the match still in
     * progress, then the server's refusal; the bootstrap asked with the held
     * credential answers no delivery, since no terminal has committed yet.
     */
    async function refusedAfterTheGraceAndAnsweredNone(): Promise<NativeDraftCapabilityHold> {
      const hold = await attachedThenReloaded();
      await renderPage();
      const reattach = await openSocket("ReconnectDraft");
      const opened = MockWebSocket.opened.length;
      accept(reattach, "ReconnectDraft", {
        type: "Reconnected", data: { view: legacyView({ status: "MatchInProgress", current_round: 1 }), stream_generation: 2 },
      });
      receive(reattach, "RequestRejected", { reason: "Reconnect grace period expired" });
      const { socket, request } = await terminalRequest(opened, "BootstrapTerminalDelivery");
      // Reach: the refused reattach asked with the held match's key and credential.
      expect(request.data).toEqual({ request: { key: FULL_KEY, playerToken: FULL_TOKEN, requestId: expect.any(String) } });
      receive(socket, "TerminalBootstrapResult", {});
      await waitFor(() => expect(socket.close).toHaveBeenCalled());
      return hold;
    }

    /**
     * A later reload whose reattach settles with no game and `view`; returns the
     * bootstrap it asks on its own socket, and that socket's index.
     */
    async function reloadedWithNoGame(
      view: DraftPlayerView,
      generation: number,
    ): Promise<{ socket: MockWebSocket; request: Frame; opened: number }> {
      cleanup();
      await store().leave(true);
      MockWebSocket.last = null;
      await renderPage();
      const again = await openSocket("ReconnectDraft");
      const opened = MockWebSocket.opened.length;
      accept(again, "ReconnectDraft", { type: "Reconnected", data: { view, stream_generation: generation } });
      return { ...await terminalRequest(opened, "BootstrapTerminalDelivery"), opened };
    }

    it("keeps it through an empty answer to a return refused after its grace, and a later reattach after the commit retrieves and acknowledges the result", async () => {
      const hold = await refusedAfterTheGraceAndAnsweredNone();

      // The grace sweep commits the result; the seat's next reattach finds the pairing settled.
      const { socket, request, opened } = await reloadedWithNoGame(settledView(ATTACHMENT, { seat: 0, name: HOST_NAME }, 1, 0), 3);
      expect(request.data).toEqual({ request: { key: FULL_KEY, playerToken: FULL_TOKEN, requestId: expect.any(String) } });
      await expect(heldCredential(hold)).resolves.toEqual(CREDENTIAL);
      expect(allFrames().filter(({ type }) => type === "AckTerminalDelivery")).toEqual([]);

      receive(socket, "TerminalBootstrapResult", { delivery: terminalDelivery(0, "Opponent disconnected (grace period expired)") });
      const { socket: ackSocket, request: ack } = await terminalRequest(opened + 1, "AckTerminalDelivery");
      expect(ack.data).toEqual({ delivery_id: "del-1", credential: "cred-1" });
      await expect(loadFullTerminalDelivery(RECIPIENT, FULL_KEY)).resolves.toMatchObject({ deliveryId: "del-1", credential: "cred-1" });
      receive(ackSocket, "TerminalDeliveryAcknowledged", { delivery_id: "del-1" });
      await waitForCondition(async () => expect(await heldCredential(hold)).toBeNull());
      // One socket for the bootstrap and one for its acknowledgement.
      expect(MockWebSocket.opened).toHaveLength(opened + 2);
      expect(allFrames().filter(({ type }) => type === "AckTerminalDelivery")).toHaveLength(1);

      // The pod page shows the settled pairing.
      expect(pathname).toBe("/draft-pod?entry=native");
      expect(store().view?.pairings).toEqual([expect.objectContaining({ match_id: "m1", status: "Complete", winner_seat: 1 })]);
      // The stored terminal's Full winner plays the seat the pairing names.
      expect(await expectStoredWinnerShown()).toMatchObject({ deliveryId: "del-1", display: { winner: 0 } });
    });

    it("a later reattach that attaches the next match's game replaces it at that install and asks nothing", async () => {
      const hold = await refusedAfterTheGraceAndAnsweredNone();
      const { socket, request } = await reloadedWithNoGame(legacyView({ status: "MatchInProgress", current_round: 1 }), 3);
      expect(request.data).toEqual({ request: { key: FULL_KEY, playerToken: FULL_TOKEN, requestId: expect.any(String) } });
      await expect(heldCredential(hold)).resolves.toEqual(CREDENTIAL);
      receive(socket, "TerminalBootstrapResult", {});
      await waitFor(() => expect(socket.close).toHaveBeenCalled());

      // The seat's next match starts before any result was retrieved.
      cleanup();
      await store().leave(true);
      MockWebSocket.last = null;
      await renderPage();
      const next = await openSocket("ReconnectDraft");
      const attachedSockets = MockWebSocket.opened.length;
      matchStarts(next, "tok-host", "m2", FULL_KEY_M2, { player_token: "full-seat-token-m2" });
      accept(next, "ReconnectDraft", {
        type: "Reconnected", data: { view: legacyView({ status: "MatchInProgress", current_round: 2 }), stream_generation: 4 },
      });
      await waitFor(() => expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m2"));
      await waitForCondition(async () => expect(await heldCredential(hold)).toEqual({ fullKey: FULL_KEY_M2, fullToken: "full-seat-token-m2" }));
      await act(async () => {
        for (let turn = 0; turn < 20; turn += 1) await Promise.resolve();
      });
      // No terminal-only socket was opened: a bootstrap would open one before writing its request.
      expect(MockWebSocket.opened).toHaveLength(attachedSockets);
    });

    it("the seat's leave ends its record, and the credential with it", async () => {
      const hold = await refusedAfterTheGraceAndAnsweredNone();
      const { socket, request } = await reloadedWithNoGame(legacyView({ status: "MatchInProgress", current_round: 1 }), 3);
      expect(request.data).toEqual({ request: { key: FULL_KEY, playerToken: FULL_TOKEN, requestId: expect.any(String) } });
      await expect(heldCredential(hold)).resolves.toEqual(CREDENTIAL);
      receive(socket, "TerminalBootstrapResult", {});
      await waitFor(() => expect(socket.close).toHaveBeenCalled());

      await store().leave();
      await expect(heldCredential(hold)).resolves.toBeNull();
    });

    it("keeps it when the bootstrap's socket closes before a reply, and a later reattach asks again", async () => {
      const { hold, opened } = await reattachedWithNoGame();
      const { socket } = await terminalRequest(opened, "BootstrapTerminalDelivery");
      act(() => {
        socket.onclose?.();
      });
      await expect(heldCredential(hold)).resolves.toEqual(CREDENTIAL);
      // No acknowledgement's socket followed the bootstrap's.
      expect(MockWebSocket.opened).toHaveLength(opened + 1);

      // A later reattach asks again with the same credential.
      cleanup();
      await store().leave(true);
      MockWebSocket.last = null;
      await renderPage();
      const again = await openSocket("ReconnectDraft");
      const reopened = MockWebSocket.opened.length;
      accept(again, "ReconnectDraft", {
        type: "Reconnected", data: { view: settledView(ATTACHMENT, { seat: 0, name: HOST_NAME }, 1, 0), stream_generation: 3 },
      });
      const { socket: retry, request } = await terminalRequest(reopened, "BootstrapTerminalDelivery");
      expect(request.data).toEqual({ request: { key: FULL_KEY, playerToken: FULL_TOKEN, requestId: expect.any(String) } });
      expect(allFrames().filter(({ type }) => type === "AckTerminalDelivery")).toEqual([]);
      receive(retry, "TerminalBootstrapResult", {});
      await waitFor(() => expect(retry.close).toHaveBeenCalled());

      // That answer of none keeps it too: the next reattach asks once more.
      const { request: third } = await reloadedWithNoGame(settledView(ATTACHMENT, { seat: 0, name: HOST_NAME }, 1, 0), 4);
      expect(third.data).toEqual({ request: { key: FULL_KEY, playerToken: FULL_TOKEN, requestId: expect.any(String) } });
      await expect(heldCredential(hold)).resolves.toEqual(CREDENTIAL);
      expect(allFrames().filter(({ type }) => type === "AckTerminalDelivery")).toEqual([]);
    });

    it("asks nothing when the reattach attaches the held match's game", async () => {
      const hold = await attachedThenReloaded();
      await renderPage();
      const reattach = await openSocket("ReconnectDraft");
      const attachedSockets = MockWebSocket.opened.length;
      // Reach: the record holds the credential the reattach finds.
      await expect(heldCredential(hold)).resolves.toEqual(CREDENTIAL);
      const reads: IDBRequest[] = [];
      const read = IDBObjectStore.prototype.get;
      vi.spyOn(IDBObjectStore.prototype, "get").mockImplementation(function (this: IDBObjectStore, key: IDBValidKey | IDBKeyRange) {
        const request = read.call(this, key);
        if (key === `phase-native-draft-capability:${hold.capabilityId}`) reads.push(request);
        return request;
      });
      matchStarts(reattach, "tok-host", "m1", FULL_KEY, { player_token: FULL_TOKEN });
      accept(reattach, "ReconnectDraft", {
        type: "Reconnected", data: { view: legacyView({ status: "MatchInProgress", current_round: 1 }), stream_generation: 2 },
      });
      await waitFor(() => expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1"));
      // Reach: the install's bind and the retrieval each read the record, and the terminal store was read after them.
      await waitForCondition(() => expect(reads.filter((request) => request.readyState === "done").length).toBeGreaterThanOrEqual(2));
      await loadFullTerminalDelivery(RECIPIENT, FULL_KEY);
      await act(async () => {
        for (let turn = 0; turn < 20; turn += 1) await Promise.resolve();
      });
      // No terminal-only socket was opened: a bootstrap would open one before writing its request.
      expect(MockWebSocket.opened).toHaveLength(attachedSockets);
      await expect(heldCredential(hold)).resolves.toEqual(CREDENTIAL);
    });
  });

  describe("a delivery another endpoint retained under the held key", () => {
    const atOther = (socket: MockWebSocket) => socket.url === OTHER_ENDPOINT;
    const notAtOther = (socket: MockWebSocket) => socket.url !== OTHER_ENDPOINT;

    it("a delivery another endpoint retained under the held key is never sent, and the seat asks its own endpoint", async () => {
      // In the past: the other endpoint's own recovery retained its delivery under the held key.
      const other = await otherSeatRecovery(OTHER_ENDPOINT, "other-token");
      await other.finish();
      const hold = await attachedThenReloaded();
      await renderPage();
      const reattach = await openSocket("ReconnectDraft");
      const opened = MockWebSocket.opened.length;
      accept(reattach, "ReconnectDraft", {
        type: "Reconnected", data: { view: settledView(ATTACHMENT, { seat: 0, name: HOST_NAME }, 1, 0), stream_generation: 2 },
      });

      const { socket, request } = await firstRequest(opened);
      expect(sentAnywhere(notAtOther, "cred-other")).toBe(false);

      // Reach: the other endpoint was sent its own credential, and the seat asked its own endpoint with its held credential.
      expect(sentAnywhere(atOther, "cred-other")).toBe(true);
      expect(socket.url).toBe(ENDPOINT);
      expect(request).toEqual({
        type: "BootstrapTerminalDelivery",
        data: { request: { key: FULL_KEY, playerToken: FULL_TOKEN, requestId: expect.any(String) } },
      });
      receive(socket, "TerminalBootstrapResult", { delivery: terminalDelivery(0, "Opponent disconnected (grace period expired)") });
      const { socket: ackSocket, request: ack } = await terminalRequest(opened + 1, "AckTerminalDelivery");
      expect(ackSocket.url).toBe(ENDPOINT);
      expect(ack.data).toEqual({ delivery_id: "del-1", credential: "cred-1" });
      receive(ackSocket, "TerminalDeliveryAcknowledged", { delivery_id: "del-1" });
      await waitForCondition(async () => expect(await heldCredential(hold)).toBeNull());
      await expect(loadFullTerminalDelivery(OTHER_RECIPIENT, FULL_KEY)).resolves.toMatchObject({ deliveryId: "del-other" });
      expect(await expectStoredWinnerShown()).toMatchObject({ deliveryId: "del-1", display: { winner: 0 } });
      expect(sentAnywhere(notAtOther, "cred-other")).toBe(false);
    });

    it("with deliveries from two endpoints under one key, the seat reads and acknowledges its own endpoint's", async () => {
      const ws = await createdSeat();
      push(ws, legacyView({ status: "MatchInProgress", current_round: 1 }));
      matchStarts(ws, "tok-host", "m1", FULL_KEY, { player_token: FULL_TOKEN });
      await waitFor(() => expect(store().nativeMatchSeat?.gameId).toBe("draft-match-m1"));
      const hold = storedHold("tok-host");
      await waitForCondition(async () => expect(await heldCredential(hold)).toEqual(CREDENTIAL));
      const delivered = MockWebSocket.opened.length;
      receive(ws, "TerminalResult", { delivery: terminalDelivery(1, "Match conceded") });
      // Reach: the delivery was retained, since its acknowledgement's socket opened, and the acknowledgement was refused.
      const { socket: refused } = await terminalRequest(delivered, "AckTerminalDelivery");
      receive(refused, "Error", { message: "not acknowledged" });
      await waitFor(() => expect(refused.close).toHaveBeenCalled());
      await expect(heldCredential(hold)).resolves.toEqual(CREDENTIAL);

      // Then the other endpoint's own recovery of the same key runs to its first request.
      const other = await otherSeatRecovery(OTHER_ENDPOINT, "other-token");
      expect(sentAnywhere(atOther, "cred-1")).toBe(false);
      // Reach: it took the other endpoint's path for a result it does not hold.
      expect(other.request).toEqual({
        type: "BootstrapTerminalDelivery",
        data: { request: { key: FULL_KEY, playerToken: "other-token", requestId: expect.any(String) } },
      });
      await other.finish();

      // A reload whose reattach settles with no game.
      cleanup();
      await store().leave(true);
      MockWebSocket.last = null;
      await renderPage();
      const reattach = await openSocket("ReconnectDraft");
      const opened = MockWebSocket.opened.length;
      accept(reattach, "ReconnectDraft", {
        type: "Reconnected", data: { view: settledView(ATTACHMENT, { seat: 0, name: HOST_NAME }, 1, 1), stream_generation: 2 },
      });
      const { socket: read, request } = await firstRequest(opened);
      expect(read.url).toBe(ENDPOINT);
      expect(request).toEqual({ type: "ReadTerminalResult", data: { credential: "cred-1" } });
      receive(read, "TerminalResult", { delivery: terminalDelivery(1, "Match conceded") });
      const { socket: ackSocket, request: ack } = await terminalRequest(opened + 1, "AckTerminalDelivery");
      expect(ackSocket.url).toBe(ENDPOINT);
      expect(ack.data).toEqual({ delivery_id: "del-1", credential: "cred-1" });
      receive(ackSocket, "TerminalDeliveryAcknowledged", { delivery_id: "del-1" });
      await waitForCondition(async () => expect(await heldCredential(hold)).toBeNull());

      expect(sentAnywhere(notAtOther, "cred-other")).toBe(false);
      expect(sentAnywhere(atOther, "cred-1")).toBe(false);
      await expect(loadFullTerminalDelivery(OTHER_RECIPIENT, FULL_KEY)).resolves.toMatchObject({ deliveryId: "del-other" });
      expect(await expectStoredWinnerShown()).toMatchObject({ deliveryId: "del-1", display: { winner: 1 } });
    });
  });

  describe("two seats of one match in one browser", () => {
    /** The other seat's live tab, when the row opened one; ended after each row. */
    let adapterA: ServerDraftAdapter | null = null;

    afterEach(() => {
      adapterA?.dispose();
      adapterA = null;
    });

    it("each seat retains and acknowledges only its own result, and a reloaded seat asks its server with its own token", async () => {
      // The host's live tab: a seat of its own, attached to m1 as Full player 1 with its own Full token.
      MockWebSocket.last = null;
      const tabA = new ServerDraftAdapter(ENDPOINT);
      adapterA = tabA;
      const eventsA: ServerDraftAdapterEvent[] = [];
      tabA.onEvent((event) => {
        eventsA.push(event);
      });
      const acknowledgedA = () => eventsA.filter((event) => event.type === "terminalAcknowledged");
      const creating = tabA.createDraft({
        displayName: HOST_NAME, setCodes: ["TST"], kind: "Premier", public: false,
        tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
      });
      const wsA = await openSocket("CreateDraftWithSettings");
      accept(wsA, "CreateDraftWithSettings", {
        type: "Created", data: { draft_code: "NAT001", player_token: "tok-host", seat_index: 0, stream_generation: 1 },
      });
      await creating;
      matchStarts(wsA, "tok-host", "m1", FULL_KEY, { player_token: FULL_TOKEN_A }, {
        yourPlayer: 1, opponentPlayer: 0, opponentName: GUEST_NAME,
      });
      // Reach: the host's tab holds its own Full credential.
      const credentialA = { fullKey: FULL_KEY, fullToken: FULL_TOKEN_A };
      expect(tabA.currentMatchCredential).toEqual(credentialA);
      MockWebSocket.last = null;

      // The guest's page: its stored seat recovers into m1 as Full player 0 with its own Full token.
      const attachmentB: Attachment = { yourPlayer: 0, opponentPlayer: 1, opponentName: HOST_NAME };
      const credentialB = { fullKey: FULL_KEY, fullToken: FULL_TOKEN_B };
      await storedSeat("guest", SEAT, "tok-seat-3");
      await renderPage();
      await recoveredInMatch("tok-seat-3", { attachment: attachmentB, started: { player_token: FULL_TOKEN_B } });
      const holdB = storedHold("tok-seat-3");
      // Reach: the guest holds its own credential on its page's adapter, not the host's tab.
      await waitForCondition(async () => expect(await heldCredential(holdB)).toEqual(credentialB));
      expect(seatAdapter()).not.toBe(tabA);
      // The guest's page reloads.
      cleanup();
      await store().leave(true);
      MockWebSocket.last = null;
      // Reach: the reload left the host's tab attached.
      expect(tabA.currentMatchCredential).toEqual(credentialA);

      // The match's terminal: the host's tab receives its own delivery live and acknowledges it.
      const deliveredA = MockWebSocket.opened.length;
      receive(wsA, "TerminalResult", {
        delivery: terminalDelivery(0, "Match conceded", { deliveryId: "del-a", credential: "cred-a" }),
      });
      const { socket: ackA, request: ackRequestA } = await terminalRequest(deliveredA, "AckTerminalDelivery");
      expect(ackA.url).toBe(ENDPOINT);
      expect(ackRequestA.data).toEqual({ delivery_id: "del-a", credential: "cred-a" });
      // Reach: the host's tab is released only by the reply to its own acknowledgement.
      expect(acknowledgedA()).toEqual([]);
      receive(ackA, "TerminalDeliveryAcknowledged", { delivery_id: "del-a" });
      await waitForCondition(() => expect(acknowledgedA()).toHaveLength(1));
      expect(acknowledgedA()).toEqual([{ type: "terminalAcknowledged", fullKey: FULL_KEY }]);

      // The guest's page renders again; its reattach settles with no game.
      MockWebSocket.last = null;
      await renderPage();
      const reattach = await openSocket("ReconnectDraft");
      const fromReattach = MockWebSocket.opened.indexOf(reattach);
      const fromGuest = (socket: MockWebSocket) => MockWebSocket.opened.indexOf(socket) >= fromReattach;
      const opened = MockWebSocket.opened.length;
      accept(reattach, "ReconnectDraft", {
        type: "Reconnected",
        data: { view: settledView(attachmentB, { seat: SEAT, name: GUEST_NAME }, 0, 0), stream_generation: 3 },
      });

      const { socket, request } = await firstRequest(opened);
      expect(sentAnywhere(fromGuest, "cred-a")).toBe(false);

      // Reach: the host's own acknowledgement carried its credential, and the guest asked its server with its own token.
      expect(sentAnywhere((written) => written === ackA, "cred-a")).toBe(true);
      expect(socket.url).toBe(ENDPOINT);
      expect(request).toEqual({
        type: "BootstrapTerminalDelivery",
        data: { request: { key: FULL_KEY, playerToken: FULL_TOKEN_B, requestId: expect.any(String) } },
      });
      receive(socket, "TerminalBootstrapResult", {
        delivery: terminalDelivery(0, "Match conceded", { deliveryId: "del-b", credential: "cred-b" }),
      });
      const { socket: ackB, request: ackRequestB } = await terminalRequest(opened + 1, "AckTerminalDelivery");
      expect(ackB.url).toBe(ENDPOINT);
      expect(ackRequestB.data).toEqual({ delivery_id: "del-b", credential: "cred-b" });
      // The guest's credential is held until the reply to its own acknowledgement.
      await expect(heldCredential(holdB)).resolves.toEqual(credentialB);
      receive(ackB, "TerminalDeliveryAcknowledged", { delivery_id: "del-b" });
      await waitForCondition(async () => expect(await heldCredential(holdB)).toBeNull());

      await expect(loadFullTerminalDelivery({ endpoint: ENDPOINT, playerToken: FULL_TOKEN_A }, FULL_KEY))
        .resolves.toMatchObject({ deliveryId: "del-a" });
      await expect(loadFullTerminalDelivery({ endpoint: ENDPOINT, playerToken: FULL_TOKEN_B }, FULL_KEY))
        .resolves.toMatchObject({ deliveryId: "del-b" });
      expect(sentAnywhere(fromGuest, "cred-a")).toBe(false);
    });

    it("a seat's live result is retained and acknowledged beside another seat's under the same server and key", async () => {
      const { ws, hold } = await hostPlaying();
      // In the past: the other seat's own recovery retained its delivery under the held key at this server.
      const firstOther = MockWebSocket.opened.length;
      const other = await otherSeatRecovery(ENDPOINT, "other-seat-token");
      await other.finish();
      const otherSockets = MockWebSocket.opened.slice(firstOther);
      const atOtherSeat = (socket: MockWebSocket) => otherSockets.includes(socket);
      // Reach: the other seat was sent its own credential, and the host still holds its own.
      expect(sentAnywhere(atOtherSeat, "cred-other")).toBe(true);
      await expect(heldCredential(hold)).resolves.toEqual(CREDENTIAL);

      const delivered = MockWebSocket.opened.length;
      receive(ws, "TerminalResult", { delivery: terminalDelivery(1, "Match conceded") });
      const { socket, request } = await terminalRequest(delivered, "AckTerminalDelivery");
      expect(socket.url).toBe(ENDPOINT);
      expect(request.data).toEqual({ delivery_id: "del-1", credential: "cred-1" });
      // The host's credential is held until the reply to its own acknowledgement.
      await expect(heldCredential(hold)).resolves.toEqual(CREDENTIAL);
      receive(socket, "TerminalDeliveryAcknowledged", { delivery_id: "del-1" });
      await waitForCondition(async () => expect(await heldCredential(hold)).toBeNull());

      expect(sentAnywhere((written) => !atOtherSeat(written), "cred-other")).toBe(false);
      await expect(loadFullTerminalDelivery({ endpoint: ENDPOINT, playerToken: "other-seat-token" }, FULL_KEY))
        .resolves.toMatchObject({ deliveryId: "del-other" });
    });
  });
});

describe("a restored pod the server refuses", () => {
  it.each([
    ["host", 0, "tok-host"],
    ["guest", SEAT, "tok-seat-3"],
  ] as const)("a seat whose restored pod the server refuses sees why and keeps its seat (%s)", async (
    participant, seatIndex, playerToken,
  ) => {
    await storedSeat(participant, seatIndex, playerToken);
    await renderPage();
    const ws = await openSocket("ReconnectDraft");
    // Reach: the reattach carried the stored seat's draft token.
    expect(frames(ws).find(({ type }) => type === "ReconnectDraft")?.data?.player_token).toBe(playerToken);
    const reason = serverReason("NATIVE_LAUNCH_UNSERVED");
    receive(ws, "DraftCommandRefused", {
      request_id: lastRequestId(ws, "ReconnectDraft"),
      refusal: { type: "Rejected", data: { reason } },
    });

    expect(await screen.findByText(reason)).toBeInTheDocument();
    expect(store().transport).toBeNull();
    const active = inspectActiveNativeDraft();
    expect(active.type).toBe("present");
    if (active.type !== "present") return;
    await expect(loadNativeDraftCapability(active.pointer)).resolves.toMatchObject({ type: "present" });

    fireEvent.click(screen.getByRole("button", { name: "Back" }));
    await waitFor(() => expect(pathname).toBe("/"));
    expect(inspectActiveNativeDraft().type).toBe("present");

    // A later entry asks again.
    MockWebSocket.last = null;
    act(() => navigateTo("/draft-pod?entry=native"));
    const again = await openSocket("ReconnectDraft");
    expect(again).not.toBe(ws);
    expect(frames(again).filter(({ type }) => type === "ReconnectDraft")).toHaveLength(1);
  });
});
