import "fake-indexeddb/auto";
import { readFileSync } from "node:fs";
import { resolve } from "node:path";
import { act, cleanup, fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { clear as idbClear } from "idb-keyval";
import type { ReactNode } from "react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

/*
 * A server-hosted pod's creator on the real page: the real `DraftPodPage`,
 * `DraftPodLobby` and `HostControls`, the real lifecycle and pod stores,
 * storage on fake-indexeddb, and the real `ServerDraftAdapter` over a scripted
 * socket (the module boundary only records each instance). The compact rows
 * also render the real `AppShell` around the page. The doubles, each stated
 * here:
 * - the shared engine answers no codec session, and deck art decoration finds
 *   no printings;
 * - `fetch` never settles, so card images stay on their name placeholder;
 * - the page chrome: `ScreenChrome` renders nothing, `MenuShell` its children;
 * - the shell's leaves that read the network or the device (changelog, scene
 *   particles, the What's New modal, the card-data bar, the fixed chrome
 *   controls, the rail, the tab bar and the social bar) render stand-ins.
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

vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));
vi.mock("../../components/menu/MenuShell", () => ({
  MenuShell: ({ children }: { children: ReactNode }) => <>{children}</>,
}));

vi.mock("../../hooks/useChangelog", () => ({
  useChangelog: () => ({ hasUnread: false, entries: [], loading: false, failed: false, openAndLoad: vi.fn() }),
}));
vi.mock("../../components/menu/MenuParticles", () => ({ SceneParticles: () => null }));
vi.mock("../../components/modal/WhatsNewModal", () => ({ WhatsNewModal: () => null }));
vi.mock("../../components/chrome/CardDataLoadingBar", () => ({ CardDataLoadingBar: () => null }));
vi.mock("../../components/chrome/ChromeControls", () => ({ ChromeControls: () => <div data-testid="chrome-controls" /> }));
vi.mock("../../components/chrome/Rail", () => ({ Rail: () => <nav aria-label="Desktop navigation" /> }));
vi.mock("../../components/chrome/TabBar", () => ({ TabBar: () => <nav aria-label="Mobile navigation" /> }));
vi.mock("../../components/chrome/SocialBar", () => ({ SocialBar: () => <div data-testid="social-bar" /> }));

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

import type {
  DraftCardInstance, DraftPlayerView, FifoPausedState, FifoPlayerView, FifoPromptId, PairingView, SeatPublicView,
} from "../../adapter/draft-adapter";
import { EMPTY_DRAFT_POOL_GROUPS } from "../../adapter/draft-adapter";
import { repoRoot } from "../../adapter/__tests__/rustEnumVariants";
import type { NativeDraftReadings, OverrideOffer } from "../../adapter/server-draft-adapter";
import { PROTOCOL_VERSION } from "../../adapter/ws-adapter";
import { AppShell } from "../../components/chrome/AppShell";
import { getDraftStore, loadPendingNativeDraftCommand } from "../../services/draftPersistence";
import { useConnectivityStore } from "../../stores/connectivityStore";
import { useDraftPodStore } from "../../stores/draftPodStore";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";
import { DraftPodPage } from "../DraftPodPage";

const ENDPOINT = "wss://native.example/ws";
const SESSION = "native-session-1";

const store = () => useMultiplayerDraftStore.getState();

/** The created host's seat, as its saved commands are keyed. */
const HOST_SEAT = { endpoint: ENDPOINT, draftCode: "NAT001", seatIndex: 0, playerToken: "tok-host" };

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

function draftActions(ws: MockWebSocket): unknown[] {
  return frames(ws).filter(({ type }) => type === "DraftAction").map(({ data }) => data?.action);
}

/**
 * The action of the `index`th draft action written on `ws`: written under
 * `generation`, and saved for `seat` as the exact text written, all before any
 * reply.
 */
async function sentUnder(
  ws: MockWebSocket,
  seat: typeof HOST_SEAT,
  index: number,
  generation: number,
): Promise<unknown> {
  const texts = () => ws.send.mock.calls
    .map(([raw]) => raw as string)
    .filter((raw) => (JSON.parse(raw) as Frame).type === "DraftAction");
  await waitFor(() => expect(texts().length).toBeGreaterThan(index));
  const text = texts()[index]!;
  const frame = JSON.parse(text) as Frame;
  expect(frame.data?.stream_generation).toBe(generation);
  const loaded = await loadPendingNativeDraftCommand(seat);
  expect(loaded.type === "present" ? loaded.record.frame : null).toBe(text);
  return frame.data?.action;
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

function applied(
  ws: MockWebSocket,
  view: DraftPlayerView,
  readings?: NativeDraftReadings,
  promptId: FifoPromptId | null = null,
): void {
  accept(ws, "DraftAction", { type: "Applied", data: { prompt_id: promptId, view, ...(readings ? { readings } : {}) } });
}

function refused(ws: MockWebSocket, reason: string): void {
  receive(ws, "DraftCommandRefused", {
    request_id: lastRequestId(ws, "DraftAction"),
    refusal: { type: "Rejected", data: { reason } },
  });
}

function push(ws: MockWebSocket, view: DraftPlayerView, readings?: NativeDraftReadings): void {
  receive(ws, "DraftStateUpdate", { view, ...(readings ? { readings } : {}) });
}

/**
 * Readings as the server publishes them beside a view: offers on the host's
 * seat alone, with each offered pairing's results and the round an Advance
 * would open where the server takes one.
 */
function readingsOf(
  filled: number[],
  start: NativeDraftReadings["start"]["start"],
  replace?: number[],
  results: OverrideOffer[] = [],
  advance?: number,
): NativeDraftReadings {
  return {
    start: { filled_seats: filled, start },
    ...(replace === undefined ? {} : {
      host_offers: {
        replace_seats: replace,
        override_matches: results.map(({ match_id }) => match_id),
        override_results: results,
        ...(advance === undefined ? {} : { advance_round: advance }),
      },
    }),
  };
}

/** The host's offers after the lobby. */
function offers(replace: number[], results: OverrideOffer[] = [], advance?: number): NativeDraftReadings {
  return readingsOf([], "PastLobby", replace, results, advance);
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

/** A server-core constant's text, read from the Rust source. */
function serverReason(name: string): string {
  const source = readFileSync(resolve(repoRoot(), "crates/server-core/src/draft_session.rs"), "utf8");
  const match = new RegExp(`pub const ${name}: &str =\\s*"([^"]*)";`).exec(source);
  if (!match) throw new Error(`${name} was not found in draft_session.rs`);
  return match[1]!;
}

// ── Views ─────────────────────────────────────────────────────────────

function card(instanceId: string, name: string): DraftCardInstance {
  return {
    instance_id: instanceId, name, set_code: "TST", collector_number: instanceId,
    rarity: "common", colors: [], cmc: 2, type_line: "Creature",
  };
}

const ALPHA = card("alpha", "Alpha Card");
const BETA = card("beta", "Beta Card");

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

/** A bot seat: core names a replaced seat "Seat N" and reports it connected. */
function bot(seatIndex: number): SeatPublicView {
  return seat(seatIndex, `Seat ${seatIndex + 1}`, { is_bot: true, connected: true });
}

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

/** A complete FIFO view for `viewer`, spelled as core publishes it. */
function fifoView(options: {
  revision: number;
  viewer: number;
  seats: SeatPublicView[];
  status?: DraftPlayerView["status"];
  generation?: number | null;
  paused?: FifoPausedState | null;
  pool?: DraftCardInstance[];
}): DraftPlayerView {
  const generation = options.generation === undefined ? 3 : options.generation;
  const promptId: FifoPromptId | null = generation === null
    ? null
    : { session_id: SESSION, seat: options.viewer, generation };
  const fifo: FifoPlayerView = {
    state: { session_id: SESSION, revision: options.revision, paused: options.paused ?? null, review_clock: null },
    progress: { completed_steps: 0, round_completed_steps: 0 },
    queue_count: generation === null ? 0 : 1,
    head: generation === null ? null : { pack_id: 7, opening_seat: options.viewer, round: 1, original_size: 14 },
    prompt_id: promptId,
    requirements: { picks: 1, burns: 0 },
    effects: null,
    clock: null,
  };
  return {
    ...legacyView({
      status: options.status ?? "Drafting",
      seats: options.seats,
      pool: options.pool ?? [],
      current_pack: generation === null ? null : [ALPHA, BETA],
      deck_submission_open: options.status === "Deckbuilding" ? true : undefined,
    }),
    flow: "FifoAsync",
    fifo,
  } as DraftPlayerView;
}

function pairing(matchId: string, a: SeatPublicView, b: SeatPublicView): PairingView {
  return {
    round: 1, table: 1, seat_a: a.seat_index, name_a: a.display_name, seat_b: b.seat_index, name_b: b.display_name,
    match_id: matchId, status: "Pending", winner_seat: null, score_a: null, score_b: null,
  };
}

// ── Seats and the page ────────────────────────────────────────────────

/** A native creator (seat 0). */
async function createdSeat(): Promise<MockWebSocket> {
  MockWebSocket.last = null;
  const opening = store().createNativeDraft({
    endpoint: ENDPOINT,
    settings: {
      displayName: "Host", setCodes: ["TST"], kind: "Premier", public: false,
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

/** A native guest holding seat 3, joined on a FIFO lobby view. */
async function joinedSeat(seats: SeatPublicView[]): Promise<MockWebSocket> {
  MockWebSocket.last = null;
  const opening = store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Cara" });
  const ws = await openSocket("JoinDraftWithPassword");
  accept(ws, "JoinDraftWithPassword", {
    type: "Joined",
    data: {
      draft_code: "NAT001", player_token: "tok-seat-3", seat_index: 3,
      view: fifoView({ revision: 1, viewer: 3, seats, status: "Lobby", generation: null }),
      readings: readingsOf([0, 1, 2, 3], "Admitted"),
      stream_generation: 1,
    },
  });
  await expect(opening).resolves.toEqual({ status: "opened" });
  return ws;
}

let pathname = "";
function Where() {
  const location = useLocation();
  pathname = location.pathname + location.search;
  return null;
}

/** The pod page on the native entry, which keeps the seat this tab holds; with `shell`, inside the real shell. */
async function renderPage(options: { shell?: boolean } = {}): Promise<void> {
  const page = <Route path="/draft-pod" element={<DraftPodPage />} />;
  render(
    <MemoryRouter initialEntries={["/draft-pod?entry=native"]}>
      <Where />
      <Routes>
        {options.shell ? <Route element={<AppShell />}>{page}</Route> : page}
        <Route path="/" element={<div data-testid="home" />} />
      </Routes>
    </MemoryRouter>,
  );
  await act(async () => { await new Promise((done) => setTimeout(done, 20)); });
}

function setViewport(width: number, height: number): void {
  Object.defineProperty(window, "innerWidth", { configurable: true, writable: true, value: width });
  Object.defineProperty(window, "innerHeight", { configurable: true, writable: true, value: height });
}

async function enterDrafting(): Promise<void> {
  fireEvent.click(await screen.findByRole("button", { name: "Start Drafting" }));
}

const replaceButtons = () => screen.queryAllByRole("button", { name: /^Replace .* with Bot$/ }).map((button) => button.textContent);
const topActionIds = () => Array.from(document.querySelectorAll("[data-draft-top-action]"))
  .map((node) => node.getAttribute("data-draft-top-action"));

const HOST = seat(0, "Host");
const ALICE = seat(1, "Alice");

const initialViewport = { width: window.innerWidth, height: window.innerHeight };

beforeEach(async () => {
  localStorage.clear();
  await idbClear(getDraftStore());
  recorded.adapters.length = 0;
  MockWebSocket.last = null;
  vi.stubGlobal("fetch", vi.fn(() => new Promise<Response>(() => {})));
  useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  useDraftPodStore.getState().reset();
});

afterEach(async () => {
  cleanup();
  setViewport(initialViewport.width, initialViewport.height);
  await store().leave(true);
  vi.restoreAllMocks();
});

// ── Rows ──────────────────────────────────────────────────────────────

describe("the native host's lobby", () => {
  it("starts a native pod from its lobby once every published seat is filled", async () => {
    const ws = await createdSeat();
    // Bot fill is on in the pod store: the native lobby neither reads nor sends it.
    useDraftPodStore.setState({ botFillEnabled: true });
    push(
      ws,
      legacyView({ status: "Lobby", seats: [HOST, ALICE, seat(2, ""), seat(3, "Bob", { connected: false })] }),
      readingsOf([0, 1], "WaitsForSeats", [1, 2, 3]),
    );
    await renderPage();

    expect(screen.getByText("2 / 4 seats filled")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Start Draft" })).toBeDisabled();
    expect(screen.queryByText("Fill empty seats with bots")).toBeNull();
    expect(screen.queryByRole("button", { name: "Kick" })).toBeNull();
    expect(screen.queryByRole("button", { name: "End Draft" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Replace Host with Bot" })).toBeNull();

    fireEvent.click(screen.getByRole("button", { name: "Replace Seat 3 with Bot" }));
    expect(await sentUnder(ws, HOST_SEAT, 0, 1)).toEqual({ type: "ReplaceSeatWithBot", data: { seat: 2 } });
    applied(
      ws,
      legacyView({ status: "Lobby", seats: [HOST, ALICE, bot(2), seat(3, "Bob", { connected: false })] }),
      readingsOf([0, 1, 2], "WaitsForSeats", [1, 3]),
    );
    await waitFor(() => expect(screen.getByText("3 / 4 seats filled")).toBeInTheDocument());
    expect(screen.getByRole("button", { name: "Start Draft" })).toBeDisabled();
    push(
      ws,
      legacyView({ status: "Lobby", seats: [HOST, ALICE, bot(2), seat(3, "Bob")] }),
      readingsOf([0, 1, 2, 3], "Admitted", [1, 3]),
    );
    expect(screen.getByText("4 / 4 seats filled")).toBeInTheDocument();

    fireEvent.click(screen.getByRole("button", { name: "Start Draft" }));
    expect(await sentUnder(ws, HOST_SEAT, 1, 1)).toEqual({ type: "StartDraft" });
  });

  it("shows a start refused for a departed seat as the seat count", async () => {
    const reason = serverReason("START_NEEDS_EVERY_SEAT_FILLED");
    const ws = await createdSeat();
    push(
      ws,
      legacyView({ status: "Lobby", seats: [HOST, ALICE, bot(2), seat(3, "Bob")] }),
      readingsOf([0, 1, 2, 3], "Admitted", [1, 3]),
    );
    await renderPage();

    fireEvent.click(screen.getByRole("button", { name: "Start Draft" }));
    // Reach: the frame.
    expect(await sentUnder(ws, HOST_SEAT, 0, 1)).toEqual({ type: "StartDraft" });
    // The server publishes the departure, then refuses the start.
    push(
      ws,
      legacyView({ status: "Lobby", seats: [HOST, ALICE, bot(2), seat(3, "Bob", { connected: false })] }),
      readingsOf([0, 1, 2], "WaitsForSeats", [1, 3]),
    );
    refused(ws, reason);
    // The count line and the error box both read the published count.
    await waitFor(() => expect(screen.getAllByText("3 / 4 seats filled")).toHaveLength(2));
    expect(screen.queryByText(reason)).toBeNull();
    expect(screen.getByRole("button", { name: "Start Draft" })).toBeDisabled();

    // The native creator leaves as every native seat does.
    fireEvent.click(screen.getByRole("button", { name: "Leave" }));
    expect(await screen.findByTestId("home")).toBeInTheDocument();
    expect(pathname).toBe("/");
  });
});

describe("the native host between matches", () => {
  it("replaces a seat between matches and shows a running game's refusal", async () => {
    setViewport(1440, 900);
    const BOB = seat(3, "Bob");
    const seats = [HOST, ALICE, bot(2), BOB];
    const ws = await createdSeat();
    const matchView = legacyView({
      status: "MatchInProgress", current_round: 1, seats,
      pairings: [pairing("m1", HOST, ALICE), pairing("m2", seats[2]!, BOB)],
    });
    // The server's offer for m2 on this Swiss pod: either seat, or a draw.
    const m2Results: OverrideOffer[] = [{ match_id: "m2", winner_seats: [2, 3, null] }];
    // Published before the round's games were recorded: Alice's seat is still offered.
    push(ws, matchView, offers([1, 3], m2Results));
    await renderPage();

    const panel = () => screen.getByText("Host Controls").parentElement!;
    // The list is open between matches: no disclosure to press.
    expect(screen.queryByRole("button", { name: "Host Controls" })).toBeNull();
    expect(replaceButtons()).toEqual(["Replace Alice with Bot", "Replace Bob with Bot"]);
    fireEvent.click(screen.getByRole("button", { name: "Replace Alice with Bot" }));
    expect(await sentUnder(ws, HOST_SEAT, 0, 1)).toEqual({ type: "ReplaceSeatWithBot", data: { seat: 1 } });

    const reason = serverReason("REPLACE_WAITS_FOR_THE_SEATS_GAME");
    refused(ws, reason);
    const banner = await screen.findByTestId("pod-error-banner");
    expect(within(banner).getByText("Waiting for match results...")).toBeInTheDocument();
    expect(screen.queryByText(reason)).toBeNull();

    // The server republishes at the same key once the record is read: Alice's
    // seat waits for her game, and the panel offers Bob alone.
    push(ws, matchView, offers([3], m2Results));
    await waitFor(() => expect(replaceButtons()).toEqual(["Replace Bob with Bot"]));

    // The override, for the pairing the server offers.
    expect(within(panel()).queryByText(/^m1 - /)).toBeNull();
    expect(within(panel()).getByText("m2 - Pending")).toBeInTheDocument();
    fireEvent.click(within(panel()).getByRole("button", { name: "Bob" }));
    expect(await sentUnder(ws, HOST_SEAT, 1, 1)).toEqual({ type: "ReportMatchResult", data: { match_id: "m2", winner_seat: 3 } });

    expect(screen.queryByRole("button", { name: "Replace Host with Bot" })).toBeNull();
    expect(screen.queryByRole("button", { name: "End Draft" })).toBeNull();
  });

  const panel = () => screen.getByText("Host Controls").parentElement!;

  /** A Swiss round of one table, Host against Alice. */
  function roundView(
    status: DraftPlayerView["status"],
    podPolicy: DraftPlayerView["pod_policy"],
    overrides: Partial<DraftPlayerView> = {},
  ): DraftPlayerView {
    const m1 = status === "RoundComplete"
      ? { ...pairing("m1", HOST, ALICE), status: "Complete" as const, winner_seat: 0 }
      : pairing("m1", HOST, ALICE);
    return legacyView({
      status, pod_policy: podPolicy, current_round: 1, next_pairing_round: 2,
      seats: [HOST, ALICE, bot(2), seat(3, "Bob")], pairings: [m1], ...overrides,
    });
  }

  it("offers no Advance without the server's readings", async () => {
    setViewport(1440, 900);
    const ws = await createdSeat();
    push(ws, roundView("RoundComplete", "Casual"));
    await renderPage();

    // Reach: the round is complete and the store holds no readings.
    expect(store().phase).toBe("roundComplete");
    expect(store().nativeReadings).toBeNull();
    expect(screen.getByRole("heading", { name: "Round Complete" })).toBeInTheDocument();
    expect(screen.queryByRole("button", { name: "Start Next Round" })).toBeNull();

    // Readings with no host offers: a guest's shape.
    const startOnly = readingsOf([0, 1, 2, 3], "PastLobby");
    push(ws, roundView("RoundComplete", "Casual"), startOnly);
    await waitFor(() => expect(store().nativeReadings).toEqual(startOnly));
    expect(screen.queryByRole("button", { name: "Start Next Round" })).toBeNull();
    expect(draftActions(ws)).toEqual([]);
  });

  it("offers Advance exactly where the server's offers carry it, on either pod policy", async () => {
    setViewport(1440, 900);
    const ws = await createdSeat();
    push(ws, roundView("RoundComplete", "Casual"), offers([3]));
    await renderPage();

    // Reach: the panel rendered the offered replacement.
    expect(replaceButtons()).toEqual(["Replace Bob with Bot"]);
    expect(screen.queryByRole("button", { name: "Start Next Round" })).toBeNull();

    push(ws, roundView("RoundComplete", "Casual"), offers([3], [], 2));
    expect(await screen.findByRole("button", { name: "Start Next Round" })).toBeInTheDocument();

    // A Competitive round advances on the host's Advance too.
    push(ws, roundView("RoundComplete", "Competitive"), offers([3], [], 2));
    await waitFor(() => expect(store().view?.pod_policy).toBe("Competitive"));
    fireEvent.click(screen.getByRole("button", { name: "Start Next Round" }));
    expect(await sentUnder(ws, HOST_SEAT, 0, 1)).toEqual({ type: "AdvanceRound" });
  });

  it("corrects an offered Swiss pairing to a draw", async () => {
    setViewport(1440, 900);
    const ws = await createdSeat();
    const results: OverrideOffer[] = [{ match_id: "m1", winner_seats: [0, 1, null] }];
    push(ws, roundView("MatchInProgress", "Casual"), offers([], results));
    await renderPage();

    // Reach: the offered pairing is shown before the press.
    expect(within(panel()).getByText("m1 - Pending")).toBeInTheDocument();
    expect(within(panel()).getAllByRole("button").map((node) => node.textContent)).toEqual(["Host", "Alice", "Draw"]);
    fireEvent.click(within(panel()).getByRole("button", { name: "Draw" }));
    expect(await sentUnder(ws, HOST_SEAT, 0, 1))
      .toEqual({ type: "ReportMatchResult", data: { match_id: "m1", winner_seat: null } });

    applied(ws, roundView("MatchInProgress", "Casual", {
      pairings: [{ ...pairing("m1", HOST, ALICE), status: "Complete", winner_seat: null }],
    }), offers([], results));
    await waitFor(() => expect(within(panel()).getByText("m1 - Complete")).toBeInTheDocument());
    expect(within(panel()).getByRole("button", { name: "Draw" })).toHaveAttribute("aria-pressed", "true");
    expect(within(panel()).getByRole("button", { name: "Host" })).toHaveAttribute("aria-pressed", "false");
    expect(within(panel()).getByRole("button", { name: "Alice" })).toHaveAttribute("aria-pressed", "false");
  });

  it("offers an elimination pairing only its winners", async () => {
    setViewport(1440, 900);
    const ws = await createdSeat();
    push(ws, roundView("MatchInProgress", "Casual", { tournament_format: "SingleElimination" }), offers([], [
      { match_id: "m1", winner_seats: [0, 1] },
    ]));
    await renderPage();

    // Reach: the offered pairing is shown.
    expect(within(panel()).getByText("m1 - Pending")).toBeInTheDocument();
    expect(within(panel()).getAllByRole("button").map((node) => node.textContent)).toEqual(["Host", "Alice"]);
    expect(screen.queryByRole("button", { name: "Draw" })).toBeNull();
    fireEvent.click(within(panel()).getByRole("button", { name: "Alice" }));
    expect(await sentUnder(ws, HOST_SEAT, 0, 1))
      .toEqual({ type: "ReportMatchResult", data: { match_id: "m1", winner_seat: 1 } });
  });
});

describe("the round-complete text", () => {
  const waiting = "Waiting for host to start next round...";
  const shortly = "Next round starting shortly...";
  const roundComplete = (podPolicy: DraftPlayerView["pod_policy"]) => legacyView({
    status: "RoundComplete", pod_policy: podPolicy, current_round: 1, next_pairing_round: 2,
    seats: [HOST, ALICE], pairings: [{ ...pairing("m1", HOST, ALICE), status: "Complete", winner_seat: 0 }],
  });

  it.each(["Competitive", "Casual"] as const)("waits for the host on a server-hosted %s pod", async (podPolicy) => {
    const ws = await createdSeat();
    push(ws, roundComplete(podPolicy), offers([], [], 2));
    await renderPage();

    // Reach: a server-hosted round is complete.
    expect(store().transport).toBe("native");
    expect(store().view?.pod_policy).toBe(podPolicy);
    expect(screen.getByRole("heading", { name: "Round Complete" })).toBeInTheDocument();
    expect(screen.getByText(waiting)).toBeInTheDocument();
    expect(screen.queryByText(shortly)).toBeNull();
  });

  it("keeps a P2P Competitive pod's text", async () => {
    useMultiplayerDraftStore.setState({
      role: "guest", transport: "p2p", phase: "roundComplete", seatIndex: 1, view: roundComplete("Competitive"),
    });
    await renderPage();

    // Reach: the P2P round is complete.
    expect(store().transport).toBe("p2p");
    expect(screen.getByRole("heading", { name: "Round Complete" })).toBeInTheDocument();
    expect(screen.getByText(shortly)).toBeInTheDocument();
    expect(screen.queryByText(waiting)).toBeNull();
  });
});

describe("the native host's workspace on desktop", () => {
  beforeEach(() => setViewport(1440, 900));

  it("offers a native host pause and replacement while drafting", async () => {
    const seats = [HOST, ALICE, bot(2)];
    const ws = await createdSeat();
    push(ws, fifoView({ revision: 2, viewer: 0, seats }), offers([1]));
    await renderPage();
    await enterDrafting();

    fireEvent.click(screen.getByRole("button", { name: "Pause Draft" }));
    expect(await sentUnder(ws, HOST_SEAT, 0, 1))
      .toEqual({ type: "Control", data: { control: { type: "Pause", reason: "PausedByHost" } } });
    applied(ws, fifoView({
      revision: 3, viewer: 0, seats, status: "Paused", paused: { phase: "Drafting", reason: "PausedByHost" },
    }), offers([1]));
    fireEvent.click(await screen.findByRole("button", { name: "Resume Draft" }));
    expect(await sentUnder(ws, HOST_SEAT, 1, 1)).toEqual({ type: "Control", data: { control: { type: "Resume" } } });
    applied(ws, fifoView({ revision: 4, viewer: 0, seats }), offers([1]));
    await screen.findByRole("button", { name: "Pause Draft" });

    const disclosure = screen.getByRole("button", { name: "Host Controls" });
    expect(disclosure).toHaveAttribute("aria-expanded", "false");
    expect(replaceButtons()).toEqual([]);
    fireEvent.click(disclosure);
    expect(replaceButtons()).toEqual(["Replace Alice with Bot"]);
    fireEvent.click(screen.getByRole("button", { name: "Replace Alice with Bot" }));
    expect(await sentUnder(ws, HOST_SEAT, 2, 1)).toEqual({ type: "ReplaceSeatWithBot", data: { seat: 1 } });
    expect(screen.queryByRole("button", { name: "End Draft" })).toBeNull();
  });

  it("offers no pause on a legacy view", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({ seats: [HOST, ALICE], current_pack: [ALPHA, BETA], required_pick_count: 1 }), offers([1]));
    await renderPage();
    await enterDrafting();
    // Reach: the disclosure and its list.
    fireEvent.click(screen.getByRole("button", { name: "Host Controls" }));
    expect(replaceButtons()).toEqual(["Replace Alice with Bot"]);
    expect(screen.queryByRole("button", { name: "Pause Draft" })).toBeNull();
    expect(screen.queryByRole("button", { name: "End Draft" })).toBeNull();
    expect(draftActions(ws)).toEqual([]);
    await expectNothingSaved(HOST_SEAT);
    expect(draftActions(ws)).toEqual([]);
  });

  it("offers a native host replacement while building decks", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({
      status: "Deckbuilding", seats: [HOST, ALICE, bot(2)], pool: [ALPHA], deck_submission_open: true,
    }), offers([1]));
    await renderPage();
    // Reach: the deck builder rendered.
    expect(await screen.findByRole("button", { name: "Submit Deck" })).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Host Controls" }));
    fireEvent.click(screen.getByRole("button", { name: "Replace Alice with Bot" }));
    expect(await sentUnder(ws, HOST_SEAT, 0, 1)).toEqual({ type: "ReplaceSeatWithBot", data: { seat: 1 } });
    expect(screen.queryByRole("button", { name: "End Draft" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Pause Draft" })).toBeNull();
  });
});

// Merge review F1: on desktop a native host's controls sit in the strip the
// deck build and the round-complete screen reserve above the builder -- in the
// page's flow, never a fixed panel over the Deck rail's footer or Submit.
describe("the native host's strip over a desktop Deck builder", () => {
  beforeEach(() => setViewport(1440, 900));

  /** The native host panel's root, wherever it is mounted. */
  const hostPanel = () => {
    const panels = document.querySelectorAll<HTMLElement>("[data-native-host-controls]");
    expect(panels).toHaveLength(1);
    return panels[0]!;
  };
  /** `node` comes before `other` in document order. */
  const precedes = (node: Node, other: Node) =>
    (node.compareDocumentPosition(other) & Node.DOCUMENT_POSITION_FOLLOWING) !== 0;

  it("keeps the deck build's controls inline above the builder, collapsed and open", async () => {
    const ws = await createdSeat();
    push(ws, legacyView({
      status: "Deckbuilding", seats: [HOST, ALICE, bot(2)], pool: [ALPHA], deck_submission_open: true,
    }), offers([1]));
    await renderPage();
    const submit = await screen.findByRole("button", { name: "Submit Deck" });
    const disclosure = screen.getByRole("button", { name: "Host Controls" });
    expect(disclosure).toHaveAttribute("aria-expanded", "false");
    expect(hostPanel()).toHaveAttribute("data-native-host-controls", "inline");
    expect(hostPanel().className).not.toMatch(/\bfixed\b/);
    expect(precedes(hostPanel(), submit)).toBe(true);

    fireEvent.click(disclosure);
    expect(replaceButtons()).toEqual(["Replace Alice with Bot"]);
    expect(hostPanel()).toHaveAttribute("data-native-host-controls", "inline");
    expect(hostPanel().className).not.toMatch(/\bfixed\b/);
    expect(precedes(hostPanel(), submit)).toBe(true);
    // One host panel: the page mounts none of its own over the builder.
    expect(screen.getAllByText("Host Controls")).toHaveLength(1);
  });

  it("keeps the between-rounds editor's controls inline above the builder", async () => {
    const ws = await createdSeat();
    const m1 = { ...pairing("m1", HOST, ALICE), status: "Complete" as const, winner_seat: 0 };
    push(ws, legacyView({
      status: "RoundComplete", pod_policy: "Casual", current_round: 1, next_pairing_round: 2,
      seats: [HOST, ALICE, bot(2)], pairings: [m1], pool: [ALPHA], deck_submission_open: true,
    }), offers([1], [{ match_id: "m1", winner_seats: [0, 1, null] }], 2));
    await renderPage();
    // The standings carry the strip too.
    expect(hostPanel()).toHaveAttribute("data-native-host-controls", "inline");
    expect(hostPanel().className).not.toMatch(/\bfixed\b/);
    fireEvent.click(await screen.findByRole("button", { name: "Edit Deck" }));
    const submit = await screen.findByRole("button", { name: "Submit Deck" });
    expect(hostPanel()).toHaveAttribute("data-native-host-controls", "inline");
    expect(hostPanel().className).not.toMatch(/\bfixed\b/);
    expect(precedes(hostPanel(), submit)).toBe(true);
    expect(within(hostPanel()).getByRole("button", { name: "Start Next Round" })).toBeInTheDocument();
    expect(within(hostPanel()).getByRole("button", { name: "Replace Alice with Bot" })).toBeInTheDocument();
    expect(screen.getAllByText("Host Controls")).toHaveLength(1);
  });
});

describe("the native host on compact layouts", () => {
  /** Host, Alice, Bob departed, a bot, and Cara. */
  const SEATS = [HOST, ALICE, seat(2, "Bob", { connected: false }), bot(3), seat(4, "Cara")];

  it.each([
    [390, "Drafting"],
    [390, "Deckbuilding"],
    [1024, "Drafting"],
    [1024, "Deckbuilding"],
  ] as const)("offers every replaceable seat's replacement on compact layouts: %s px, %s", async (width, status) => {
    setViewport(width, 768);
    const ws = await createdSeat();
    push(ws, status === "Drafting"
      ? fifoView({ revision: 2, viewer: 0, seats: SEATS })
      : fifoView({ revision: 2, viewer: 0, seats: SEATS, status: "Deckbuilding", generation: null, pool: [ALPHA] }),
    offers([1, 2, 4]));
    await renderPage({ shell: true });
    if (status === "Drafting") await enterDrafting();
    else expect(await screen.findAllByRole("button", { name: "Submit Deck" })).not.toHaveLength(0);

    // The shell's top row keeps only Pause/Resume.
    expect(topActionIds()).toEqual(status === "Drafting" ? ["pause-resume"] : []);

    const disclosure = screen.getByRole("button", { name: "Host Controls" });
    expect(disclosure).toHaveAttribute("aria-expanded", "false");
    expect(replaceButtons()).toEqual([]);
    fireEvent.click(disclosure);
    expect(screen.getByRole("button", { name: "Host Controls" })).toHaveAttribute("aria-expanded", "true");
    expect(replaceButtons()).toEqual(["Replace Alice with Bot", "Replace Bob with Bot", "Replace Cara with Bot"]);
    // The open heading and every row keep a 44 px target.
    for (const control of [
      screen.getByRole("button", { name: "Host Controls" }),
      ...screen.getAllByRole("button", { name: /^Replace .* with Bot$/ }),
    ]) {
      expect(control).toHaveClass("!min-h-11", "min-w-11");
    }
    fireEvent.click(screen.getByRole("button", { name: "Replace Cara with Bot" }));
    expect(await sentUnder(ws, HOST_SEAT, 0, 1)).toEqual({ type: "ReplaceSeatWithBot", data: { seat: 4 } });

    expect(screen.queryByRole("button", { name: "Replace Host with Bot" })).toBeNull();
    expect(screen.queryByRole("button", { name: "Replace Seat 4 with Bot" })).toBeNull();
    expect(screen.queryByRole("button", { name: "End Draft" })).toBeNull();
  });

  it("shows the seat list collapsed again once the pod moves on to deck building", async () => {
    setViewport(390, 768);
    const ws = await createdSeat();
    push(ws, fifoView({ revision: 2, viewer: 0, seats: SEATS }), offers([1, 2, 4]));
    await renderPage({ shell: true });
    await enterDrafting();
    fireEvent.click(screen.getByRole("button", { name: "Host Controls" }));
    // Reach: the list opened while drafting.
    expect(screen.getByRole("button", { name: "Host Controls" })).toHaveAttribute("aria-expanded", "true");
    expect(replaceButtons()).toEqual(["Replace Alice with Bot", "Replace Bob with Bot", "Replace Cara with Bot"]);

    push(
      ws,
      fifoView({ revision: 3, viewer: 0, seats: SEATS, status: "Deckbuilding", generation: null, pool: [ALPHA] }),
      offers([1, 2, 4]),
    );
    // Reach: the deck builder rendered and the store moved on.
    expect(await screen.findAllByRole("button", { name: "Submit Deck" })).not.toHaveLength(0);
    expect(store().phase).toBe("deckbuilding");
    expect(screen.getByRole("button", { name: "Host Controls" })).toHaveAttribute("aria-expanded", "false");
    expect(replaceButtons()).toEqual([]);
  });

  it("offers a native guest no host controls on a compact layout", async () => {
    setViewport(390, 768);
    const seats = [HOST, ALICE, seat(2, "Bob"), seat(3, "Cara")];
    const ws = await joinedSeat(seats);
    // A guest's readings carry no host offers.
    push(ws, fifoView({ revision: 2, viewer: 3, seats }), readingsOf([0, 1, 2, 3], "PastLobby"));
    await renderPage({ shell: true });
    await enterDrafting();
    // Reach: the guest's pack is shown.
    expect(screen.getAllByText("Alpha Card").length).toBeGreaterThan(0);
    expect(screen.queryByRole("button", { name: "Host Controls" })).toBeNull();
    expect(topActionIds()).toEqual([]);
  });
});

describe("the native host renders the server's readings", () => {
  beforeEach(() => setViewport(1440, 900));

  /** Lets a settled command's continuation and the page's effects run. */
  async function tick(): Promise<void> {
    await act(async () => { await new Promise((done) => setTimeout(done, 20)); });
  }

  const latestAdapter = () => recorded.adapters.at(-1) as { currentDraftView: DraftPlayerView | null };
  const panelShown = () => screen.queryAllByText("Host Controls").length
    + screen.queryAllByRole("button", { name: "Host Controls" }).length > 0;

  it("shows the lobby's Start, count and each offered Replace once, from the readings", async () => {
    const seats = [HOST, ALICE, seat(2, "")];
    const ws = await createdSeat();
    push(ws, legacyView({ status: "Lobby", seats }), readingsOf([0, 1], "WaitsForSeats", [1, 2]));
    await renderPage();

    expect(screen.getByText("2 / 3 seats filled")).toBeInTheDocument();
    expect(screen.getByRole("button", { name: "Start Draft" })).toBeDisabled();
    expect(screen.getAllByRole("button", { name: "Replace Alice with Bot" })).toHaveLength(1);
    expect(screen.getAllByRole("button", { name: "Replace Seat 3 with Bot" })).toHaveLength(1);
    // Each keeps a 44 px target.
    for (const name of ["Replace Alice with Bot", "Replace Seat 3 with Bot"]) {
      expect(screen.getByRole("button", { name })).toHaveClass("min-h-11", "min-w-11");
    }
    expect(panelShown()).toBe(false);

    // No readings: no count, no Start, no Replace.
    push(ws, legacyView({ status: "Lobby", seats }));
    await waitFor(() => expect(screen.queryByText(/seats filled/)).toBeNull());
    expect(screen.getByRole("button", { name: "Start Draft" })).toBeDisabled();
    expect(replaceButtons()).toEqual([]);

    push(ws, legacyView({ status: "Lobby", seats }), readingsOf([0, 1, 2], "Admitted", [1, 2]));
    await waitFor(() => expect(screen.getByRole("button", { name: "Start Draft" })).toBeEnabled());
    fireEvent.click(screen.getByRole("button", { name: "Start Draft" }));
    expect(await sentUnder(ws, HOST_SEAT, 0, 1)).toEqual({ type: "StartDraft" });
  });

  it("keeps the readings a host's pick was answered with", async () => {
    const seats = [HOST, ALICE, bot(2)];
    const hostPrompt = (generation: number): FifoPromptId => ({ session_id: SESSION, seat: 0, generation });
    const ws = await createdSeat();
    push(ws, fifoView({ revision: 2, viewer: 0, seats }), offers([1]));
    await renderPage();
    await enterDrafting();

    const answer = offers([]);
    const picking = store().submitPick("alpha");
    expect(await sentUnder(ws, HOST_SEAT, 0, 1)).toMatchObject({ type: "Select" });
    applied(ws, fifoView({ revision: 3, viewer: 0, seats, generation: 4, pool: [ALPHA] }), answer, hostPrompt(3));
    // Reach: the pick was acknowledged and its view installed.
    await expect(picking).resolves.toEqual({ status: "acknowledged" });
    await tick();
    const installed = store().view;
    expect(installed?.flow === "FifoAsync" ? installed.fifo.state.revision : null).toBe(3);
    expect(store().nativeReadings).toEqual(answer);
    expect(replaceButtons()).toEqual([]);
  });

  it("offers nothing on the connection-lost screen, and a resume's reattach offers again", async () => {
    const seats = [HOST, ALICE, bot(2)];
    const drafting = legacyView({ seats, current_pack: [ALPHA, BETA], required_pick_count: 1 });
    const ws = await createdSeat();
    push(ws, drafting, offers([1]));
    await renderPage();
    await enterDrafting();
    fireEvent.click(screen.getByRole("button", { name: "Host Controls" }));
    // Reach: the offer is shown before the close.
    expect(replaceButtons()).toEqual(["Replace Alice with Bot"]);

    act(() => { ws.onclose?.(); });
    await tick();
    expect(store().phase).toBe("error");
    expect(store().role).toBe("host");
    expect(screen.getByRole("button", { name: "Return to Menu" })).toBeInTheDocument();
    expect(panelShown()).toBe(false);
    expect(replaceButtons()).toEqual([]);

    // A resume reattaches on a new socket, and the reattach's offers return.
    MockWebSocket.last = null;
    const resuming = store().resumeNativeDraft();
    const next = await openSocket("ReconnectDraft");
    accept(next, "ReconnectDraft", {
      type: "Reconnected", data: { view: drafting, readings: offers([1]), stream_generation: 2 },
    });
    await expect(resuming).resolves.toEqual({ status: "resumed" });
    await tick();
    const disclosure = screen.getByRole("button", { name: "Host Controls" });
    expect(disclosure).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(disclosure);
    expect(replaceButtons()).toEqual(["Replace Alice with Bot"]);
  });

  it("offers nothing on the connection-lost screen between matches", async () => {
    const BOB = seat(3, "Bob");
    const seats = [HOST, ALICE, bot(2), BOB];
    const ws = await createdSeat();
    push(ws, legacyView({
      status: "MatchInProgress", current_round: 1, seats,
      pairings: [pairing("m1", HOST, ALICE), pairing("m2", seats[2]!, BOB)],
    }), offers([3], [{ match_id: "m2", winner_seats: [2, 3, null] }]));
    await renderPage();
    // Reach: the offers are shown before the close.
    expect(replaceButtons()).toEqual(["Replace Bob with Bot"]);
    expect(screen.getByText("m2 - Pending")).toBeInTheDocument();

    act(() => { ws.onclose?.(); });
    await tick();
    expect(store().phase).toBe("error");
    expect(store().role).toBe("host");
    expect(screen.getByRole("button", { name: "Return to Menu" })).toBeInTheDocument();
    expect(panelShown()).toBe(false);
    expect(replaceButtons()).toEqual([]);
    expect(screen.queryByText("m2 - Pending")).toBeNull();
  });

  it("offers nothing once a frame is refused", async () => {
    const seats = [HOST, ALICE, bot(2)];
    const ws = await createdSeat();
    push(ws, legacyView({ seats, current_pack: [ALPHA, BETA], required_pick_count: 1 }), offers([1]));
    await renderPage();
    await enterDrafting();
    fireEvent.click(screen.getByRole("button", { name: "Host Controls" }));
    // Reach: the offer is shown before the refused frame.
    expect(replaceButtons()).toEqual(["Replace Alice with Bot"]);

    // A FIFO frame whose prompt names another seat: the classifier refuses it.
    push(ws, fifoView({ revision: 2, viewer: 1, seats }), offers([1]));
    await tick();
    expect(store().phase).toBe("error");
    expect(screen.getByRole("button", { name: "Return to Menu" })).toBeInTheDocument();
    expect(panelShown()).toBe(false);
    expect(replaceButtons()).toEqual([]);
  });

  /** A host drafting on a legacy frame, its pick in flight, a later frame held back, then the socket's close and the pick's settle. */
  async function pickRejectedByTheClose() {
    const seats = [HOST, ALICE, bot(2)];
    const ws = await createdSeat();
    push(ws, legacyView({ seats, current_pack: [ALPHA, BETA], required_pick_count: 1 }), offers([1]));
    await renderPage();
    await enterDrafting();
    // Reach: the panel is there before the close.
    expect(screen.getByRole("button", { name: "Host Controls" })).toBeInTheDocument();

    const picking = store().submitPick("alpha");
    expect(await sentUnder(ws, HOST_SEAT, 0, 1)).toMatchObject({ type: "Pick" });
    const later = legacyView({ seats, current_pack: [BETA], required_pick_count: 1, pick_number: 1 });
    push(ws, later, offers([1]));
    // Reach: the pick's token held the frame back from the store.
    expect(latestAdapter().currentDraftView).not.toBe(store().view);

    act(() => { ws.onclose?.(); });
    // Reach: the close rejected the pick, so its settle ran.
    await expect(picking).resolves.toEqual({ status: "rejected", reason: "adapter" });
    await tick();
    return { later };
  }

  it("keeps the connection-lost screen when a pick the close rejected settles", async () => {
    await pickRejectedByTheClose();
    expect(store().phase).toBe("error");
    expect(screen.getByRole("button", { name: "Return to Menu" })).toBeInTheDocument();
    expect(panelShown()).toBe(false);
    expect(replaceButtons()).toEqual([]);
    expect(store().nativeReadings).toBeNull();
    // The late install was refused: the adapter's displayed view is still not the store's.
    expect(latestAdapter().currentDraftView).not.toBe(store().view);
  });

  it("reattaches from that screen when the seat resumes", async () => {
    const { later } = await pickRejectedByTheClose();
    const built = recorded.adapters.length;
    MockWebSocket.last = null;
    const resuming = store().resumeNativeDraft();
    // The resume waits for a new attachment rather than settling at once.
    const early = await Promise.race([resuming, new Promise((done) => setTimeout(() => done("pending"), 50))]);
    expect(early).toBe("pending");
    const next = await openSocket("ReconnectDraft");
    // Reach: a new adapter wrote the reattach on its own socket.
    expect(recorded.adapters.length).toBe(built + 1);
    expect(frames(next).map(({ type }) => type)).toContain("ReconnectDraft");
    accept(next, "ReconnectDraft", {
      type: "Reconnected", data: { view: later, readings: offers([1]), stream_generation: 2 },
    });
    await expect(resuming).resolves.toEqual({ status: "resumed" });
    await tick();
    expect(store().phase).toBe("drafting");
    expect(store().nativeReadings).toEqual(offers([1]));
    expect(screen.queryByRole("button", { name: "Return to Menu" })).toBeNull();
    const disclosure = screen.getByRole("button", { name: "Host Controls" });
    expect(disclosure).toHaveAttribute("aria-expanded", "false");
    fireEvent.click(disclosure);
    expect(replaceButtons()).toEqual(["Replace Alice with Bot"]);
    // The resumed seat's command is saved and written under the reconnect's grant, not the create's.
    fireEvent.click(screen.getByRole("button", { name: "Replace Alice with Bot" }));
    expect(await sentUnder(next, HOST_SEAT, 0, 2)).toEqual({ type: "ReplaceSeatWithBot", data: { seat: 1 } });
  });
});
