import "fake-indexeddb/auto";
import { act, cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { clear as idbClear } from "idb-keyval";
import type { ReactNode } from "react";
import { MemoryRouter, Route, Routes, useLocation } from "react-router";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

/*
 * The pod page on a server-hosted seat: the real `DraftPodPage`, the real
 * lifecycle and pod stores, storage on fake-indexeddb, and the real
 * `ServerDraftAdapter` over a scripted socket (the module boundary only records
 * each instance). The doubles, each stated here:
 * - the shared engine answers no codec session, and deck art decoration finds
 *   no printings;
 * - `fetch` never settles, so card images stay on their name placeholder;
 * - the page chrome: `ScreenChrome` renders nothing, `MenuShell` its children,
 *   `HostControls` nothing.
 */

const recorded = vi.hoisted(() => ({ adapters: [] as unknown[] }));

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

vi.mock("../../components/chrome/ScreenChrome", () => ({ ScreenChrome: () => null }));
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
  DraftCardInstance, DraftPlayerView, FifoClock, FifoPausedState, FifoPlayerView, FifoPromptId,
} from "../../adapter/draft-adapter";
import { EMPTY_DRAFT_POOL_GROUPS } from "../../adapter/draft-adapter";
import { PROTOCOL_VERSION } from "../../adapter/ws-adapter";
import { getDraftStore } from "../../services/draftPersistence";
import { useConnectivityStore } from "../../stores/connectivityStore";
import { useDraftPodStore } from "../../stores/draftPodStore";
import { useMultiplayerDraftStore } from "../../stores/multiplayerDraftStore";
import { useMultiplayerStore } from "../../stores/multiplayerStore";
import { buildGameState } from "../../test/factories/gameStateFactory";
import { DraftPodPage } from "../DraftPodPage";
import { GamePage } from "../GamePage";

const ENDPOINT = "wss://native.example/ws";
const SESSION = "native-session-1";
const SEAT = 3;

const store = () => useMultiplayerDraftStore.getState();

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

/** A native guest holding seat 3, joined on a FIFO lobby view. */
async function joinedSeat(): Promise<MockWebSocket> {
  MockWebSocket.last = null;
  const opening = store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Cara" });
  const ws = await openSocket("JoinDraftWithPassword");
  accept(ws, "JoinDraftWithPassword", {
    type: "Joined",
    data: {
      draft_code: "NAT001", player_token: "tok-seat-3", seat_index: SEAT,
      view: commanderView({ revision: 1, generation: null, pool: [], pack: null, status: "Lobby" }),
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
      displayName: "Host", setCodes: ["TST"], kind: "Premier", public: false,
      tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
    },
  });
  const ws = await openSocket("CreateDraftWithSettings");
  accept(ws, "CreateDraftWithSettings", {
    type: "Created", data: { draft_code: "NAT001", player_token: "tok-host", seat_index: 0 },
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

/** The pod page on the native entry, which keeps the seat this tab holds; the game route is the real one. */
async function renderPage(entry = "/draft-pod?entry=native"): Promise<void> {
  render(
    <MemoryRouter initialEntries={[entry]}>
      <Where />
      <Routes>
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

    fireEvent.click(packCard("Beta Card"));
    fireEvent.click(screen.getByRole("button", { name: "Pick Gamma Card to Deck" }));
    await waitFor(() => expect(draftActions(ws)).toHaveLength(1));
    expect(draftActions(ws)[0]?.action).toEqual({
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

describe("one match identity seats the game", () => {
  const FULL_KEY = { game_code: "GAME-M1", generation: 1 };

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
    await seatInMatchM1();
    await renderPage();
    expect(screen.getByText("vs Bo")).toBeInTheDocument();
    fireEvent.click(screen.getByRole("button", { name: "Start Match" }));
    await waitFor(() => expect(pathname).toBe("/game/draft-match-m1?mode=draft-match"));
    await waitFor(() => expect(useMultiplayerStore.getState().activePlayerId).toBe(1));
    expect(useMultiplayerStore.getState().playerNames.get(0)).toBe("Bo");
    expect(useMultiplayerStore.getState().playerAvatars.get(0)).toEqual({ kind: "card", cardName: expect.any(String) });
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
