import "fake-indexeddb/auto";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { clear as idbClear, createStore, get as idbGet, set as idbSet } from "idb-keyval";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import i18n from "i18next";
import { SETUP_CONFIRMATION_TIMEOUT_MS } from "../../services/setupConfirmation";
import deDraft from "../../i18n/locales/de/draft.json";
import deMultiplayer from "../../i18n/locales/de/multiplayer.json";

import { EMPTY_DRAFT_POOL_GROUPS } from "../draft-adapter";
import {
  REPLACE_WAITS_FOR_THE_SEATS_GAME,
  ServerDraftAdapter,
  nativeDraftAttachmentEnded,
  nativeDraftReadingsOf,
  nativeDraftServerNowMs,
  type DraftCommandRefusal,
  type DraftCommandResult,
  type NativeDraftReadings,
  type ServerDraftAdapterEvent,
} from "../server-draft-adapter";
import { Draft27IncompatibilityError } from "../draft-compatibility";
import { repoRoot } from "./rustEnumVariants";
import { PROTOCOL_VERSION } from "../ws-adapter";
import { AdapterError, AdapterErrorCode } from "../types";
import type { DraftPlayerView, DraftPlayerViewFields, FifoPlayerView, FifoPromptId } from "../draft-adapter";
import type { GameAction, GameLogEntry, GameState, LegalActionsResult, ObjectAction, SubmitResult } from "../types";
import { STATE_CODEC_DECODE_TIMEOUT_MS, StateCodecRuntime, type StateCodecSession } from "../state-codec-runtime";
import { STATE_CODEC_SOCKET_TIMEOUT_MS } from "../../services/stateCodecSocket";
import type { EngineModule } from "../engine-queries";
import type * as OpenPhaseSocketModule from "../../services/openPhaseSocket";
import type {
  InteractionChoiceId,
  InteractionId,
  InteractionPreviewRequest,
  InteractionSubmission,
  PreviewRequestId,
} from "../generated/interaction";
import { usePreferencesStore } from "../../stores/preferencesStore";
import type { PrintingEntry } from "../../services/scryfall";
import type * as Scryfall from "../../services/scryfall";
import { getDraftStore, type PendingNativeDraftCommand } from "../../services/draftPersistence";
import type * as DraftPersistence from "../../services/draftPersistence";
import {
  commitFullTerminalDelivery,
  isValidFinalView,
  loadFullTerminalDelivery,
} from "../../services/fullTerminalResult";
import { gameStateFactory } from "../../test/factories/gameStateFactory";

const artIO = vi.hoisted(() => ({
  face: vi.fn(),
  catalog: vi.fn(),
  bounds: vi.fn(),
  resolveFinishes: vi.fn(),
  // Present on the fake shared engine only while the default-wiring test runs.
  openCodec: null as null | (() => Promise<unknown>),
}));
// The draft engine's workspace policy is prepared before any attachment; a
// test can hold that preparation open to exercise cancellation.
const workspacePolicyGate = vi.hoisted(() => ({
  prepared: true,
  pending: null as Promise<void> | null,
}));
vi.mock("../draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../draft-adapter")>(),
  workspacePolicyPrepared: () => workspacePolicyGate.prepared,
  prepareWorkspacePolicy: () => workspacePolicyGate.pending ?? Promise.resolve(),
}));

vi.mock("../wasm-adapter", () => ({
  getSharedAdapter: () => ({
    getCardFaceData: artIO.face,
    checkDeckPrintingsBounds: artIO.bounds,
    resolveDeckPrintingFinishes: artIO.resolveFinishes,
    ...(artIO.openCodec ? { openStateCodecSession: artIO.openCodec } : {}),
  }),
}));
vi.mock("../../services/scryfall", async (original) => ({
  ...await original<typeof Scryfall>(), getCardPrintings: artIO.catalog,
}));

// The pending-command store is real (fake-indexeddb); its save and load are
// instruments that call the real exports unless a row gates or answers them.
// Rows read stored records through the real exports, never through these.
const commandStore = vi.hoisted(() => ({
  save: vi.fn(),
  load: vi.fn(),
  real: null as null | typeof DraftPersistence,
}));
vi.mock("../../services/draftPersistence", async (original) => ({
  ...await original<typeof DraftPersistence>(),
  savePendingNativeDraftCommand: commandStore.save,
  loadPendingNativeDraftCommand: commandStore.load,
}));

beforeEach(async () => {
  const real = await vi.importActual<typeof DraftPersistence>("../../services/draftPersistence");
  commandStore.real = real;
  commandStore.save.mockReset().mockImplementation(real.savePendingNativeDraftCommand);
  commandStore.load.mockReset().mockImplementation(real.loadPendingNativeDraftCommand);
});

afterEach(async () => {
  await idbClear(getDraftStore());
});

const ART_A: PrintingEntry = {
  id: "a", set: "lea", set_name: "Alpha", collector_number: "001", released_at: "1993-01-01",
  border_color: "black", frame_effects: [], full_art: false, faces: [],
};
const ART_B: PrintingEntry = { ...ART_A, id: "b", set: "leb", collector_number: "002", released_at: "1994-01-01" };
const MAIN_ART = [
  { section: "main_deck", name: "Plains", count: 1, printing: { set_code: "lea", collector_number: "001" } },
  { section: "main_deck", name: "Island", count: 1, printing: { set_code: "leb", collector_number: "002" } },
];

function heldArt<T>() {
  let resolve!: (value: T) => void;
  const promise = new Promise<T>((yes) => { resolve = yes; });
  return { promise, resolve };
}

async function drainArt(): Promise<void> {
  for (let i = 0; i < 30; i++) await Promise.resolve();
}

beforeEach(() => {
  usePreferencesStore.setState({ artChain: [], artOverrides: {} });
  artIO.face.mockReset().mockImplementation(async (name: string) => ({ scryfall_oracle_id: name }));
  artIO.catalog.mockReset().mockResolvedValue([ART_B, ART_A]);
  artIO.bounds.mockReset().mockResolvedValue(undefined);
});

// ── openPhaseSocket injection ─────────────────────────────────────────
//
// The adapter opens its draft socket through `openPhaseSocket`. Most tests
// below drive the real helper over the stubbed global WebSocket; the open-
// failure suite injects one pre-socket rejection (e.g. a LAN authorization
// denial, which the helper forwards unwrapped) and otherwise passes through.
const { injectedOpenFailure, openedUrls } = vi.hoisted(() => ({
  injectedOpenFailure: { current: null as null | { error: unknown } },
  openedUrls: [] as string[],
}));

vi.mock("../../services/openPhaseSocket", async (importOriginal) => {
  const actual = await importOriginal<typeof OpenPhaseSocketModule>();
  return {
    ...actual,
    openPhaseSocket: (...args: Parameters<typeof actual.openPhaseSocket>) => {
      openedUrls.push(args[0]);
      const injection = injectedOpenFailure.current;
      if (injection) return Promise.reject(injection.error);
      return actual.openPhaseSocket(...args);
    },
  };
});

// ── MockWebSocket (copied from ws-adapter.test.ts) ─────────────────────

class MockWebSocket extends EventTarget {
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;
  static last: MockWebSocket | null = null;
  readyState = MockWebSocket.OPEN;
  onopen: (() => void) | null = null;
  onmessage: ((event: { data: string }) => void) | null = null;
  onerror: (() => void) | null = null;
  onclose: (() => void) | null = null;
  send = vi.fn();
  /** Opt-in ordered write receipt; absent keeps the synchronous path. */
  sendReceipt?: (data: string) => Promise<void>;
  close = vi.fn();
  constructor(public url: string) {
    super();
    MockWebSocket.last = this;
  }
  dispatchSynthetic(type: "message" | "close", data?: string) {
    if (type === "message" && data !== undefined) {
      // Production handles messages through the onmessage IDL property only.
      this.onmessage?.({ data });
    } else if (type === "close") {
      this.onclose?.();
      this.dispatchEvent(new Event("close"));
    }
  }
}

vi.stubGlobal("WebSocket", MockWebSocket);

const SERVER_HELLO = JSON.stringify({
  type: "ServerHello",
  data: {
    server_version: "0.0.0-test",
    build_commit: "testhash",
    protocol_version: PROTOCOL_VERSION,
    mode: "Full",
  },
});

const CORRELATED_HELLO = JSON.stringify({
  ...JSON.parse(SERVER_HELLO),
  data: { ...JSON.parse(SERVER_HELLO).data, command_correlation: "CommandIdV1" },
});

/**
 * Drives an adapter through the openPhaseSocket handshake.
 * Returns the mock ws after the handshake settles.
 */
async function completeHandshake(hello = SERVER_HELLO): Promise<MockWebSocket> {
  await Promise.resolve();
  const ws = MockWebSocket.last!;
  ws.dispatchSynthetic("message", hello);
  await Promise.resolve();
  await Promise.resolve();
  // A ReconnectDraft candidate is adopted only on its first post-setup frame.
  // A server answers with a bootstrap; a neutral frame stands in for it here
  // so tests that only need the adopted socket keep their own scripts.
  for (let turn = 0; turn < 8; turn++) await Promise.resolve();
  if (ws.send.mock.calls.some(([frame]) => String(frame).includes('"type":"ReconnectDraft"'))) {
    ws.dispatchSynthetic("message", JSON.stringify({ type: "DraftMatchStart", data: { match_id: "stand-in", round: 1, game_code: "G", player_token: "t", your_player: 0, opponent_name: "x" } }));
    for (let turn = 0; turn < 8; turn++) await Promise.resolve();
  }
  return ws;
}

function receive(ws: MockWebSocket, type: string, data: unknown): void {
  ws.dispatchSynthetic("message", JSON.stringify({ type, data }));
}

type DraftCommandType = "CreateDraftWithSettings" | "JoinDraftWithPassword" | "ReconnectDraft" | "DraftAction";

interface WrittenFrame {
  type?: unknown;
  data?: { request_id?: unknown; [key: string]: unknown };
}

/** Every frame the adapter wrote on `ws`: through `send`, and through a held receipt when the transport has one. */
function writtenFrames(ws: MockWebSocket): WrittenFrame[] {
  const receipt = ws.sendReceipt as unknown as { mock?: { calls: unknown[][] } } | undefined;
  return [...ws.send.mock.calls, ...(receipt?.mock?.calls ?? [])]
    .map(([raw]) => raw)
    .filter((raw): raw is string => typeof raw === "string")
    .map((raw) => JSON.parse(raw) as WrittenFrame);
}

/** The id of the latest `type` command written on `ws`, read from the frame itself. */
function sentRequestId(ws: MockWebSocket, type: DraftCommandType): number {
  const ids = writtenFrames(ws)
    .filter((frame) => frame.type === type)
    .map((frame) => frame.data?.request_id)
    .filter((id): id is number => typeof id === "number");
  if (ids.length === 0) throw new Error(`No ${type} carrying a request id was written`);
  return Math.max(...ids);
}

/** Answers the latest `type` command written on `ws` (or the one `requestId` names) with its accepted result. */
function acceptCommand(
  ws: MockWebSocket,
  type: DraftCommandType,
  result: DraftCommandResult,
  requestId = sentRequestId(ws, type),
): void {
  receive(ws, "DraftCommandAccepted", { request_id: requestId, result });
}

/** Answers the latest `type` command written on `ws` (or the one `requestId` names) with its refusal. */
function refuseCommand(
  ws: MockWebSocket,
  type: DraftCommandType,
  refusal: DraftCommandRefusal,
  requestId = sentRequestId(ws, type),
): void {
  receive(ws, "DraftCommandRefused", { request_id: requestId, refusal });
}

/** Refuses the latest `type` command written on `ws` with the server's reason. */
function answerRejected(ws: MockWebSocket, type: DraftCommandType, reason: string): void {
  refuseCommand(ws, type, { type: "Rejected", data: { reason } });
}

const SEAT = { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 };

/** Answers the latest create on `ws` with its seat. */
function answerCreated(ws: MockWebSocket, seat: { draft_code: string; player_token: string; seat_index: number } = SEAT): void {
  acceptCommand(ws, "CreateDraftWithSettings", { type: "Created", data: seat });
}

/** Answers the latest join on `ws` with its seat and view. */
function answerJoined(
  ws: MockWebSocket,
  view: DraftPlayerView,
  seat: { draft_code: string; player_token: string; seat_index: number } = SEAT,
): void {
  acceptCommand(ws, "JoinDraftWithPassword", { type: "Joined", data: { ...seat, view } });
}

/** Answers the latest reconnect on `ws` (or the one `requestId` names) with its view. */
function answerReconnected(ws: MockWebSocket, view: DraftPlayerView, requestId?: number): void {
  acceptCommand(ws, "ReconnectDraft", { type: "Reconnected", data: { view } }, requestId);
}

/** Answers the latest draft action on `ws` as applied, with the actor's view. */
function answerApplied(ws: MockWebSocket, view: DraftPlayerView): void {
  acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: null, view } });
}

/**
 * Starts observing `promise` immediately and returns a reader that yields the
 * rejection reason — or the string `"never settled"` if the promise is still
 * pending.
 *
 * Observation has to start before the first `await` so an already-rejected
 * promise is handled in the same tick, and the drain is what turns an orphaned
 * promise — the exact defect these settlement fixes prevent — into a readable
 * assertion failure instead of a suite timeout.
 *
 * The reader yields a MACROTASK turn (`setTimeout(…, 0)`), not a microtask
 * drain: that is strictly more generous than the settlement paths need, since
 * both `dispose()` and `onclose` reject synchronously. The cost is that it
 * couples the reader to real timers — a caller running it under
 * `vi.useFakeTimers()` would hang. No current caller does; the only fake-timer
 * scope in these suites is closed by a `finally { vi.useRealTimers(); }`.
 */
function trackRejection(promise: Promise<unknown>): () => Promise<unknown> {
  let outcome: unknown = "never settled";
  void promise.then(
    (value) => { outcome = { resolvedWith: value }; },
    (error) => { outcome = error; },
  );
  return async () => {
    await new Promise((resolve) => setTimeout(resolve, 0));
    return outcome;
  };
}

function cutoverCard(instanceId: string): DraftPlayerView["pool"][number] {
  return {
    instance_id: instanceId, name: "Cutover fixture", set_code: "TST",
    collector_number: "1", rarity: "common", colors: [], cmc: 0, type_line: "Artifact",
  };
}

async function receiveDraftView(
  adapter: ServerDraftAdapter,
  ws: MockWebSocket,
  view: DraftPlayerView,
): Promise<void> {
  const update = new Promise<DraftPlayerView>((resolve) => {
    const off = adapter.onEvent((event) => {
      if (event.type !== "draftViewUpdated") return;
      off();
      resolve(event.view);
    });
  });
  receive(ws, "DraftStateUpdate", { view });
  const committed = await update;
  expect(adapter.currentDraftView).toBe(committed);
  expect(committed).toEqual(view);
}

function createMockDraftView(overrides: Partial<DraftPlayerViewFields> = {}): DraftPlayerView {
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
  };
}

function debugLogEntry(value: string): GameLogEntry {
  return {
    seq: 0,
    turn: 1,
    phase: "PreCombatMain",
    category: "Debug",
    segments: [{ type: "Text", value }],
    presentation: { importance: "Diagnostic", tone: "Diagnostic", boundary: "None", visibility: "Public" },
  };
}

function matchState(label: string): GameState {
  return {
    label,
    turn_number: 1,
    active_player: 0,
    priority_player: 0,
    phase: "PreCombatMain",
    players: [],
    objects: {},
  } as unknown as GameState;
}

const viewerInteraction = {
  waitingForKind: { simultaneous: null, terminal: false, code: "choose" },
  authorizedSubmitters: [0],
  canSubmit: true,
  autoPassRecommended: false,
  opportunities: [],
  attachmentFans: {},
  attachmentViews: {},
  availability: { type: "inputRequired" },
} as LegalActionsResult["viewerInteraction"];

const objectActions: Record<string, ObjectAction[]> = {
  "42": [{ type: "PassPriority" }],
};

const FULL_KEY = { game_code: "GAME01", generation: 7 };

function interactionSubmission(id: string): InteractionSubmission {
  return {
    interactionId: id as InteractionId,
    response: { type: "choose", data: { choiceId: `choice-${id}` as InteractionChoiceId } },
  };
}

function deliveredEventMarker(observation: unknown): string | null {
  if (typeof observation !== "object" || observation === null || !("resolvedWith" in observation)) return null;
  const { resolvedWith } = observation as { resolvedWith: SubmitResult };
  const first = resolvedWith.events[0] as unknown as { marker?: string } | undefined;
  return first?.marker ?? null;
}

function submissionTypes(ws: MockWebSocket): string[] {
  return ws.send.mock.calls
    .map(([raw]) => JSON.parse(raw as string) as { type?: string })
    .map((frame) => frame.type)
    .filter((type): type is string => type === "Action" || type === "Interaction");
}

function lastSubmissionCommandId(ws: MockWebSocket): unknown {
  for (const [raw] of ws.send.mock.calls.slice().reverse()) {
    if (typeof raw !== "string") continue;
    const frame: unknown = JSON.parse(raw);
    if (typeof frame !== "object" || frame === null || !("type" in frame)) continue;
    if (frame.type !== "Action" && frame.type !== "Interaction") continue;
    return "command_id" in frame ? frame.command_id : undefined;
  }
  throw new Error("No game submission was sent");
}

function enterAcceptedFullMatch(adapter: ServerDraftAdapter, ws: MockWebSocket): void {
  const events = vi.fn();
  adapter.onEvent(events);
  receive(ws, "DraftMatchStart", {
    match_id: "r1-t0",
    round: 1,
    game_code: FULL_KEY.game_code,
    full_key: FULL_KEY,
    player_token: "match-draft-token",
    your_player: 0,
    opponent_name: "Bob",
    opponent_player: 1,
  });
  const startedState = matchState("accepted-full-start");
  receive(ws, "GameStarted", {
    state: startedState,
    your_player: 0,
    full_key: FULL_KEY,
  });
  expect(events).toHaveBeenCalledWith(expect.objectContaining({
    type: "gameStateUpdated",
    state: startedState,
  }));
  expect(adapter.currentPhase).toBe("match");
  ws.send.mockClear();
}

function deliverOwnershipStateUpdate(ws: MockWebSocket, marker: string): void {
  receive(ws, "StateUpdate", {
    state: matchState(`reply-${marker}`),
    events: [{ marker }],
    full_key: FULL_KEY,
  });
}

async function exerciseOverlappingSubmissionOwnership(
  ws: MockWebSocket,
  submitFirst: () => Promise<SubmitResult>,
  submitSecond: () => Promise<SubmitResult>,
): Promise<void> {
  const readFirst = trackRejection(submitFirst());
  const readSecond = trackRejection(submitSecond());

  deliverOwnershipStateUpdate(ws, "A");
  const [firstAfterA, secondAfterA] = await Promise.all([readFirst(), readSecond()]);
  const secondWasSent = submissionTypes(ws).length > 1;

  if (secondWasSent) deliverOwnershipStateUpdate(ws, "B");
  const firstAfterB = await readFirst();
  await readSecond();

  const secondErrorCode = typeof secondAfterA === "object" && secondAfterA !== null && "code" in secondAfterA
    ? secondAfterA.code
    : null;
  expect({
    secondWasSent,
    secondErrorCode,
    firstOwnsReplyA: deliveredEventMarker(firstAfterA) === "A",
    firstSettlesWithoutAnOrphan: deliveredEventMarker(firstAfterB) === "A",
  }).toEqual({
    secondWasSent: false,
    secondErrorCode: AdapterErrorCode.ACTION_NOT_SENT,
    firstOwnsReplyA: true,
    firstSettlesWithoutAnOrphan: true,
  });
}

describe("ServerDraftAdapter", () => {
  let adapter: ServerDraftAdapter;
  let ws: MockWebSocket;
  /** The answered create's id: no pending command owns it afterwards. */
  let createRequestId: number;

  beforeEach(async () => {
    MockWebSocket.last = null;
    adapter = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
    // Start a createDraft flow — this triggers attachSocket.
    const createPromise = adapter.createDraft({
      displayName: "Alice",
      setCodes: ["MKM"],
      kind: "Premier",
      public: true,
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      podSize: 8,
    });
    ws = await completeHandshake();
    // The create settles on its own correlated result.
    createRequestId = sentRequestId(ws, "CreateDraftWithSettings");
    answerCreated(ws, { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 });
    await createPromise;
  });

  afterEach(() => {
    adapter.dispose();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("sends a tagged Uniform source instead of legacy set codes", () => {
    const create = ws.send.mock.calls
      .map(([frame]) => JSON.parse(frame as string))
      .find((frame) => frame.type === "CreateDraftWithSettings");

    expect(create).toMatchObject({
      data: {
        source: { type: "Uniform", data: { set_codes: ["MKM"] } },
      },
    });
    expect(create.data).not.toHaveProperty("set_codes");
  });

  it("sends Chaos candidates without a client assignment schedule", async () => {
    MockWebSocket.last = null;
    const chaos = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
    const createPromise = chaos.createDraft({
      displayName: "Alice",
      source: { type: "Chaos", data: { candidate_codes: ["AAA", "BBB"] } },
      kind: "Premier",
      public: true,
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      podSize: 8,
    });
    const chaosWs = await completeHandshake();
    const create = chaosWs.send.mock.calls
      .map(([frame]) => JSON.parse(frame as string))
      .find((frame) => frame.type === "CreateDraftWithSettings");

    expect(create).toMatchObject({
      data: {
        source: { type: "Chaos", data: { candidate_codes: ["AAA", "BBB"] } },
      },
    });
    expect(JSON.stringify(create)).not.toContain("assignments");
    answerCreated(chaosWs, { draft_code: "CHAOS1", player_token: "tok", seat_index: 0 });
    await createPromise;
  });

  it("rejects a stale Full server before setup or draft updates can mutate state", async () => {
    MockWebSocket.last = null;
    const staleAdapter = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
    const listener = vi.fn();
    staleAdapter.onEvent(listener);
    const createPromise = staleAdapter.createDraft({
      displayName: "Alice",
      setCodes: ["MKM"],
      kind: "CommanderDraft",
      public: true,
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      podSize: 8,
    });

    await Promise.resolve();
    const staleWs = MockWebSocket.last!;
    staleWs.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "ServerHello",
        data: {
          server_version: "0.0.0-stale",
          build_commit: "stalehash",
          protocol_version: PROTOCOL_VERSION - 1,
          mode: "Full",
        },
      }),
    );

    await expect(createPromise).rejects.toThrow("older than supported");
    expect(staleWs.close).toHaveBeenCalledOnce();
    expect(staleWs.send).not.toHaveBeenCalled();
    expect(listener).toHaveBeenCalledWith(
      expect.objectContaining({
        type: "serverHello",
        compatible: false,
        info: expect.objectContaining({ protocolVersion: PROTOCOL_VERSION - 1, mode: "Full" }),
      }),
    );

    staleWs.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "DraftStateUpdate",
        data: {
          view: {
            ...createMockDraftView({ kind: "CommanderDraft", pick_selection_mode: "Ordered" }),
            pick_selection_mode: undefined,
          },
        },
      }),
    );

    expect(staleAdapter.currentDraftView).toBeNull();
    expect(listener).not.toHaveBeenCalledWith(
      expect.objectContaining({ type: "draftViewUpdated" }),
    );
  });

  it("transitions phase to match on DraftMatchStart", () => {
    expect(adapter.currentPhase).toBe("lobby");

    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "DraftMatchStart",
        data: {
          match_id: "r1-t0",
          round: 1,
          game_code: "GAME01",
          full_key: FULL_KEY,
          player_token: "gametok",
          your_player: 0,
          opponent_name: "Bob",
          opponent_player: 1,
        },
      }),
    );

    expect(adapter.currentPhase).toBe("match");
    expect(adapter.playerId).toBe(0);
    expect(adapter.currentMatchId).toBe("r1-t0");
  });

  it("reattaches once with the draft credential carried by DraftMatchStart", () => {
    const listener = vi.fn();
    adapter.onEvent(listener);
    const matchStart = {
      match_id: "r1-t0",
      round: 1,
      game_code: "GAME01",
      full_key: FULL_KEY,
      player_token: "match-draft-token",
      your_player: 0,
      opponent_name: "Bob",
      opponent_player: 1,
    };
    ws.send.mockClear();

    receive(ws, "DraftMatchStart", matchStart);

    expect(ws.send).toHaveBeenCalledExactlyOnceWith(
      JSON.stringify({
        type: "ReconnectDraft",
        data: {
          draft_code: "ABCD12",
          player_token: "match-draft-token",
          request_id: sentRequestId(ws, "ReconnectDraft"),
        },
      }),
    );

    ws.send.mockClear();
    receive(ws, "DraftMatchStart", matchStart);

    expect(ws.send).not.toHaveBeenCalled();
    expect(listener).toHaveBeenCalledTimes(1);
    expect(listener).toHaveBeenCalledWith(
      expect.objectContaining({ type: "matchStarting", matchId: "r1-t0" }),
    );
  });

  it("routes submitAction only during match phase", async () => {
    // Not in match phase yet — should throw.
    await expect(adapter.submitAction({ type: "PassPriority" }, 0)).rejects.toThrow(
      "Not in a match phase",
    );
  });

  describe("Issue #9319 pending submission reply ownership", () => {
    beforeEach(() => {
      enterAcceptedFullMatch(adapter, ws);
    });

    it("settles accepted ActionNoOp and releases the next Action and Interaction", async () => {
      const pendingStates: boolean[] = [];
      adapter.onEvent((event) => {
        if (event.type === "actionPendingChanged") pendingStates.push(event.pending);
      });

      const zeroCountCreate: GameAction = {
        type: "Debug",
        data: {
          type: "CreateCard",
          data: {
            card_name: "Lightning Bolt",
            owner: 0,
            zone: "Hand",
            run_etb: false,
            nonlegendary: false,
            creation_kind: "Card",
            count: 0,
          },
        },
      };
      const noOpPending = trackRejection(adapter.submitAction(zeroCountCreate, 0));
      expect(JSON.parse(ws.send.mock.calls[0][0] as string)).toEqual({
        type: "Action",
        data: { action: zeroCountCreate },
      });

      receive(ws, "ActionNoOp", undefined);
      const noOpOutcome = await noOpPending();

      const actionPending = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
      deliverOwnershipStateUpdate(ws, "reply-after-noop-action");
      const actionOutcome = await actionPending();

      const interactionPending = trackRejection(
        adapter.submitInteraction(interactionSubmission("after-noop"), 0),
      );
      deliverOwnershipStateUpdate(ws, "reply-after-noop-interaction");
      const interactionOutcome = await interactionPending();

      expect.soft(noOpOutcome).toMatchObject({
        resolvedWith: { events: [], log_entries: [] },
      });
      expect.soft(actionOutcome).toMatchObject({
        resolvedWith: { events: [{ marker: "reply-after-noop-action" }] },
      });
      expect.soft(interactionOutcome).toMatchObject({
        resolvedWith: { events: [{ marker: "reply-after-noop-interaction" }] },
      });
      expect.soft(submissionTypes(ws)).toEqual(["Action", "Action", "Interaction"]);
      expect.soft(pendingStates).toEqual([true, false, true, false, true, false]);
    });

    it("issue #9319 Action then Interaction keeps the first StateUpdate with its owner", async () => {
      await exerciseOverlappingSubmissionOwnership(
        ws,
        () => adapter.submitAction({ type: "PassPriority" }, 0),
        () => adapter.submitInteraction(interactionSubmission("overlap-interaction"), 0),
      );
    });

    it("issue #9319 Interaction then Interaction keeps the first StateUpdate with its owner", async () => {
      await exerciseOverlappingSubmissionOwnership(
        ws,
        () => adapter.submitInteraction(interactionSubmission("overlap-first"), 0),
        () => adapter.submitInteraction(interactionSubmission("overlap-second"), 0),
      );
    });

    it("claims the submission slot before pending notifications can re-enter", async () => {
      let reentrant: Promise<SubmitResult> | undefined;
      let didReenter = false;
      adapter.onEvent((event) => {
        if (event.type === "actionPendingChanged" && event.pending && !didReenter) {
          didReenter = true;
          reentrant = adapter.submitInteraction(interactionSubmission("reentrant"), 0);
        }
      });

      const first = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
      const second = trackRejection(reentrant!);
      deliverOwnershipStateUpdate(ws, "A");
      const [firstResult, secondResult] = await Promise.all([first(), second()]);

      expect(submissionTypes(ws)).toEqual(["Action"]);
      expect(deliveredEventMarker(firstResult)).toBe("A");
      expect(secondResult).toMatchObject({ code: AdapterErrorCode.ACTION_NOT_SENT });
    });

    it("releases the slot after an engine rejection", async () => {
      const first = adapter.submitAction({ type: "PassPriority" }, 0);
      ws.dispatchSynthetic("message", JSON.stringify({
        type: "ActionRejected",
        data: { rejection: { code: "invalid_action", disposition: "invalid", message: "Action rejected", related_object_ids: [] } },
      }));
      await expect(first).rejects.toMatchObject({ code: "ACTION_REJECTED" });

      const next = trackRejection(adapter.submitInteraction(interactionSubmission("after-rejection"), 0));
      expect(submissionTypes(ws)).toEqual(["Action", "Interaction"]);
      deliverOwnershipStateUpdate(ws, "reply-after-rejection");
      await expect(next()).resolves.toMatchObject({
        resolvedWith: { events: [{ marker: "reply-after-rejection" }] },
      });
    });

    it("issue #9319 sequential Action and Interaction submissions remain usable", async () => {
      const action = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
      deliverOwnershipStateUpdate(ws, "A");
      await expect(action()).resolves.toMatchObject({
        resolvedWith: { events: [{ marker: "A" }] },
      });

      const interaction = trackRejection(adapter.submitInteraction(interactionSubmission("sequential-one"), 0));
      deliverOwnershipStateUpdate(ws, "B");
      await expect(interaction()).resolves.toMatchObject({
        resolvedWith: { events: [{ marker: "B" }] },
      });

      const nextInteraction = trackRejection(adapter.submitInteraction(interactionSubmission("sequential-two"), 0));
      deliverOwnershipStateUpdate(ws, "C");
      await expect(nextInteraction()).resolves.toMatchObject({
        resolvedWith: { events: [{ marker: "C" }] },
      });
    });
  });

  it("rejects createDraft when the post-handshake setup frame cannot be sent", async () => {
    MockWebSocket.last = null;
    const setupFailingAdapter = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
    const createPromise = setupFailingAdapter.createDraft({
      displayName: "Alice",
      setCodes: ["MKM"],
      kind: "Premier",
      public: true,
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      podSize: 8,
    });
    await Promise.resolve();
    const setupWs = MockWebSocket.last!;
    setupWs.send
      .mockImplementationOnce(() => undefined)
      .mockImplementationOnce(() => {
        throw new Error("InvalidStateError");
      });

    setupWs.dispatchSynthetic("message", SERVER_HELLO);

    await expect(createPromise).rejects.toThrow("Failed to send setup frame");
  });

  it("rejects submitAction and clears pending state when the socket throws on send", async () => {
    const listener = vi.fn();
    adapter.onEvent(listener);
    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "DraftMatchStart",
        data: {
          match_id: "r1-t0",
          round: 1,
          game_code: "GAME01",
          full_key: FULL_KEY,
          player_token: "gametok",
          your_player: 0,
          opponent_name: "Bob",
          opponent_player: 1,
        },
      }),
    );
    receive(ws, "GameStarted", { state: matchState("send-failure-ready"), your_player: 0, full_key: FULL_KEY });
    ws.send.mockImplementationOnce(() => {
      throw new Error("InvalidStateError");
    });

    await expect(
      adapter.submitAction({ type: "PassPriority" }, 0),
    ).rejects.toThrow("Failed to send action");

    expect(listener).toHaveBeenCalledWith(
      expect.objectContaining({ type: "actionPendingChanged", pending: false }),
    );
    expect(listener).toHaveBeenCalledWith(
      expect.objectContaining({ type: "error" }),
    );

    const next = adapter.submitInteraction(interactionSubmission("after-send-failure"), 0);
    receive(ws, "ActionRejected", {
      rejection: {
        code: "invalid_action",
        disposition: "invalid",
        message: "Action rejected",
        related_object_ids: [],
      },
    });
    await expect(next).rejects.toMatchObject({ code: "ACTION_REJECTED" });
  });

  it("settles a game submission whose frame cannot be written before announcing the failure, even when the error listener throws", async () => {
    enterAcceptedFullMatch(adapter, ws);
    const pending: boolean[] = [];
    adapter.onEvent((event) => { if (event.type === "actionPendingChanged") pending.push(event.pending); });
    const messages: string[] = [];
    const sentinel = new Error("listener sentinel");
    const off = adapter.onEvent((event) => {
      if (event.type !== "error") return;
      messages.push(event.message);
      throw sentinel;
    });
    ws.send.mockImplementationOnce(() => { throw new Error("socket send sentinel"); });

    const read = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
    const failed = await read();
    expect(failed).toBeInstanceOf(AdapterError);
    expect(failed).toMatchObject({ code: "WS_CLOSED", message: "Failed to send action" });
    // Reach: the frame reached the transport, which threw, and the listener saw that failure.
    expect(submissionTypes(ws)).toEqual(["Action"]);
    expect(messages).toEqual(["Failed to send message: socket send sentinel"]);
    expect(pending).toEqual([true, false]);

    off();
    const next = trackRejection(adapter.submitInteraction(interactionSubmission("after-listener-failure"), 0));
    expect(submissionTypes(ws)).toEqual(["Action", "Interaction"]);
    expect(await next()).toBe("never settled");
    receive(ws, "ActionRejected", {
      rejection: {
        code: "invalid_action",
        disposition: "invalid",
        message: "Action rejected",
        related_object_ids: [],
      },
    });
    expect(await next()).toMatchObject({ code: "ACTION_REJECTED" });
  });

  it("returns to between_rounds after GameOver", () => {
    // Enter match phase first.
    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "DraftMatchStart",
        data: {
          match_id: "r1-t0",
          round: 1,
          game_code: "GAME01",
          full_key: FULL_KEY,
          player_token: "gametok",
          your_player: 0,
          opponent_name: "Bob",
          opponent_player: 1,
        },
      }),
    );
    expect(adapter.currentPhase).toBe("match");

    // Simulate GameOver.
    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "GameOver",
        data: { winner: 0, reason: "opponent conceded" },
      }),
    );

    expect(adapter.currentPhase).toBe("between_rounds");
  });

  it("emits log entries for unsolicited match StateUpdate messages", () => {
    const listener = vi.fn();
    adapter.onEvent(listener);
    const state = matchState("server-draft-unsolicited");
    const logEntries = [debugLogEntry("AI guesses Land")];

    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "DraftMatchStart",
        data: {
          match_id: "r1-t0",
          round: 1,
          game_code: "GAME01",
          full_key: FULL_KEY,
          player_token: "gametok",
          your_player: 0,
          opponent_name: "Bob",
          opponent_player: 1,
        },
      }),
    );

    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "GameStarted",
        data: {
          state: matchState("server-draft-started"),
          your_player: 0,
          full_key: FULL_KEY,
        },
      }),
    );
    listener.mockClear();

    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "StateUpdate",
        data: {
          state,
          events: [],
          log_entries: logEntries,
          legal_actions: [],
          auto_pass_recommended: false,
          full_key: FULL_KEY,
        },
      }),
    );

    expect(listener).toHaveBeenCalledWith(
      expect.objectContaining({
        type: "gameStateUpdated",
        state,
        events: [],
        logEntries,
      }),
    );
  });

  it("caches GameStarted interaction and per-object action data", async () => {
    const state = matchState("server-draft-started");

    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "DraftMatchStart",
        data: {
          match_id: "r1-t0",
          round: 1,
          game_code: "GAME01",
          full_key: FULL_KEY,
          player_token: "gametok",
          your_player: 0,
          opponent_name: "Bob",
          opponent_player: 1,
        },
      }),
    );
    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "GameStarted",
        data: {
          state,
          your_player: 0,
          full_key: FULL_KEY,
          legal_actions_by_object: objectActions,
          viewer_interaction: viewerInteraction,
        },
      }),
    );

    await expect(adapter.getLegalActions()).resolves.toMatchObject({
      legalActionsByObject: objectActions,
      viewerInteraction,
    });
  });

  it("caches StateUpdate interaction and per-object action data", async () => {
    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "DraftMatchStart",
        data: {
          match_id: "r1-t0",
          round: 1,
          game_code: "GAME01",
          full_key: FULL_KEY,
          player_token: "gametok",
          your_player: 0,
          opponent_name: "Bob",
          opponent_player: 1,
        },
      }),
    );
    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "GameStarted",
        data: {
          state: matchState("server-draft-started"),
          your_player: 0,
          full_key: FULL_KEY,
        },
      }),
    );
    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "StateUpdate",
        data: {
          state: matchState("server-draft-update"),
          events: [],
          full_key: FULL_KEY,
          legal_actions_by_object: objectActions,
          viewer_interaction: viewerInteraction,
        },
      }),
    );

    await expect(adapter.getLegalActions()).resolves.toMatchObject({
      legalActionsByObject: objectActions,
      viewerInteraction,
    });
  });

  it("accepts game frames only for the Full generation announced by the draft", async () => {
    const listener = vi.fn();
    adapter.onEvent(listener);
    const staleKey = { game_code: "GAME01", generation: 6 };
    receive(ws, "DraftMatchStart", {
      match_id: "r1-t0",
      round: 1,
      game_code: "GAME01",
      full_key: FULL_KEY,
      player_token: "gametok",
      your_player: 0,
      opponent_name: "Bob",
      opponent_player: 1,
    });
    receive(ws, "GameStarted", {
      state: matchState("stale-start"),
      your_player: 0,
      full_key: staleKey,
    });
    await expect(adapter.getState()).rejects.toThrow("No game state available");

    receive(ws, "GameStarted", {
      state: matchState("current-start"),
      your_player: 0,
      full_key: FULL_KEY,
    });
    listener.mockClear();
    receive(ws, "StateUpdate", {
      state: matchState("stale-update"),
      events: [],
      full_key: staleKey,
    });
    receive(ws, "OpponentDisconnected", { grace_seconds: 30, full_key: staleKey });

    await expect(adapter.getState()).resolves.toMatchObject({ label: "current-start" });
    expect(listener).not.toHaveBeenCalled();

    receive(ws, "StateUpdate", {
      state: matchState("current-update"),
      events: [],
      full_key: FULL_KEY,
    });
    receive(ws, "OpponentDisconnected", { grace_seconds: 30, full_key: FULL_KEY });
    receive(ws, "OpponentReconnected", { full_key: FULL_KEY });

    await expect(adapter.getState()).resolves.toMatchObject({ label: "current-update" });
    expect(listener).toHaveBeenCalledWith({
      type: "opponentDisconnected",
      graceSeconds: 30,
    });
    expect(listener).toHaveBeenCalledWith({ type: "opponentReconnected" });
  });

  it("does not send ReportMatchResult on GameOver", () => {
    // Enter match phase.
    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "DraftMatchStart",
        data: {
          match_id: "r1-t0",
          round: 1,
          game_code: "GAME01",
          full_key: FULL_KEY,
          player_token: "gametok",
          your_player: 0,
          opponent_name: "Bob",
          opponent_player: 1,
        },
      }),
    );
    ws.send.mockClear();

    // Simulate GameOver.
    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "GameOver",
        data: { winner: 0, reason: "life total" },
      }),
    );

    // Verify no ReportMatchResult was sent.
    for (const call of ws.send.mock.calls) {
      const msg = JSON.parse(call[0] as string);
      expect(msg.type).not.toBe("DraftAction");
      expect(msg.data?.action?.type).not.toBe("ReportMatchResult");
    }
  });

  it("submitPick sends DraftAction with correct seat", async () => {
    const card = cutoverCard("card-001");
    await receiveDraftView(adapter, ws, createMockDraftView({
      current_pack: [card], required_pick_count: 1,
    }));
    ws.send.mockClear();
    const pickPromise = adapter.submitPick(["card-001"]);

    // Verify the sent message.
    expect(ws.send).toHaveBeenCalledWith(
      JSON.stringify({
        type: "DraftAction",
        data: {
          draft_code: "ABCD12",
          action: { type: "Pick", data: { seat: 0, card_instance_ids: ["card-001"] } },
          request_id: sentRequestId(ws, "DraftAction"),
        },
      }),
    );

    // Resolve the pending pick with its own result.
    answerApplied(ws, createMockDraftView({ pick_number: 1, pool: [card] }));

    const result = await pickPromise;
    expect(result.pick_number).toBe(1);
  });

  it("submitDeck sends DraftAction carrying the commander designation", async () => {
    // This file is the run's one TYPECHECK-BLIND payload: `private send(msg:
    // unknown)` means neither `tsc` nor the adapter's own type can see a skew.
    // `JSON.stringify` equality is what makes this discriminate — it reds if
    // `commanders` is OMITTED, MISNAMED (`commander`, `commanderNames`), or
    // MISORDERED relative to `main_deck`. The key order deliberately mirrors
    // the Rust struct's field order (`seat`, `main_deck`, `commanders`), and
    // the frame's `request_id` follows `action`; serde does not care, but
    // pinning it makes a future reorder visible.
    ws.send.mockClear();
    const deckPromise = adapter.submitDeck(
      ["Plains", "Island"],
      ["Kenrith, the Returned King"],
    );
    await drainArt();

    expect(ws.send).toHaveBeenCalledWith(
      JSON.stringify({
        type: "DraftAction",
        data: {
          draft_code: "ABCD12",
          action: {
            type: "SubmitDeck",
            data: {
              seat: 0,
              main_deck: ["Plains", "Island"],
              commanders: ["Kenrith, the Returned King"],
            },
          },
          request_id: sentRequestId(ws, "DraftAction"),
        },
      }),
    );

    answerApplied(ws, createMockDraftView({ pick_number: 2 }));

    const result = await deckPromise;
    expect(result.pick_number).toBe(2);
  });

  describe("owner printing preparation (V9–V11)", () => {
    beforeEach(() => {
      ws.send.mockClear();
      usePreferencesStore.setState({
        artChain: [{ type: "newest" }],
        artOverrides: { Plains: { scryfallId: "a", setCode: "ignored", collectorNumber: "ignored" } },
      });
    });

    it("emits exact main-only owner bytes and clears art on an empty-preference resubmission", async () => {
      const pending = adapter.submitDeck(["Plains", "Island"], ["Plains"]);
      await drainArt();
      expect(ws.send.mock.calls).toEqual([[`{"type":"DraftAction","data":{"draft_code":"ABCD12","action":{"type":"SubmitDeck","data":{"seat":0,"main_deck":["Plains","Island"],"commanders":["Plains"],"printings":[{"section":"main_deck","name":"Plains","count":1,"printing":{"set_code":"lea","collector_number":"001"}},{"section":"main_deck","name":"Island","count":1,"printing":{"set_code":"leb","collector_number":"002"}}]}},"request_id":${sentRequestId(ws, "DraftAction")}}}`]]);
      expect(artIO.bounds).toHaveBeenCalledWith(MAIN_ART);
      answerApplied(ws, createMockDraftView({ status: "Deckbuilding" }));
      await pending;
      usePreferencesStore.setState({ artChain: [], artOverrides: {} });
      artIO.face.mockClear();
      artIO.bounds.mockClear();
      ws.send.mockClear();
      const replacement = adapter.submitDeck(["Plains"], []);
      await drainArt();
      expect(ws.send.mock.calls).toEqual([[`{"type":"DraftAction","data":{"draft_code":"ABCD12","action":{"type":"SubmitDeck","data":{"seat":0,"main_deck":["Plains"],"commanders":[]}},"request_id":${sentRequestId(ws, "DraftAction")}}}`]]);
      expect(artIO.face).not.toHaveBeenCalled();
      expect(artIO.bounds).not.toHaveBeenCalled();
      answerApplied(ws, createMockDraftView({ pick_number: 8 }));
      await expect(replacement).resolves.toMatchObject({ pick_number: 8 });
    });

    it("sends the selected foil-only FIN printing as art-only in native SubmitDeck", async () => {
      const name = "Squall, SeeD Mercenary";
      const surge = {
        ...ART_A,
        id: "51df7137-8bfc-4140-b436-88834bd78b73", set: "fin", collector_number: "547",
        games: ["paper", "mtgo"], finishes: ["foil"], promo_types: ["surgefoil"],
      };
      artIO.catalog.mockResolvedValue([surge]);
      artIO.resolveFinishes.mockClear();
      usePreferencesStore.setState({
        artOverrides: { [name]: { scryfallId: surge.id, setCode: "fin", collectorNumber: "547" } },
      });
      const pending = adapter.submitDeck([name], []);
      await drainArt();
      const frame = JSON.parse(ws.send.mock.calls[0][0]);
      expect(frame.data.action).toEqual({
        type: "SubmitDeck",
        data: {
          seat: 0, main_deck: [name], commanders: [],
          printings: [{
            section: "main_deck", name, count: 1,
            printing: { set_code: "fin", collector_number: "547" },
          }],
        },
      });
      expect(artIO.resolveFinishes).not.toHaveBeenCalled();
      answerApplied(ws, createMockDraftView({ pick_number: 9 }));
      await expect(pending).resolves.toMatchObject({ pick_number: 9 });
    });

    it("binds one deep preference snapshot and both name arrays before metadata awaits", async () => {
      const metadata = heldArt<PrintingEntry[]>();
      artIO.catalog.mockReturnValue(metadata.promise);
      const readPreferences = vi.spyOn(usePreferencesStore, "getState");
      const main = ["Plains", "Island"];
      const commanders = ["Plains"];
      const pending = adapter.submitDeck(main, commanders);
      await drainArt();
      expect(readPreferences).toHaveBeenCalledTimes(1);
      const preferences = usePreferencesStore.getState();
      preferences.artOverrides.Plains.scryfallId = "b";
      preferences.artChain[0].type = "oldest";
      main[0] = "Mountain";
      commanders[0] = "Island";
      metadata.resolve([ART_B, ART_A]);
      await drainArt();
      expect(readPreferences).toHaveBeenCalledTimes(2); // one explicit read above, no continuation read
      expect(JSON.parse(ws.send.mock.calls[0][0]).data.action.data).toEqual({
        seat: 0, main_deck: ["Plains", "Island"], commanders: ["Plains"], printings: MAIN_ART,
      });
      answerApplied(ws, createMockDraftView());
      await pending;
      const next = adapter.submitDeck(["Plains", "Island"], commanders);
      await drainArt();
      expect(JSON.parse(ws.send.mock.calls[1][0]).data.action.data).toEqual({
        seat: 0, main_deck: ["Plains", "Island"], commanders: ["Island"],
        printings: [
          { ...MAIN_ART[0], printing: MAIN_ART[1].printing },
          { ...MAIN_ART[1], printing: MAIN_ART[0].printing },
        ],
      });
      answerApplied(ws, createMockDraftView());
      await next;
    });

    it("nativeSubmitSendsCapturedCopiesAndArtOnItsOwnRequest", async () => {
      const metadata = heldArt<PrintingEntry[]>();
      const plains: PrintingEntry = {
        id: "d595ba72-3334-48f4-9ea9-a43f5e824aa8", set: "isd", set_name: "Innistrad",
        collector_number: "250", released_at: "2011-09-30", border_color: "black",
        frame_effects: [], full_art: false, faces: [], finishes: ["nonfoil", "foil"],
      };
      usePreferencesStore.setState({
        artOverrides: { Plains: { scryfallId: plains.id, setCode: plains.set, collectorNumber: plains.collector_number } },
      });
      artIO.catalog.mockImplementation(async (name: string) => name === "Plains" ? metadata.promise : []);
      const main = ["Walking Corpse", "Plains", "Walking Corpse"];
      const commanders: string[] = [];
      const copies = ["isd-foil", null, "isd-nonfoil"];
      const settled = vi.fn();
      const pending = adapter.submitDeck(main, commanders, undefined, copies).then(settled);
      await drainArt();
      expect(artIO.catalog).toHaveBeenCalledWith("Plains");
      expect(ws.send).not.toHaveBeenCalled();
      main[0] = "Island";
      commanders.push("Kenrith, the Returned King");
      copies.reverse();
      metadata.resolve([plains]);
      await drainArt();
      expect(JSON.parse(ws.send.mock.calls[0][0]).data.action).toEqual({
        type: "SubmitDeck",
        data: {
          seat: 0, main_deck: ["Walking Corpse", "Plains", "Walking Corpse"], commanders: [],
          copy_selection: ["isd-foil", null, "isd-nonfoil"],
          printings: [{
            section: "main_deck", name: "Plains", count: 1,
            printing: { set_code: "isd", collector_number: "250" },
          }],
        },
      });
      acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: null, view: createMockDraftView() } },
        sentRequestId(ws, "DraftAction") + 1);
      await drainArt();
      expect(settled).not.toHaveBeenCalled();
      const accepted = createMockDraftView({ pick_number: 12 });
      answerApplied(ws, accepted);
      await pending;
      expect(settled).toHaveBeenCalledExactlyOnceWith(accepted);

      usePreferencesStore.setState({ artChain: [], artOverrides: {} });
      const explicitEmpty = adapter.submitDeck([], [], undefined, []);
      await drainArt();
      expect(JSON.parse(ws.send.mock.lastCall![0]).data.action.data.copy_selection).toEqual([]);
      answerApplied(ws, accepted);
      await expect(explicitEmpty).resolves.toEqual(accepted);
    });

    it.each(["lookup", "bounds"])("omits the WHOLE sidecar at the shared deadline with held %s and never sends late art", async (stage) => {
      vi.useFakeTimers();
      const metadata = heldArt<PrintingEntry[]>();
      const bounds = heldArt<void>();
      artIO.catalog.mockImplementation((name: string) => name === "Island" ? metadata.promise : Promise.resolve([ART_B, ART_A]));
      if (stage === "bounds") artIO.bounds.mockReturnValue(bounds.promise);
      const pending = adapter.submitDeck(["Plains", "Island"], []);
      await drainArt();
      expect(artIO.catalog).toHaveBeenCalledWith("Plains");
      expect(artIO.catalog).toHaveBeenCalledWith("Island");
      await vi.advanceTimersByTimeAsync(3000);
      if (stage === "bounds") {
        metadata.resolve([ART_B, ART_A]);
        await drainArt();
        expect(artIO.bounds).toHaveBeenCalledWith(MAIN_ART);
      }
      await vi.advanceTimersByTimeAsync(1999);
      expect(ws.send).not.toHaveBeenCalled();
      await vi.advanceTimersByTimeAsync(1);
      const frames = ws.send.mock.calls.filter(([raw]) => JSON.parse(raw).type === "DraftAction");
      expect(frames).toEqual([[`{"type":"DraftAction","data":{"draft_code":"ABCD12","action":{"type":"SubmitDeck","data":{"seat":0,"main_deck":["Plains","Island"],"commanders":[]}},"request_id":${sentRequestId(ws, "DraftAction")}}}`]]);
      answerApplied(ws, createMockDraftView({ pick_number: 9 }));
      await expect(pending).resolves.toMatchObject({ pick_number: 9 });
      metadata.resolve([ART_B, ART_A]);
      bounds.resolve(undefined);
      await drainArt();
      expect(ws.send.mock.calls.filter(([raw]) => JSON.parse(raw).type === "DraftAction")).toEqual(frames);
    });

    it("retains annotated art when the complete bounds check finishes at 4999 ms", async () => {
      vi.useFakeTimers();
      const bounds = heldArt<void>();
      artIO.bounds.mockReturnValue(bounds.promise);
      const pending = adapter.submitDeck(["Plains", "Island"], []);
      await drainArt();
      expect(artIO.bounds).toHaveBeenCalledWith(MAIN_ART);
      await vi.advanceTimersByTimeAsync(4999);
      expect(ws.send).not.toHaveBeenCalled();
      bounds.resolve(undefined);
      await drainArt();
      expect(JSON.parse(ws.send.mock.calls[0][0]).data.action.data.printings).toEqual(MAIN_ART);
      answerApplied(ws, createMockDraftView());
      await pending;
    });

    it("sends legal names without art on bounds rejection, then accepts a live annotated retry", async () => {
      artIO.bounds.mockRejectedValueOnce(new Error("engine bound"));
      const pending = adapter.submitDeck(["Plains", "Island"], []);
      await drainArt();
      expect(JSON.parse(ws.send.mock.calls[0][0]).data.action.data).toEqual({
        seat: 0, main_deck: ["Plains", "Island"], commanders: [],
      });
      expect(artIO.bounds).toHaveBeenCalledWith(MAIN_ART);
      answerApplied(ws, createMockDraftView());
      await pending;
      const next = adapter.submitDeck(["Plains", "Island"], []);
      await drainArt();
      expect(JSON.parse(ws.send.mock.calls[1][0]).data.action.data.printings).toEqual(MAIN_ART);
      answerApplied(ws, createMockDraftView());
      await next;
    });

    it.each(["DraftStateUpdate", "unowned Joined result"])("keeps preparation ownership through an unsolicited %s and refuses every competing action", async (type) => {
      const metadata = heldArt<PrintingEntry[]>();
      artIO.catalog.mockReturnValue(metadata.promise);
      const settled = vi.fn();
      const pending = adapter.submitDeck(["Plains", "Island"], []).then(settled, settled);
      await drainArt();
      const before = adapter.currentDraftView;
      const view = createMockDraftView({ status: "Deckbuilding", pick_number: 17 });
      if (type === "DraftStateUpdate") {
        receive(ws, type, { view });
      } else {
        // No pending command owns this id: the create's was answered, and the
        // deck owns none until its frame is written.
        receive(ws, "DraftCommandAccepted", {
          request_id: createRequestId,
          result: { type: "Joined", data: { draft_code: "ABCD12", player_token: "tok123", seat_index: 0, view } },
        });
      }
      await drainArt();
      if (type === "DraftStateUpdate") {
        expect(adapter.currentDraftView).toEqual(view);
        expect(adapter.currentPhase).toBe("deckbuilding");
      } else {
        // An unowned result installs nothing.
        expect(adapter.currentDraftView).toBe(before);
        expect(adapter.currentPhase).toBe("lobby");
      }
      expect(settled).not.toHaveBeenCalled();
      const competing = vi.fn();
      void adapter.submitDeck(["Island"], []).then(competing, competing);
      await drainArt();
      expect(competing).toHaveBeenCalledWith(expect.objectContaining({ message: expect.stringContaining("still in flight") }));
      await expect(adapter.submitPick(["card"])).rejects.toThrow("still in flight");
      await expect(adapter.submitSharedStackDecision(0, "Take")).rejects.toThrow("still in flight");
      await expect(adapter.joinDraft("OTHER1", "Bob")).rejects.toThrow("still in flight");
      expect(ws.send).not.toHaveBeenCalled();
      metadata.resolve([ART_B, ART_A]);
      await drainArt();
      expect(JSON.parse(ws.send.mock.calls[0][0]).data.action.data.printings).toEqual(MAIN_ART);
      answerApplied(ws, createMockDraftView({ pick_number: 18 }));
      await pending;
      expect(settled).toHaveBeenCalledWith(expect.objectContaining({ pick_number: 18 }));
    });

    it("ignores an earlier action's rejection while preparation has sent nothing, then submits on the same slot", async () => {
      const metadata = heldArt<PrintingEntry[]>();
      artIO.catalog.mockReturnValue(metadata.promise);
      const rejectedEvents: string[] = [];
      adapter.onEvent((event) => {
        if (event.type === "draftActionRejected") rejectedEvents.push(event.reason);
      });
      const pending = adapter.submitDeck(["Plains", "Island"], []);
      const readOutcome = trackRejection(pending);
      await drainArt();
      expect(ws.send).not.toHaveBeenCalled();
      // Nothing has been sent, so this refusal can only answer an EARLIER
      // command; no pending command owns it, so it settles and announces nothing.
      receive(ws, "DraftCommandRefused", {
        request_id: createRequestId,
        refusal: { type: "Rejected", data: { reason: "PileNotActive" } },
      });
      expect(await readOutcome()).toBe("never settled");
      expect(rejectedEvents).toEqual([]);
      expect(ws.send).not.toHaveBeenCalled();
      metadata.resolve([ART_B, ART_A]);
      await drainArt();
      expect(JSON.parse(ws.send.mock.calls[0][0]).data.action.data.printings).toEqual(MAIN_ART);
      answerApplied(ws, createMockDraftView({ pick_number: 20 }));
      await expect(pending).resolves.toMatchObject({ pick_number: 20 });
    });

    it("still rejects a submission the server refuses AFTER it was sent", async () => {
      const pending = adapter.submitDeck(["Plains", "Island"], []);
      await drainArt();
      expect(ws.send.mock.calls).toHaveLength(1);
      answerRejected(ws, "DraftAction", "DeckInvalid");
      await expect(pending).rejects.toThrow("DeckInvalid");
    });

    it.each(["player_token", "socket", "closed"])("revalidates %s after preparation rather than sending stale names", async (changed) => {
      const metadata = heldArt<PrintingEntry[]>();
      artIO.catalog.mockReturnValue(metadata.promise);
      const pending = adapter.submitDeck(["Plains"], []);
      const rejected = vi.fn();
      void pending.then(rejected, rejected);
      await drainArt();
      let live = ws;
      if (changed === "socket") {
        const reconnecting = adapter.reconnectDraft();
        live = await completeHandshake();
        // A reconnect settles on its own correlated result.
        answerReconnected(live, createMockDraftView());
        await reconnecting;
        live.send.mockClear();
      } else if (changed === "closed") {
        ws.readyState = 3;
      } else {
        // A new match's transition replaces the seat's token on the same
        // socket (and writes the match's own reattach there).
        receive(ws, "DraftMatchStart", {
          match_id: "r1-t0", round: 1, game_code: FULL_KEY.game_code, full_key: FULL_KEY,
          player_token: "REPLACED", your_player: 0, opponent_name: "Bob", opponent_player: 1,
        });
      }
      metadata.resolve([ART_B, ART_A]);
      await drainArt();
      expect(rejected).toHaveBeenCalledWith(expect.objectContaining({ message: "Draft session changed during deck preparation" }));
      const draftActions = (socket: MockWebSocket) => writtenFrames(socket).filter((frame) => frame.type === "DraftAction");
      if (changed === "player_token") {
        // The match transition wrote its own ReconnectDraft on `ws`; no deck left.
        expect(draftActions(ws)).toEqual([]);
      } else {
        expect(ws.send).not.toHaveBeenCalled();
        expect(live.send).not.toHaveBeenCalled();
      }
      ws.readyState = MockWebSocket.OPEN;
      const next = adapter.submitDeck(["Plains"], []);
      await drainArt();
      const [submitted] = draftActions(live);
      expect((submitted?.data?.action as { data: { printings: unknown } }).data.printings).toEqual([MAIN_ART[0]]);
      answerApplied(live, createMockDraftView());
      await next;
    });

    it.each(["close", "error", "dispose"])("cancels held work on %s without sending or clearing a successor's slot", async (cancel) => {
      const metadata = heldArt<PrintingEntry[]>();
      artIO.catalog.mockReturnValueOnce(metadata.promise);
      const pending = adapter.submitDeck(["Plains"], []);
      const rejected = expect(pending).rejects.toThrow();
      await drainArt();
      if (cancel === "close") {
        ws.readyState = MockWebSocket.CLOSED;
        ws.dispatchSynthetic("close");
      } else if (cancel === "error") ws.onerror?.();
      else adapter.dispose();
      await rejected;
      let live = ws;
      let successor: Promise<DraftPlayerView>;
      if (cancel === "dispose") {
        successor = adapter.joinDraft("NEXT12", "Next");
        live = await completeHandshake();
      } else {
        if (cancel === "close") {
          const reconnected = adapter.reconnectDraft();
          live = await completeHandshake();
          answerReconnected(live, createMockDraftView());
          await reconnected;
        }
        successor = adapter.submitSharedStackDecision(0, "Take");
      }
      const successorSettled = vi.fn();
      void successor.then(successorSettled, successorSettled);
      const before = live.send.mock.calls.slice();
      metadata.resolve([ART_B, ART_A]);
      await drainArt();
      expect(live.send.mock.calls).toEqual(before);
      expect(successorSettled).not.toHaveBeenCalled();
      if (cancel === "dispose") {
        answerJoined(live, createMockDraftView({ pick_number: 19 }), {
          draft_code: "NEXT12", player_token: "next-token", seat_index: 1,
        });
      } else {
        answerApplied(live, createMockDraftView({ pick_number: 19 }));
      }
      await drainArt();
      expect(successorSettled).toHaveBeenCalledWith(expect.objectContaining({ pick_number: 19 }));
      await expect(successor).resolves.toMatchObject({ pick_number: 19 });
      expect(ws.send.mock.calls.some(([raw]) => JSON.parse(raw).data?.action?.type === "SubmitDeck")).toBe(false);
    });

    it("releases owned callbacks after send or preference-capture failure", async () => {
      ws.send.mockImplementationOnce(() => { throw new Error("send failed"); });
      await expect(adapter.submitDeck(["Plains"], [])).rejects.toThrow("Failed to send draft action");
      const preferences = vi.spyOn(usePreferencesStore, "getState").mockImplementationOnce(() => { throw new Error("capture failed"); });
      await expect(adapter.submitDeck(["Plains"], [])).rejects.toThrow("capture failed");
      preferences.mockRestore();
      const next = adapter.submitDeck(["Plains"], []);
      await drainArt();
      expect(JSON.parse(ws.send.mock.lastCall![0]).data.action.data.printings).toEqual([MAIN_ART[0]]);
      answerApplied(ws, createMockDraftView());
      await next;
    });
  });

  /**
   * ONE SLOT, ONE ACTION. `draftResolve`/`draftReject` is a single pair, and
   * every submit path used to assign straight into it. A second action
   * overwrote the first's callbacks; the next answer then resolved only the
   * survivor and nulled both, so the first caller's promise never settled at
   * all -- a permanently pending `await`, not a lost result.
   *
   * REVERT-FAILING: drop the `claimDraftAction` guard back to bare assignment
   * and the first leg reds (the second action is accepted) and the last leg
   * hangs until the test times out (the pick never settles).
   */
  it("refuses a second draft action while one is still in flight", async () => {
    const card = cutoverCard("card-inflight");
    await receiveDraftView(adapter, ws, createMockDraftView({
      current_pack: [card], required_pick_count: 1,
    }));
    const pickPromise = adapter.submitPick(["card-inflight"]);

    // The intruder is refused IMMEDIATELY and by name, rather than silently
    // taking the slot.
    await expect(adapter.submitDeck(["deck-card"], [])).rejects.toThrow(
      /Another draft action is still in flight; SubmitDeck was not sent/,
    );

    // Reach guard: exactly one action reached the wire. Without this the
    // rejection above could be satisfied by an adapter that sends nothing.
    const draftActions = ws.send.mock.calls.filter(([raw]) =>
      typeof raw === "string" && raw.includes("\"DraftAction\""));
    expect(draftActions).toHaveLength(1);

    // THE POINT. The first action is untouched by the refusal and still settles.
    answerApplied(ws, createMockDraftView({ pick_number: 7, pool: [card] }));
    await expect(pickPromise).resolves.toMatchObject({ pick_number: 7 });
  });

  /**
   * THE RELEASE PATH, ON THE ROUTE THAT REJECTS.
   *
   * This is the leg whose failure is WORSE than the bug the guard fixes. The
   * gate reads "in flight" off the callback pair itself, so a settle site that
   * rejects without nulling BOTH callbacks leaves the slot claimed forever and
   * every later action for the rest of the session is refused with "Another
   * draft action is still in flight" -- a permanent wedge, where the unguarded
   * behaviour merely stranded one promise.
   *
   * The action's `DraftCommandRefused` is the live rejection route (a refused
   * pick, a refused shared-stack decision), so it is the one that has to release.
   */
  it("releases the action slot when the server rejects the action", async () => {
    const rejected = adapter.submitPick(["card-refused"]);
    answerRejected(ws, "DraftAction", "PileNotActive");
    await expect(rejected).rejects.toThrow("PileNotActive");

    const card = cutoverCard("card-after-refusal");
    await receiveDraftView(adapter, ws, createMockDraftView({
      current_pack: [card], required_pick_count: 1,
    }));
    // THE CLAIM: the next action is accepted, not refused as "still in flight".
    const next = adapter.submitPick(["card-after-refusal"]);
    answerApplied(ws, createMockDraftView({ pick_number: 9, pool: [card] }));
    await expect(next).resolves.toMatchObject({ pick_number: 9 });
  });

  it.each([
    ["Pick", "the transport throws"],
    ["Pick", "the socket is not open"],
    ["SharedStackDecision", "the transport throws"],
    ["SharedStackDecision", "the socket is not open"],
  ] as const)(
    "settles a %s whose frame cannot be written because %s before announcing the failure, even when the error listener throws",
    async (command, failure) => {
      const submit = (n: number) => (command === "Pick"
        ? adapter.submitPick([`send-failure-${n}`])
        : adapter.submitSharedStackDecision(n, "Take"));
      const draftActions = () => ws.send.mock.calls
        .filter(([raw]) => typeof raw === "string" && raw.includes('"DraftAction"')).length;
      const log: string[] = [];
      const messages: string[] = [];
      const sentinel = new Error("listener sentinel");
      const off = adapter.onEvent((event) => {
        if (event.type !== "error") return;
        messages.push(event.message);
        log.push("error");
        throw sentinel;
      });
      if (failure === "the transport throws") {
        ws.send.mockImplementationOnce(() => { throw new Error("socket send sentinel"); });
      } else {
        ws.readyState = MockWebSocket.CLOSED;
      }
      const writtenBefore = draftActions();

      const first = submit(1);
      void first.catch((error: unknown) => { log.push(`rejected:${(error as Error).message}`); });
      const read = trackRejection(first);
      const failed = await read();
      expect(failed).toBeInstanceOf(AdapterError);
      expect(failed).toMatchObject({ code: "WS_CLOSED", message: "Failed to send draft action" });
      expect(log).toEqual(["error", "rejected:Failed to send draft action"]);
      // Reach: the write failed in this leg's own branch.
      if (failure === "the transport throws") {
        expect(messages).toEqual(["Failed to send message: socket send sentinel"]);
        expect(draftActions()).toBe(writtenBefore + 1);
      } else {
        expect(messages).toEqual(["Cannot send message: WebSocket is not open."]);
        expect(draftActions()).toBe(writtenBefore);
      }

      off();
      ws.readyState = MockWebSocket.OPEN;
      const writtenAfterFailure = draftActions();
      const next = trackRejection(submit(2));
      expect(draftActions()).toBe(writtenAfterFailure + 1);
      expect(await next()).toBe("never settled");
    },
  );

  it("settles a deck whose frame cannot be written with its own failure before announcing it, even when the error listener throws", async () => {
    const draftActions = () => ws.send.mock.calls
      .filter(([raw]) => typeof raw === "string" && raw.includes('"DraftAction"')).length;
    const log: string[] = [];
    const messages: string[] = [];
    const sentinel = new Error("listener sentinel");
    const off = adapter.onEvent((event) => {
      if (event.type !== "error") return;
      messages.push(event.message);
      log.push("error");
      throw sentinel;
    });
    ws.send.mockImplementationOnce(() => { throw new Error("socket send sentinel"); });
    const writtenBefore = draftActions();

    const first = adapter.submitDeck(["Plains"], []);
    void first.catch((error: unknown) => { log.push(`rejected:${(error as Error).message}`); });
    const read = trackRejection(first);
    await drainArt();
    const failed = await read();
    expect(failed).toBeInstanceOf(AdapterError);
    expect(failed).toMatchObject({ code: "WS_CLOSED", message: "Failed to send draft action" });
    expect(log).toEqual(["error", "rejected:Failed to send draft action"]);
    // Reach: the frame reached the transport, which threw.
    expect(messages).toEqual(["Failed to send message: socket send sentinel"]);
    expect(draftActions()).toBe(writtenBefore + 1);

    off();
    const next = trackRejection(adapter.submitDeck(["Plains"], []));
    await drainArt();
    expect(draftActions()).toBe(writtenBefore + 2);
    expect(await next()).toBe("never settled");
  });

  it("DraftStateUpdate preserves workspace presentation metadata", async () => {
    const workspaceMetadata: Pick<
      DraftPlayerView["pool_groups"],
      "workspace_capabilities" | "workspace_row_classification"
    > = {
      workspace_capabilities: {
        rarity_group_order: ["mythic", "rare", "uncommon", "common", "rarity_other"],
      },
      workspace_row_classification: {
        creature_instance_ids: ["creature-1", "creature-2"],
        noncreature_instance_ids: ["instant-1"],
      },
    };
    const view = createMockDraftView({
      pick_number: 3,
      pool_groups: {
        ...EMPTY_DRAFT_POOL_GROUPS,
        ...workspaceMetadata,
      },
    });

    await receiveDraftView(adapter, ws, view);
    expect(adapter.currentDraftView?.pool_groups).toMatchObject(workspaceMetadata);
  });

  it("DraftTimerSync emits timerSync event", () => {
    const listener = vi.fn();
    adapter.onEvent(listener);

    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "DraftTimerSync",
        data: { remaining_ms: 5000 },
      }),
    );

    expect(listener).toHaveBeenCalledWith({
      type: "timerSync",
      remainingMs: 5000,
    });
  });

  it("dispose closes WebSocket and clears state", () => {
    adapter.dispose();

    expect(ws.close).toHaveBeenCalled();
    expect(adapter.currentPhase).toBe("lobby");
    expect(adapter.playerId).toBeNull();
    expect(adapter.currentDraftView).toBeNull();
    expect(adapter.currentMatchId).toBeNull();
  });

  // `dispose()` used to null all three handle pairs instead of rejecting them,
  // so every caller awaiting a server reply was orphaned — and a gameplay
  // caller holds the module-level dispatch mutex while it waits.
  it("dispose rejects the in-flight submit, draft and init promises", async () => {
    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "DraftMatchStart",
        data: {
          match_id: "r1-t0",
          round: 1,
          game_code: "GAME01",
          full_key: FULL_KEY,
          player_token: "gametok",
          your_player: 0,
          opponent_name: "Bob",
          opponent_player: 1,
        },
      }),
    );
    receive(ws, "GameStarted", { state: matchState("dispose-ready"), your_player: 0, full_key: FULL_KEY });

    const submit = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
    const pick = trackRejection(adapter.submitPick(["card-1"]));
    const reconnect = trackRejection(adapter.reconnectDraft());

    adapter.dispose();

    // Asserted as one tuple rather than three statements: a per-leg assertion
    // would abort on the first orphan and leave the other two unprobeable.
    expect([await submit(), await pick(), await reconnect()]).toMatchObject([
      { code: "WS_CLOSED", message: "Adapter disposed during action", recoverable: true },
      { code: "WS_CLOSED", message: "Adapter disposed during draft operation", recoverable: true },
      { code: "WS_CLOSED", message: "Adapter disposed before draft started", recoverable: true },
    ]);
    await expect(adapter.submitInteraction(interactionSubmission("after-dispose"), 0)).rejects.toMatchObject({
      code: AdapterErrorCode.ACTION_NOT_SENT, message: "WebSocket not connected", recoverable: false,
    });
  });

  it("releases the submission slot after a socket close", async () => {
    enterAcceptedFullMatch(adapter, ws);
    const pending = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));

    ws.readyState = 3; // CLOSED
    ws.dispatchSynthetic("close");

    expect(await pending()).toMatchObject({ code: "WS_CLOSED" });
    await expect(adapter.submitInteraction(interactionSubmission("after-close"), 0)).rejects.toMatchObject({
      code: AdapterErrorCode.ACTION_NOT_SENT, message: "WebSocket not connected", recoverable: false,
    });
  });

  it("DraftOver sets phase to complete", () => {
    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "DraftOver",
        data: {
          standings: [
            { seat_index: 0, display_name: "Alice", match_wins: 3, match_losses: 0, game_wins: 6, game_losses: 1 },
          ],
        },
      }),
    );

    expect(adapter.currentPhase).toBe("complete");
  });

  it("updates phase from DraftStateUpdate view status", () => {
    ws.dispatchSynthetic(
      "message",
      JSON.stringify({
        type: "DraftStateUpdate",
        data: { view: createMockDraftView({ status: "Deckbuilding" }) },
      }),
    );

    expect(adapter.currentPhase).toBe("deckbuilding");
  });

  // Issue #5913, fourth transport. `ServerDraftAdapter` is a full
  // `EngineAdapter` once the pod's game starts, so the engine's stale verdict
  // must classify here exactly as it does for WASM, WebSocket and P2P — a
  // generic ACTION_REJECTED would leave a server-hosted draft player seeing the
  // red error every other seat no longer sees (`dispatchAction` suppresses only
  // STALE_ACTION).
  describe("game-phase action rejections", () => {
    beforeEach(() => {
      ws.dispatchSynthetic(
        "message",
        JSON.stringify({
          type: "DraftMatchStart",
          data: {
            match_id: "r1-t0",
            round: 1,
            game_code: "GAME01",
            full_key: FULL_KEY,
            player_token: "gametok",
            your_player: 0,
            opponent_name: "Bob",
            opponent_player: 1,
          },
        }),
      );
      receive(ws, "GameStarted", { state: matchState("rejection-ready"), your_player: 0, full_key: FULL_KEY });
    });

    it("classifies a stale ReorderHand rejection as STALE_ACTION", async () => {
      const pending = adapter.submitAction(
        { type: "ReorderHand", data: { order: [1, 2, 3] } },
        0,
      );
      ws.dispatchSynthetic(
        "message",
        JSON.stringify({
          type: "ActionRejected",
          data: { rejection: { code: "stale_action", disposition: "stale", message: "That action is based on outdated game state.", related_object_ids: [] } },
        }),
      );

      await expect(pending).rejects.toMatchObject({
        code: "STALE_ACTION",
        recoverable: false,
      });
    });

    it("still surfaces a non-stale rejection as a recoverable ACTION_REJECTED", async () => {
      const pending = adapter.submitAction({ type: "PassPriority" }, 0);
      ws.dispatchSynthetic(
        "message",
        JSON.stringify({
          type: "ActionRejected",
          data: { rejection: { code: "invalid_action", disposition: "invalid", message: "That action is not valid in the current game state.", related_object_ids: [] } },
        }),
      );

      await expect(pending).rejects.toMatchObject({
        code: "ACTION_REJECTED",
        recoverable: true,
      });
    });

    // The preview path answers against the same engine state an action would,
    // so it can carry the same stale verdict and must classify identically.
    it("classifies a stale mana-payment preview rejection as STALE_ACTION", async () => {
      const pending = adapter.previewManaPayment(
        { type: "ReorderHand", data: { order: [1, 2, 3] } },
        0,
      );
      const calls = ws.send.mock.calls;
      const sent = JSON.parse(calls[calls.length - 1][0] as string);
      ws.dispatchSynthetic(
        "message",
        JSON.stringify({
          type: "ManaPaymentPreviewRejected",
          data: {
            request_id: sent.data.request_id,
            rejection: { code: "stale_action", disposition: "stale", message: "That action is based on outdated game state.", related_object_ids: [] },
          },
        }),
      );

      await expect(pending).rejects.toMatchObject({
        code: "STALE_ACTION",
        recoverable: false,
      });
    });

    it("still surfaces a non-stale preview rejection as a recoverable ACTION_REJECTED", async () => {
      const pending = adapter.previewManaPayment({ type: "PassPriority" }, 0);
      const calls = ws.send.mock.calls;
      const sent = JSON.parse(calls[calls.length - 1][0] as string);
      ws.dispatchSynthetic(
        "message",
        JSON.stringify({
          type: "ManaPaymentPreviewRejected",
          data: { request_id: sent.data.request_id, rejection: { code: "invalid_action", disposition: "invalid", message: "That action is not valid in the current game state.", related_object_ids: [] } },
        }),
      );

      await expect(pending).rejects.toMatchObject({
        code: "ACTION_REJECTED",
        recoverable: true,
      });
    });

    it("settles operational action and matching preview failures", async () => {
      const action = adapter.submitAction({ type: "PassPriority" }, 0);
      ws.dispatchSynthetic(
        "message",
        JSON.stringify({ type: "ActionFailed", data: { message: "action persistence failed" } }),
      );
      await expect(action).rejects.toMatchObject({
        code: "REQUEST_FAILED",
        message: "action persistence failed",
        recoverable: true,
      });

      const preview = adapter.previewManaPayment({ type: "PassPriority" }, 0);
      const calls = ws.send.mock.calls;
      const sent = JSON.parse(calls[calls.length - 1][0] as string);
      const settled = vi.fn();
      void preview.then(settled, settled);
      ws.dispatchSynthetic(
        "message",
        JSON.stringify({ type: "ManaPaymentPreviewFailed", data: { request_id: sent.data.request_id + 1, message: "other preview failed" } }),
      );
      await Promise.resolve();
      expect(settled).not.toHaveBeenCalled();
      ws.dispatchSynthetic(
        "message",
        JSON.stringify({ type: "ManaPaymentPreviewFailed", data: { request_id: sent.data.request_id, message: "preview lookup failed" } }),
      );
      await expect(preview).rejects.toMatchObject({
        code: "REQUEST_FAILED",
        message: "preview lookup failed",
        recoverable: true,
      });
    });

    /**
     * An allocation whose segments are UNEQUAL and whose `choiceId` order is
     * NOT the candidate publication order, so a sort or a canonicalisation in
     * the adapter layer is caught rather than coinciding.
     */
    const cid = (id: string) => id as InteractionChoiceId;
    const previewRequest = {
      requestId: "preview-req-1" as PreviewRequestId,
      interactionId: "interaction-1" as InteractionId,
      response: {
        type: "shortcut",
        data: {
          decision: { type: "fixed", data: { iterations: 6 } },
          pins: [{
            group: 0,
            choiceIds: [cid("choice-c"), cid("choice-a"), cid("choice-b")],
            amounts: [
              { choiceId: cid("choice-c"), amount: 3 },
              { choiceId: cid("choice-a"), amount: 1 },
              { choiceId: cid("choice-b"), amount: 2 },
            ],
          }],
        },
      },
    } satisfies InteractionPreviewRequest;

    const previewAnswer = (requestId: string) => ({
      requestId,
      interactionId: "interaction-1",
      status: { type: "confirmable" },
      progress: { selected: 3, minimum: 1, maximum: 3, aggregate: 6, confirmable: true },
      outcome: "advanced",
      summaries: ["confirmAvailable", "progress"],
    });

    function sentPreviewFrame() {
      const calls = ws.send.mock.calls;
      for (let i = calls.length - 1; i >= 0; i--) {
        const parsed = JSON.parse(calls[i][0] as string);
        if (parsed.type === "PreviewInteraction") return parsed;
      }
      throw new Error("no PreviewInteraction frame was sent");
    }

    // Row 8, draft-adapter leg.
    it("sends the authored request verbatim and resolves its own answer", async () => {
      ws.send.mockClear();
      const pending = adapter.previewInteraction(previewRequest, 0);

      const frame = sentPreviewFrame();
      expect(frame.type).toBe("PreviewInteraction");
      expect(frame.data.request).toEqual(previewRequest);
      const pin = frame.data.request.response.data.pins[0];
      // Reach guard: more than one segment, so dropping all but the first fails.
      expect(pin.amounts.length).toBeGreaterThan(1);
      expect(pin.amounts).toEqual([
        { choiceId: "choice-c", amount: 3 },
        { choiceId: "choice-a", amount: 1 },
        { choiceId: "choice-b", amount: 2 },
      ]);
      expect(pin.amounts.map((a: { choiceId: string }) => a.choiceId)).toEqual(pin.choiceIds);

      ws.dispatchSynthetic(
        "message",
        JSON.stringify({
          type: "InteractionPreview",
          data: { preview: previewAnswer("preview-req-1") },
        }),
      );
      await expect(pending).resolves.toMatchObject({ requestId: "preview-req-1" });
    });

    // Row 12, close-site leg on this adapter.
    it("rejects in-flight previews on socket close, keeping answered ones", async () => {
      const answered = adapter.previewInteraction(previewRequest, 0);
      const unanswered = adapter.previewInteraction(
        { ...previewRequest, requestId: "preview-req-2" as PreviewRequestId },
        0,
      );

      ws.dispatchSynthetic(
        "message",
        JSON.stringify({
          type: "InteractionPreview",
          data: { preview: previewAnswer("preview-req-1") },
        }),
      );
      await expect(answered).resolves.toMatchObject({ requestId: "preview-req-1" });

      ws.dispatchSynthetic("close");
      await expect(answered).resolves.toMatchObject({ requestId: "preview-req-1" });
      await expect(unanswered).rejects.toMatchObject({
        code: "WS_CLOSED",
        message: "Connection closed during interaction preview",
      });
    });

    // Row 12, dispose-site leg. THIS is the site a single-site wiring drops —
    // measured on the mana twin, deleting only the `dispose` call leaves this
    // promise never settling while the close-site leg above still passes.
    it("rejects in-flight previews when the adapter is disposed", async () => {
      const pending = adapter.previewInteraction(previewRequest, 0);
      adapter.dispose();
      await expect(pending).rejects.toMatchObject({
        code: "WS_CLOSED",
        message: "Adapter disposed during interaction preview",
      });
    });

    // The draft adapter's own precondition, which its WS twin does not carry.
    it("refuses a preview outside the match phase", async () => {
      const lobbyAdapter = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
      await expect(lobbyAdapter.previewInteraction(previewRequest, 0)).rejects.toMatchObject({
        code: "PHASE_ERROR",
      });
      // Reach guard: the adapter under test IS in the match phase, so the
      // refusal above is the precondition and not a universally-throwing method.
      expect(adapter.currentPhase).toBe("match");
    });
  });
});

describe("ServerDraftAdapter game-command correlation", () => {
  const keep: GameAction = { type: "MulliganDecision", data: { choice: { type: "Keep" } } };

  /** One draft seat that has reached an accepted Full match on its own socket. */
  async function seatInMatch(hello: string): Promise<{ seat: ServerDraftAdapter; socket: MockWebSocket }> {
    MockWebSocket.last = null;
    const seat = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
    const created = seat.createDraft({
      displayName: "Seat",
      setCodes: ["MKM"],
      kind: "Premier",
      public: true,
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      podSize: 2,
    });
    const socket = await completeHandshake(hello);
    answerCreated(socket, { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 });
    await created;
    enterAcceptedFullMatch(seat, socket);
    return { seat, socket };
  }

  function sentCommandId(socket: MockWebSocket): unknown {
    const frame = socket.send.mock.calls
      .map(([raw]) => JSON.parse(raw as string) as { type?: string; command_id?: unknown })
      .filter((sent) => sent.type === "Action" || sent.type === "Interaction")
      .pop();
    if (!frame) throw new Error("No game submission was sent");
    return frame.command_id;
  }

  function deliverUpdate(socket: MockWebSocket, marker: string, commandId?: unknown): void {
    socket.dispatchSynthetic("message", JSON.stringify({
      type: "StateUpdate",
      command_id: commandId,
      data: { state: matchState(`reply-${marker}`), events: [{ marker }], full_key: FULL_KEY },
    }));
  }

  describe("with CommandIdV1 negotiated", () => {
    it("keeps both seats' simultaneous Keep submissions owned when the peer's StateUpdate arrives", async () => {
      const seats = [await seatInMatch(CORRELATED_HELLO), await seatInMatch(CORRELATED_HELLO)];
      try {
        const outcomes = seats.map(({ seat }, player) => trackRejection(seat.submitAction(keep, player)));
        const ids = seats.map(({ socket }) => sentCommandId(socket));
        expect(ids).toEqual([expect.any(Number), expect.any(Number)]);

        // Seat 0's Keep completes and is broadcast to seat 1 without seat 1's id.
        deliverUpdate(seats[0].socket, "keep-0", ids[0]);
        deliverUpdate(seats[1].socket, "keep-0-as-peer-update");
        const first = await Promise.all(outcomes.map((read) => read()));
        expect(deliveredEventMarker(first[0])).toBe("keep-0");
        expect(first[1]).toBe("never settled");
        await expect(seats[1].seat.submitAction(keep, 1)).rejects.toMatchObject({
          code: AdapterErrorCode.ACTION_NOT_SENT,
        });

        deliverUpdate(seats[1].socket, "keep-1", ids[1]);
        expect(deliveredEventMarker(await outcomes[1]())).toBe("keep-1");
      } finally {
        seats.forEach(({ seat }) => seat.dispose());
      }
    });

    it("renders a peer StateUpdate as ambient state instead of settling the command", async () => {
      const { seat, socket } = await seatInMatch(CORRELATED_HELLO);
      try {
        const events = vi.fn();
        seat.onEvent(events);
        const outcome = trackRejection(seat.submitAction(keep, 0));
        deliverUpdate(socket, "peer-update");
        expect(await outcome()).toBe("never settled");
        expect(events).toHaveBeenCalledWith(expect.objectContaining({ type: "gameStateUpdated" }));
        expect(events).not.toHaveBeenCalledWith({ type: "actionPendingChanged", pending: false });
      } finally {
        seat.dispose();
      }
    });

    it("settles only on its own id for ActionNoOp, ActionRejected and ActionFailed", async () => {
      const { seat, socket } = await seatInMatch(CORRELATED_HELLO);
      try {
        const events = vi.fn();
        seat.onEvent(events);
        const outcome = trackRejection(seat.submitAction(keep, 0));
        const id = sentCommandId(socket);
        if (typeof id !== "number") throw new Error("Expected a numeric command ID");
        const data = {
          message: "Another request failed",
          rejection: { code: "invalid_action", disposition: "invalid", message: "Other rejection", related_object_ids: [] },
        };
        const errors = () => events.mock.calls.filter(([event]) => event.type === "error").length;
        for (const type of ["ActionNoOp", "ActionRejected", "ActionFailed"]) {
          receive(socket, type, data);
        }
        // An id-less ActionFailed still surfaces once; none of them settles or releases the slot.
        expect(errors()).toBe(1);
        for (const type of ["ActionNoOp", "ActionRejected", "ActionFailed"]) {
          socket.dispatchSynthetic("message", JSON.stringify({ type, data, command_id: id + 1 }));
        }
        expect(errors()).toBe(1);
        expect(await outcome()).toBe("never settled");
        expect(events).not.toHaveBeenCalledWith({ type: "actionPendingChanged", pending: false });

        socket.dispatchSynthetic("message", JSON.stringify({ type: "ActionNoOp", command_id: id }));
        await expect(outcome()).resolves.toEqual({ resolvedWith: { events: [], log_entries: [], delivery: "no-op" } });
        expect(events).toHaveBeenCalledWith({ type: "actionPendingChanged", pending: false });
      } finally {
        seat.dispose();
      }
    });

    it("settles a withheld command as applied only on its own id and surfaces the reason", async () => {
      const { seat, socket } = await seatInMatch(CORRELATED_HELLO);
      try {
        const events = vi.fn();
        seat.onEvent(events);
        const outcome = trackRejection(seat.submitAction(keep, 0));
        const id = sentCommandId(socket);
        if (typeof id !== "number") throw new Error("Expected a numeric command ID");
        const withheld = (commandId: number) => socket.dispatchSynthetic("message", JSON.stringify({
          type: "StateWithheld",
          command_id: commandId,
          data: { full_key: FULL_KEY, state_revision: 6, withheld: { type: "StateUpdate" }, reason: "too large to deliver" },
        }));
        withheld(id + 1);
        expect(await outcome()).toBe("never settled");
        withheld(id);
        await expect(outcome()).resolves.toEqual({ resolvedWith: { events: [], log_entries: [], delivery: "withheld" } });
        expect(events).toHaveBeenCalledWith({ type: "actionPendingChanged", pending: false });
        expect(events).toHaveBeenCalledWith({ type: "error", message: "too large to deliver" });
      } finally {
        seat.dispose();
      }
    });

    it.each([
      { board: 8, notice: 6, withheld: false },
      { board: 6, notice: 6, withheld: false },
      { board: 5, notice: 6, withheld: true },
    ])("answers a withheld notice at $notice as withheld=$withheld when the delivered board is at $board", async ({ board, notice, withheld }) => {
      const { seat, socket } = await seatInMatch(CORRELATED_HELLO);
      try {
        socket.dispatchSynthetic("message", JSON.stringify({
          type: "StateUpdate",
          data: { state: matchState(`board-${board}`), events: [], state_revision: board, full_key: FULL_KEY },
        }));
        const outcome = trackRejection(seat.submitAction(keep, 0));
        const id = sentCommandId(socket);
        socket.dispatchSynthetic("message", JSON.stringify({
          type: "StateWithheld",
          command_id: id,
          data: { full_key: FULL_KEY, state_revision: notice, withheld: { type: "StateUpdate" }, reason: "too large to deliver" },
        }));
        await expect(outcome()).resolves.toEqual({ resolvedWith: withheld
          ? { events: [], log_entries: [], delivery: "withheld" }
          : { events: [], log_entries: [] } });
      } finally {
        seat.dispose();
      }
    });

    it.each([
      { reply: 6, plain: false },
      { reply: 8, plain: true },
    ])("answers a command with its own reply at $reply as plain=$plain when the delivered board is at 8", async ({ reply, plain }) => {
      const { seat, socket } = await seatInMatch(CORRELATED_HELLO);
      try {
        socket.dispatchSynthetic("message", JSON.stringify({
          type: "StateUpdate",
          data: { state: matchState("board-8"), events: [], state_revision: 8, full_key: FULL_KEY },
        }));
        const outcome = trackRejection(seat.submitAction(keep, 0));
        const id = sentCommandId(socket);
        socket.dispatchSynthetic("message", JSON.stringify({
          type: "StateUpdate",
          command_id: id,
          data: { state: matchState(`reply-${reply}`), events: [], state_revision: reply, full_key: FULL_KEY },
        }));
        // A reply older than the delivered board is dropped, so the board a caller reads is a newer one.
        await expect(outcome()).resolves.toEqual({ resolvedWith: plain
          ? { events: [], log_entries: undefined }
          : { events: [], log_entries: undefined, delivery: "advanced", stale: true } });
      } finally {
        seat.dispose();
      }
    });

    it("rejects with a matching ActionRejected and ignores that command's late echo afterwards", async () => {
      const { seat, socket } = await seatInMatch(CORRELATED_HELLO);
      try {
        const first = seat.submitAction(keep, 0);
        const id = sentCommandId(socket);
        socket.dispatchSynthetic("message", JSON.stringify({
          type: "ActionRejected",
          command_id: id,
          data: { rejection: { code: "invalid_action", disposition: "invalid", message: "No", related_object_ids: [] } },
        }));
        await expect(first).rejects.toMatchObject({ code: "ACTION_REJECTED" });

        const next = trackRejection(seat.submitAction({ type: "PassPriority" }, 0));
        const nextId = sentCommandId(socket);
        expect(nextId).not.toEqual(id);
        deliverUpdate(socket, "late-echo", id);
        expect(await next()).toBe("never settled");
        deliverUpdate(socket, "own", nextId);
        expect(deliveredEventMarker(await next())).toBe("own");
      } finally {
        seat.dispose();
      }
    });

    it("never reuses a command id after the slot is dropped by a socket close", async () => {
      const { seat, socket } = await seatInMatch(CORRELATED_HELLO);
      try {
        const dropped = seat.submitAction(keep, 0);
        const oldId = sentCommandId(socket);
        const closed = expect(dropped).rejects.toMatchObject({ code: "WS_CLOSED" });
        socket.dispatchSynthetic("close");
        await closed;
        const reconnected = seat.reconnectDraft();
        const replacement = await completeHandshake(CORRELATED_HELLO);
        const reconnectId = sentRequestId(replacement, "ReconnectDraft");
        enterAcceptedFullMatch(seat, replacement);
        answerReconnected(replacement, createMockDraftView({ status: "MatchInProgress" }), reconnectId);
        await reconnected;
        const next = trackRejection(seat.submitAction(keep, 0));
        expect(sentCommandId(replacement)).not.toEqual(oldId);
        expect(await next()).toBe("never settled");
      } finally {
        seat.dispose();
      }
    });
  });

  describe("without the capability", () => {
    it("sends no command_id and keeps settling on the first completion frame", async () => {
      const { seat, socket } = await seatInMatch(SERVER_HELLO);
      try {
        const events = vi.fn();
        seat.onEvent(events);
        const outcome = trackRejection(seat.submitAction(keep, 0));
        expect(sentCommandId(socket)).toBeUndefined();
        // Any StateUpdate is the legacy acknowledgement, even one carrying an unrelated id.
        deliverUpdate(socket, "legacy-first", 99);
        expect(deliveredEventMarker(await outcome())).toBe("legacy-first");
        expect(events).toHaveBeenCalledWith({ type: "actionPendingChanged", pending: false });

        // With nothing pending, legacy still releases the indicator and surfaces a failure.
        events.mockClear();
        receive(socket, "ActionNoOp", undefined);
        expect(events).toHaveBeenCalledWith({ type: "actionPendingChanged", pending: false });
        events.mockClear();
        receive(socket, "ActionRejected", {
          rejection: { code: "invalid_action", disposition: "invalid", message: "Nothing pending", related_object_ids: [] },
        });
        expect(events).toHaveBeenCalledWith({ type: "actionPendingChanged", pending: false });
        events.mockClear();
        receive(socket, "ActionFailed", { message: "Nothing pending" });
        expect(events).toHaveBeenCalledWith({ type: "error", message: "Nothing pending" });
      } finally {
        seat.dispose();
      }
    });
  });

  describe("pending-indicator bookkeeping", () => {
    it("frees the slot when a listener throws while the submission is announced", async () => {
      const { seat, socket } = await seatInMatch(CORRELATED_HELLO);
      try {
        let armed = true;
        seat.onEvent((event) => {
          if (event.type === "actionPendingChanged" && event.pending && armed) {
            armed = false;
            throw new Error("listener failed");
          }
        });
        await expect(seat.submitAction(keep, 0)).rejects.toThrow("listener failed");
        expect(submissionTypes(socket)).toEqual([]);

        const next = trackRejection(seat.submitAction(keep, 0));
        expect(submissionTypes(socket)).toEqual(["Action"]);
        deliverUpdate(socket, "after-throw", sentCommandId(socket));
        expect(deliveredEventMarker(await next())).toBe("after-throw");
      } finally {
        seat.dispose();
      }
    });

    it.each(["close", "dispose"] as const)(
      "sends nothing when a listener ends the connection with %s while the submission is announced",
      async (ending) => {
        const { seat, socket } = await seatInMatch(CORRELATED_HELLO);
        try {
          const events = vi.fn();
          seat.onEvent(events);
          seat.onEvent((event) => {
            if (event.type !== "actionPendingChanged" || !event.pending) return;
            if (ending === "close") {
              socket.readyState = 3; // CLOSED
              socket.dispatchSynthetic("close");
            } else {
              seat.dispose();
            }
          });
          const outcome = trackRejection(seat.submitAction(keep, 0));
          expect(await outcome()).toMatchObject({ code: "WS_CLOSED" });
          expect(submissionTypes(socket)).toEqual([]);
          // A send attempted against the ended connection would also report a transport error.
          expect(events).not.toHaveBeenCalledWith(expect.objectContaining({ type: "error" }));
        } finally {
          seat.dispose();
        }
      },
    );

    it("announces the released indicator when the socket closes under a pending submission", async () => {
      const { seat, socket } = await seatInMatch(CORRELATED_HELLO);
      try {
        const events = vi.fn();
        seat.onEvent(events);
        const pending = trackRejection(seat.submitAction(keep, 0));
        expect(events).toHaveBeenCalledWith({ type: "actionPendingChanged", pending: true });
        events.mockClear();
        socket.readyState = 3; // CLOSED
        socket.dispatchSynthetic("close");
        expect(await pending()).toMatchObject({ code: "WS_CLOSED" });
        expect(events).toHaveBeenCalledWith({ type: "actionPendingChanged", pending: false });
      } finally {
        seat.dispose();
      }
    });
  });
});

describe("draft attachment settlement", () => {
  const settings = {
    displayName: "Alice",
    setCodes: ["MKM"],
    kind: "Premier" as const,
    public: true,
    tournamentFormat: "Swiss" as const,
    podPolicy: "Competitive" as const,
    podSize: 8,
  };
  const credentials = { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 };
  const lobbyHello = JSON.stringify({
    ...JSON.parse(SERVER_HELLO),
    data: { ...JSON.parse(SERVER_HELLO).data, mode: "LobbyOnly" },
  });
  let adapter: ServerDraftAdapter;
  let established: MockWebSocket;

  function frames(ws: MockWebSocket): string[] {
    return ws.send.mock.calls.map(([raw]) => {
      // Outbound frames are authored by the adapter, not external input.
      const frame: { type: string } = JSON.parse(raw as string);
      return frame.type;
    });
  }

  function start(kind: "create" | "reconnect"): () => Promise<unknown> {
    return trackRejection(kind === "create" ? adapter.createDraft(settings) : adapter.reconnectDraft());
  }

  function reply(ws: MockWebSocket, kind: "create" | "reconnect"): void {
    expect(ws.onmessage).toBeTypeOf("function");
    if (kind === "create") answerCreated(ws, credentials);
    else answerReconnected(ws, createMockDraftView());
  }

  beforeEach(async () => {
    adapter = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
    const created = adapter.createDraft(settings);
    established = await completeHandshake();
    answerCreated(established, credentials);
    await created;
  });

  afterEach(() => {
    adapter.dispose();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("1 resolves draft-only reconnect after installing its view and phase", async () => {
    const read = start("reconnect");
    const ws = await completeHandshake();
    expect(frames(ws)).toContain("ReconnectDraft");
    const view = createMockDraftView({ status: "Deckbuilding" });
    answerReconnected(ws, view);
    expect(await read()).toEqual({ resolvedWith: undefined });
    expect(adapter.currentDraftView).toEqual(view);
    expect(adapter.currentPhase).toBe("deckbuilding");
  });

  it("2 waits through match progress until the reconnect draft update", async () => {
    const read = start("reconnect");
    const ws = await completeHandshake();
    const reconnectId = sentRequestId(ws, "ReconnectDraft");
    enterAcceptedFullMatch(adapter, ws);
    expect(await read()).toBe("never settled");
    answerReconnected(ws, createMockDraftView({ status: "MatchInProgress" }), reconnectId);
    expect(await read()).toEqual({ resolvedWith: undefined });
    expect(adapter.currentPhase).toBe("match");
  });

  it("4 rejects once then accepts authoritative state without closing transport", async () => {
    const events = vi.fn();
    adapter.onEvent(events);
    const read = start("reconnect");
    // Synthetic: the handshake helper adopts this socket on a stand-in
    // DraftMatchStart, which the server sends only to a seat's installed socket.
    const ws = await completeHandshake();
    answerRejected(ws, "ReconnectDraft", "Invalid player token");
    const rejected = await read();
    expect(rejected).toMatchObject({
      code: "ACTION_REJECTED", message: "Invalid player token", recoverable: true,
    });
    // Synthetic: a refused reattach installs no sender, so the server routes
    // this socket no fan-out; this one shows that a later view still lands.
    const view = createMockDraftView({ status: "Deckbuilding" });
    receive(ws, "DraftStateUpdate", { view });
    expect(await read()).toBe(rejected);
    expect(adapter.currentDraftView).toEqual(view);
    expect(adapter.currentPhase).toBe("deckbuilding");
    expect(events).toHaveBeenCalledWith({ type: "draftViewUpdated", view });
    expect(ws.close).not.toHaveBeenCalled();
  });

  it.each(["create", "reconnect"] as const)("%s C2/5 rejects a correlated LobbyOnly refusal and announces it", async (kind) => {
    const events = vi.fn();
    adapter.onEvent(events);
    const read = start(kind);
    // A server that refuses drafts by mode still says `Full` here: one whose
    // hello says `LobbyOnly` is sent no draft command at all.
    const ws = await completeHandshake();
    const setupType = kind === "create" ? "CreateDraftWithSettings" : "ReconnectDraft";
    expect(frames(ws)).toContain(setupType);
    answerRejected(ws, setupType, "Drafts unavailable in LobbyOnly mode");
    expect(await read()).toMatchObject({
      code: "ACTION_REJECTED", message: "Drafts unavailable in LobbyOnly mode", recoverable: true,
    });
    expect(events).toHaveBeenCalledWith({ type: "draftActionRejected", reason: "Drafts unavailable in LobbyOnly mode" });
    if (kind === "reconnect") {
      // Adopted on the handshake helper's stand-in `DraftMatchStart`, before the
      // refusal; adoption on the refusal itself is the "adopts on the reattach's own refusal" row's.
      expect(established.close).toHaveBeenCalled();
      expect(ws.close).not.toHaveBeenCalled();
    }
  });

  it("C1 rejects create on its own refusal", async () => {
    const read = start("create");
    const ws = await completeHandshake();
    answerRejected(ws, "CreateDraftWithSettings", "invalid pod");
    expect(await read()).toMatchObject({ code: "ACTION_REJECTED", message: "invalid pod", recoverable: true });
  });

  it.each([
    ["create", "create"],
    ["reconnect", "create"], ["reconnect", "reconnect"],
  ] as const)("6 supersedes %s with %s and retires its idle socket after replacement adoption", async (firstKind, nextKind) => {
    const first = start(firstKind);
    const a = await completeHandshake();
    const next = start(nextKind);
    expect(await first()).toMatchObject({ code: "WS_CLOSED", message: expect.stringMatching(/supersed/i), recoverable: true });
    expect(a.close).not.toHaveBeenCalled();
    const b = await completeHandshake();
    expect(a.close).toHaveBeenCalledOnce();
    // The other kind's result for this id settles nothing.
    receive(b, "DraftCommandAccepted", {
      request_id: sentRequestId(b, nextKind === "create" ? "CreateDraftWithSettings" : "ReconnectDraft"),
      result: nextKind === "create"
        ? { type: "Reconnected", data: { view: createMockDraftView() } }
        : { type: "Created", data: credentials },
    });
    expect(await next()).toBe("never settled");
    reply(b, nextKind);
    expect(await next()).toEqual({ resolvedWith: undefined });
  });

  it("does not reconnect a newly created draft with the prior draft's credentials before its reply", async () => {
    const created = start("create");
    const candidate = await completeHandshake();
    expect(await start("reconnect")()).toMatchObject({ code: "WS_ERROR", message: "No draft session to reconnect to" });
    expect(MockWebSocket.last).toBe(candidate);
    expect(await created()).toBe("never settled");
    answerCreated(candidate, { draft_code: "NEXT12", player_token: "next-token", seat_index: 1 });
    expect(await created()).toEqual({ resolvedWith: undefined });
    const reconnected = start("reconnect");
    const replacement = await completeHandshake();
    expect(replacement.send).toHaveBeenCalledWith(JSON.stringify({
      type: "ReconnectDraft", data: {
        draft_code: "NEXT12", player_token: "next-token", request_id: sentRequestId(replacement, "ReconnectDraft"),
      },
    }));
    answerReconnected(replacement, createMockDraftView({ status: "Lobby" }));
    expect(await reconnected()).toEqual({ resolvedWith: undefined });
  });

  it("7a closes a queued successful handshake without late hello or setup", async () => {
    const events = vi.fn();
    adapter.onEvent(events);
    const first = start("reconnect");
    const a = MockWebSocket.last!;
    expect(a.onmessage).toBeTypeOf("function");
    a.dispatchSynthetic("message", SERVER_HELLO);
    const next = start("create");
    const b = await completeHandshake();
    expect(frames(a)).toEqual(["ClientHello"]);
    expect(a.close).toHaveBeenCalled();
    expect(events.mock.calls.filter(([event]) => event.type === "serverHello")).toHaveLength(1);
    expect(await first()).toMatchObject({ message: expect.stringMatching(/supersed/i) });
    reply(b, "create");
    expect(await next()).toEqual({ resolvedWith: undefined });
  });

  it("7b queued handshake failure cannot reject its replacement", async () => {
    const first = start("reconnect");
    const a = MockWebSocket.last!;
    expect(a.onerror).toBeTypeOf("function");
    a.onerror!();
    const next = start("create");
    const b = await completeHandshake();
    expect(await next()).toBe("never settled");
    expect(await first()).toMatchObject({ message: expect.stringMatching(/supersed/i) });
    reply(b, "create");
    expect(await next()).toEqual({ resolvedWith: undefined });
  });

  it.each(["DraftStateUpdate", "DraftCommandRefused"] as const)(
    "8a stale %s does not settle the current reconnect",
    async (type) => {
      const read = start("reconnect");
      const b = await completeHandshake();
      const staleView = createMockDraftView({ pick_number: 9 });
      receive(established, type, type === "DraftStateUpdate" ? { view: staleView } : {
        request_id: sentRequestId(b, "ReconnectDraft"),
        refusal: { type: "Rejected", data: { reason: "old failure" } },
      });
      expect(await read()).toBe("never settled");
      if (type === "DraftStateUpdate") expect(adapter.currentDraftView).toBeNull();
      reply(b, "reconnect");
      expect(await read()).toEqual({ resolvedWith: undefined });
    },
  );

  it.each(["error", "close"] as const)("8b/8c stale %s preserves current init", async (type) => {
    const events = vi.fn();
    adapter.onEvent(events);
    const callback = type === "error" ? established.onerror : established.onclose;
    expect(callback).toBeTypeOf("function");
    const read = start("reconnect");
    const b = await completeHandshake();
    callback!();
    expect(await read()).toBe("never settled");
    expect(events).not.toHaveBeenCalledWith({ type: "disconnected" });
    reply(b, "reconnect");
    expect(await read()).toEqual({ resolvedWith: undefined });
  });

  it.each(["same match", "different match"] as const)(
    "does not claim A's key for hello requests before B accepts its own %s bootstrap",
    async (match) => {
      enterAcceptedFullMatch(adapter, established);
      const nextKey = match === "same match" ? FULL_KEY : { game_code: "GAME02", generation: 8 };
      const nextMatch = match === "same match" ? "r1-t0" : "r2-t0";
      const nextPlayer = match === "same match" ? 0 : 1;
      const initialized = start("reconnect");
      const candidate = MockWebSocket.last!;
      let authenticated = false;
      let ownBootstrapSent = false;
      const premature: string[] = [];
      const request = {
        requestId: "current-socket-preview" as PreviewRequestId,
        interactionId: "current-socket-interaction" as InteractionId,
        response: { type: "shortcut" as const, data: { decision: { type: "fixed" as const, data: { iterations: 1 } }, pins: [] } },
      };
      candidate.send.mockImplementation((raw: string) => {
        const frame = JSON.parse(raw) as {
          type: string; command_id?: unknown;
          data?: { request_id?: number; request?: { requestId: string } };
        };
        if (frame.type === "ClientHello") return;
        if (frame.type === "ReconnectDraft") { authenticated = true; return; }
        if (!authenticated) throw new Error(`Strict peer rejected ${frame.type} before draft setup`);
        if (!ownBootstrapSent) {
          // The server may already attach B to another match while its
          // bootstrap is in flight. Accepting a request here would bind an
          // A-stamped slot to a B-key response. The client must not send it.
          premature.push(frame.type);
          return;
        }
        if (frame.type === "Action" || frame.type === "Interaction") {
          candidate.dispatchSynthetic("message", JSON.stringify({
            type: "StateUpdate", command_id: frame.command_id,
            data: { state: matchState("B-owned-completion"), events: [{ marker: "B-owned-completion" }], full_key: nextKey },
          }));
        } else if (frame.type === "PreviewManaPayment") {
          receive(candidate, "ManaPaymentPreview", { request_id: frame.data?.request_id, source_ids: [7] });
        } else if (frame.type === "PreviewInteraction") {
          receive(candidate, "InteractionPreview", { preview: { requestId: frame.data?.request?.requestId } });
        }
      });
      const hello: (() => Promise<unknown>)[] = [];
      const bootstrap: (() => Promise<unknown>)[] = [];
      const pending = vi.fn();
      const off = adapter.onEvent((event) => {
        if (event.type === "actionPendingChanged") pending(event.pending);
        const consumers = event.type === "serverHello" ? hello
          : event.type === "gameStateUpdated" && event.state.turn_number === 42 ? bootstrap : null;
        if (!consumers) return;
        consumers.push(trackRejection(adapter.submitAction({ type: "PassPriority" }, nextPlayer)));
        consumers.push(trackRejection(adapter.submitInteraction(interactionSubmission("own-bootstrap"), nextPlayer)));
        consumers.push(trackRejection(adapter.previewManaPayment({ type: "PassPriority" }, nextPlayer)));
        consumers.push(trackRejection(adapter.previewInteraction(request, nextPlayer)));
      });
      const started = { ...matchState("B-own-bootstrap"), turn_number: 42 };
      try {
        await completeHandshake(CORRELATED_HELLO);
        const reconnectId = sentRequestId(candidate, "ReconnectDraft");
        expect(hello).toHaveLength(4);
        for (const read of hello) expect(await read()).toMatchObject({ code: "ACTION_NOT_SENT" });
        expect(premature).toEqual([]);
        expect(pending).not.toHaveBeenCalled();
        receive(candidate, "DraftMatchStart", {
          match_id: nextMatch, round: 2, game_code: nextKey.game_code, full_key: nextKey,
          player_token: "match-draft-token", your_player: nextPlayer, opponent_name: "B opponent", opponent_player: nextPlayer === 0 ? 1 : 0,
        });
        const beforeBootstrap = trackRejection(adapter.submitAction({ type: "PassPriority" }, nextPlayer));
        expect(await beforeBootstrap()).toMatchObject({ code: "ACTION_NOT_SENT" });
        if (match === "different match") {
          receive(candidate, "GameStarted", { state: matchState("wrong-A-bootstrap"), your_player: nextPlayer, full_key: FULL_KEY });
          expect(await trackRejection(adapter.previewManaPayment({ type: "PassPriority" }, nextPlayer))()).toMatchObject({ code: "ACTION_NOT_SENT" });
        }
        expect(premature).toEqual([]);
        ownBootstrapSent = true;
        receive(candidate, "GameStarted", { state: started, your_player: nextPlayer, full_key: nextKey });
        answerReconnected(candidate, createMockDraftView({ status: "MatchInProgress" }), reconnectId);
        expect(await initialized()).toEqual({ resolvedWith: undefined });
        expect(bootstrap).toHaveLength(4);
        expect(await bootstrap[0]()).toMatchObject({ resolvedWith: { events: [{ marker: "B-owned-completion" }] } });
        expect(await bootstrap[1]()).toMatchObject({ resolvedWith: { events: [{ marker: "B-owned-completion" }] } });
        expect(await bootstrap[2]()).toEqual({ resolvedWith: [7] });
        expect(await bootstrap[3]()).toMatchObject({ resolvedWith: { requestId: request.requestId } });
        expect(adapter.currentMatchId).toBe(nextMatch);
        expect(adapter.gameCode).toBe(nextKey.game_code);
        expect(adapter.playerId).toBe(nextPlayer);
        expect(await adapter.getState()).toMatchObject({ label: "B-owned-completion" });
      } finally {
        off();
      }
    },
  );

  it("releases a claimed command unsent when pending-true reentry revokes its match authority", async () => {
    enterAcceptedFullMatch(adapter, established);
    const nextKey = { game_code: "GAME02", generation: 8 };
    const pending: boolean[] = [];
    let changed = false;
    adapter.onEvent((event) => {
      if (event.type !== "actionPendingChanged") return;
      pending.push(event.pending);
      if (!event.pending || changed) return;
      changed = true;
      receive(established, "DraftMatchStart", {
        match_id: "r2-t0", round: 2, game_code: nextKey.game_code, full_key: nextKey,
        player_token: "match-draft-token", your_player: 1, opponent_name: "Next opponent", opponent_player: 0,
      });
      // The same synchronous callback completes the replacement bootstrap too:
      // readiness alone must not bless the command already captured for match A.
      receive(established, "GameStarted", {
        state: matchState("next-match-ready"), your_player: 1, full_key: nextKey,
      });
    });
    expect(await trackRejection(adapter.submitAction({ type: "PassPriority" }, 0))()).toMatchObject({ code: "ACTION_NOT_SENT" });
    expect(submissionTypes(established)).toEqual([]);
    expect(pending).toEqual([true, false]);
    const current = trackRejection(adapter.submitAction({ type: "PassPriority" }, 1));
    receive(established, "StateUpdate", {
      state: matchState("next-match-complete"), events: [{ marker: "next-match-complete" }], full_key: nextKey,
    });
    expect(await current()).toMatchObject({ resolvedWith: { events: [{ marker: "next-match-complete" }] } });
  });

  it("settles a sent command when the same socket switches matches", async () => {
    enterAcceptedFullMatch(adapter, established);
    const nextKey = { game_code: "GAME03", generation: 9 };
    const first = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
    const firstId = lastSubmissionCommandId(established);
    receive(established, "DraftMatchStart", {
      match_id: "r3-t0", round: 3, game_code: nextKey.game_code, full_key: nextKey,
      player_token: "match-draft-token", your_player: 0, opponent_name: "Next opponent", opponent_player: 1,
    });
    // The outgoing match's slot is released before B's bootstrap commits.
    expect(await first()).toMatchObject({
      code: "REQUEST_FAILED",
      message: "The draft match changed before this command completed",
    });
    receive(established, "GameStarted", {
      state: matchState("switched-match-ready"), your_player: 0, full_key: nextKey,
    });
    // The old match's addressed failure is fenced by the new key: it can
    // neither resurrect the settled caller nor take the new slot.
    established.dispatchSynthetic("message", JSON.stringify({
      type: "ActionFailed", command_id: firstId, data: { message: "old match failed" },
    }));
    const next = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
    receive(established, "StateUpdate", {
      state: matchState("switched-match-complete"),
      events: [{ marker: "switched-match-complete" }], full_key: nextKey,
    });
    expect(await next()).toMatchObject({ resolvedWith: { events: [{ marker: "switched-match-complete" }] } });
  });

  it("refuses a synchronous retry from the pending callback instead of stamping it for the outgoing match", async () => {
    enterAcceptedFullMatch(adapter, established);
    const nextKey = { game_code: "GAME04", generation: 10 };
    const pending = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
    const sentAfterCommand = submissionTypes(established).length;
    const retries: Promise<unknown>[] = [];
    let fired = false;
    const off = adapter.onEvent((event) => {
      if (fired || event.type !== "actionPendingChanged" || event.pending) return;
      fired = true;
      retries.push(adapter.submitAction({ type: "PassPriority" }, 0).catch((error: unknown) => error));
    });
    receive(established, "DraftMatchStart", {
      match_id: "r4-t0", round: 4, game_code: nextKey.game_code, full_key: nextKey,
      player_token: "match-draft-token", your_player: 0, opponent_name: "Next opponent", opponent_player: 1,
    });
    off();
    expect(await pending()).toMatchObject({ code: "REQUEST_FAILED" });
    expect(retries).toHaveLength(1);
    // The retry raced the notification, not the authority: the new match is
    // already current and has no accepted GameStarted, so nothing is sent.
    expect(await retries[0]!).toMatchObject({ code: "ACTION_NOT_SENT" });
    expect(submissionTypes(established)).toHaveLength(sentAfterCommand);
  });

  it("sends the reconnect setup before a throwing pending listener can skip it", async () => {
    enterAcceptedFullMatch(adapter, established);
    const nextKey = { game_code: "GAME05", generation: 11 };
    const pending = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
    const off = adapter.onEvent((event) => {
      if (event.type === "actionPendingChanged" && !event.pending) {
        throw new Error("pending listener failed");
      }
    });
    try {
      expect(() => receive(established, "DraftMatchStart", {
        match_id: "r5-t0", round: 5, game_code: nextKey.game_code, full_key: nextKey,
        player_token: "match-draft-token", your_player: 0, opponent_name: "Next opponent", opponent_player: 1,
      })).toThrow("pending listener failed");
    } finally {
      off();
    }
    expect(await pending()).toMatchObject({ code: "REQUEST_FAILED" });
    const setups = () => established.send.mock.calls.filter(([raw]) =>
      (JSON.parse(String(raw)) as { type?: string }).type === "ReconnectDraft").length;
    // The setup left before the notification threw; a repeated announcement
    // already sees the new match and sends nothing further.
    expect(setups()).toBe(1);
    receive(established, "DraftMatchStart", {
      match_id: "r5-t0", round: 5, game_code: nextKey.game_code, full_key: nextKey,
      player_token: "match-draft-token", your_player: 0, opponent_name: "Next opponent", opponent_player: 1,
    });
    expect(setups()).toBe(1);
    // The next match's first command succeeds through the new authority.
    receive(established, "GameStarted", {
      state: matchState("throwing-retry"), your_player: 0, full_key: nextKey,
    });
    const retried = adapter.submitAction({ type: "PassPriority" }, 0);
    receive(established, "StateUpdate", {
      state: matchState("throwing-complete"),
      events: [{ marker: "throwing-complete" }], full_key: nextKey,
    });
    await expect(retried).resolves.toMatchObject({
      events: [{ marker: "throwing-complete" }],
    });
  });

  it("rejects an already-owned pick before sending and never treats a later broadcast as its receipt", async () => {
    const card = cutoverCard("already-owned-guard");
    await receiveDraftView(adapter, established, createMockDraftView({ pool: [card] }));
    const before = established.send.mock.calls.length;
    await expect(adapter.submitPick([card.instance_id])).rejects.toMatchObject({
      code: "PHASE_ERROR",
      message: "That card is already in your draft pool",
    });
    expect(established.send.mock.calls).toHaveLength(before);
    // A same-socket broadcast containing that instance cannot settle a request
    // that was never sent.
    receive(established, "DraftStateUpdate", { view: createMockDraftView({ pool: [card] }) });
    expect(established.send.mock.calls).toHaveLength(before);
  });

  it("still clears the pending indicator when a matchStarting subscriber throws", async () => {
    enterAcceptedFullMatch(adapter, established);
    const seen: boolean[] = [];
    const off = adapter.onEvent((event) => {
      if (event.type === "actionPendingChanged") seen.push(event.pending);
      if (event.type === "matchStarting") throw new Error("matchStarting listener failed");
    });
    const pending = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
    try {
      expect(() => receive(established, "DraftMatchStart", {
        match_id: "r6-t0", round: 6, game_code: "GAME06",
        full_key: { game_code: "GAME06", generation: 12 },
        player_token: "match-draft-token", your_player: 0, opponent_name: "Next opponent", opponent_player: 1,
      })).toThrow("matchStarting listener failed");
    } finally {
      off();
    }
    expect(await pending()).toMatchObject({ code: "REQUEST_FAILED" });
    // The clear belongs to the transition's completion path, not to a later
    // announcement that already sees the same match.
    expect(seen).toEqual([true, false]);
  });

  it("still clears the pending indicator when the setup send throws through an error listener", async () => {
    enterAcceptedFullMatch(adapter, established);
    const seen: boolean[] = [];
    const off = adapter.onEvent((event) => {
      if (event.type === "actionPendingChanged") seen.push(event.pending);
      if (event.type === "error") throw new Error("error listener failed");
    });
    const pending = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
    established.readyState = 3; // CLOSED: the setup send now emits an error.
    try {
      expect(() => receive(established, "DraftMatchStart", {
        match_id: "r7-t0", round: 7, game_code: "GAME07",
        full_key: { game_code: "GAME07", generation: 13 },
        player_token: "match-draft-token", your_player: 0, opponent_name: "Next opponent", opponent_player: 1,
      })).toThrow("error listener failed");
    } finally {
      off();
    }
    expect(await pending()).toMatchObject({ code: "REQUEST_FAILED" });
    // Setup and its failure sit inside the transition's completion boundary.
    expect(seen).toEqual([true, false]);
  });

  it.each(["serverHello", "draftViewUpdated"] as const)(
    "drains older reconnect views before the synchronous selected-inventory reply from a %s pick consumer",
    async (trigger) => {
      const card = cutoverCard("setup-fifo-selected-card");
      const initial = createMockDraftView({
        current_pack: [card], required_pick_count: 1, timer_remaining_ms: 30_000,
      });
      const older = createMockDraftView({ ...initial, timer_remaining_ms: 25_000 });
      const selected = createMockDraftView({
        ...initial, current_pack: null, required_pick_count: 0,
        pool: [card], pick_number: 1, timer_remaining_ms: 20_000,
      });
      await receiveDraftView(adapter, established, initial);
      const initialized = start("reconnect");
      const candidate = MockWebSocket.last!;
      const wire: string[] = [];
      let authenticated = false;
      candidate.send.mockImplementation((raw: string) => {
        const frame = JSON.parse(raw) as {
          type: string;
          data?: {
            draft_code: string; request_id: number;
            action: { type: string; data: { seat: number; card_instance_ids: string[] } };
          };
        };
        wire.push(frame.type);
        if (frame.type === "ClientHello") return;
        if (frame.type === "ReconnectDraft") {
          authenticated = true;
          // Both views were captured before the pick. They are older
          // admissions even when their callbacks synchronously cause a reply.
          answerReconnected(candidate, initial, frame.data!.request_id);
          receive(candidate, "DraftStateUpdate", { view: older });
          return;
        }
        if (!authenticated) throw new Error(`Strict peer rejected ${frame.type} before ReconnectDraft`);
        expect(raw).toBe(JSON.stringify({
          type: "DraftAction", data: {
            draft_code: "ABCD12",
            action: { type: "Pick", data: { seat: 0, card_instance_ids: [card.instance_id] } },
            request_id: frame.data!.request_id,
          },
        }));
        // The pick's own result, then the pod's update that every seat receives.
        receive(candidate, "DraftCommandAccepted", {
          request_id: frame.data!.request_id,
          result: { type: "Applied", data: { prompt_id: null, view: selected } },
        });
        receive(candidate, "DraftStateUpdate", { view: selected });
      });
      const settled = vi.fn();
      let picked: (() => Promise<unknown>) | undefined;
      const presented: DraftPlayerView[] = [];
      const off = adapter.onEvent((event) => {
        if (event.type === "draftViewUpdated") presented.push(event.view);
        if (picked || event.type !== trigger) return;
        const promise = adapter.submitPick([card.instance_id]);
        picked = trackRejection(promise);
        void promise.then(settled, settled);
      });
      try {
        await completeHandshake();
        expect(await initialized()).toEqual({ resolvedWith: undefined });
        expect(picked).toBeTypeOf("function");
        expect(await picked!()).toMatchObject({ resolvedWith: selected });
        expect(settled).toHaveBeenCalledExactlyOnceWith(selected);
        expect(adapter.currentDraftView).toEqual(selected);
        expect(adapter.currentDraftView?.pool).toContainEqual(card);
        expect(presented[presented.length - 1]).toEqual(selected);
        let firstSelection = -1;
        let lastUnselected = -1;
        for (let index = 0; index < presented.length; index++) {
          const view = presented[index]!;
          const hasSelection = view.pool.some((entry) => entry.instance_id === card.instance_id);
          if (hasSelection && firstSelection === -1) firstSelection = index;
          if (!hasSelection) lastUnselected = index;
        }
        expect(firstSelection).toBeGreaterThan(lastUnselected);
        expect(wire.indexOf("DraftAction")).toBeGreaterThan(wire.indexOf("ReconnectDraft"));
        expect(adapter.currentPhase).toBe("drafting");
      } finally {
        off();
      }
    },
  );

  it.each(["create", "join", "reconnect"] as const)(
    "orders %s setup before callbacks without lending a new draft the prior match's authority",
    async (kind) => {
      enterAcceptedFullMatch(adapter, established);
      const initialized = kind === "join"
        ? trackRejection(adapter.joinDraft("NEXT12", "Alice"))
        : start(kind);
      const candidate = MockWebSocket.last!;
      const wire: string[] = [];
      let authenticated = false;
      const setupType = kind === "create" ? "CreateDraftWithSettings"
        : kind === "join" ? "JoinDraftWithPassword" : "ReconnectDraft";
      const nextCredentials = { draft_code: "NEXT12", player_token: "next-draft-token", seat_index: 1 };
      const nextView = createMockDraftView({ status: "Lobby" });
      candidate.send.mockImplementation((raw: string) => {
        const frame = JSON.parse(raw) as {
          type: string; command_id?: unknown;
          data?: { request_id?: number; request?: { requestId: string } };
        };
        if (frame.type === setupType) {
          // Reenter before the raw setup send returns. This callback must not
          // expose the candidate until its setup is actually on the peer's wire.
          receive(candidate, "DraftTimerSync", { remaining_ms: 1234 });
          wire.push(frame.type);
          authenticated = true;
          const requestId = frame.data!.request_id!;
          if (kind === "create") {
            acceptCommand(candidate, setupType, { type: "Created", data: nextCredentials }, requestId);
          } else if (kind === "join") {
            acceptCommand(candidate, setupType, { type: "Joined", data: { ...nextCredentials, view: nextView } }, requestId);
          } else {
            answerReconnected(candidate, createMockDraftView({ status: "MatchInProgress" }), requestId);
          }
          return;
        }
        wire.push(frame.type);
        if (frame.type === "ClientHello") return;
        if (!authenticated) throw new Error(`Strict draft peer rejected unauthenticated ${frame.type}`);
        if (kind !== "reconnect" && ["Action", "PreviewManaPayment", "PreviewInteraction"].includes(frame.type)) {
          throw new Error(`Strict draft peer has no Full-game attachment for ${frame.type}`);
        }
        if (frame.type === "Action") {
          candidate.dispatchSynthetic("message", JSON.stringify({
            type: "StateUpdate", command_id: frame.command_id,
            data: { state: matchState("hello-command"), events: [{ marker: "hello-command" }], full_key: FULL_KEY },
          }));
        } else if (frame.type === "PreviewManaPayment") {
          receive(candidate, "ManaPaymentPreview", { request_id: frame.data?.request_id, source_ids: [7] });
        } else if (frame.type === "PreviewInteraction") {
          receive(candidate, "InteractionPreview", { preview: { requestId: frame.data?.request?.requestId } });
        } else if (frame.type === "DraftAction") {
          queueMicrotask(() => refuseCommand(candidate, "DraftAction", {
            type: "Rejected",
            data: { reason: `invalid transition from ${kind === "reconnect" ? "MatchInProgress" : "Lobby"}: SharedStackDecision` },
          }, frame.data!.request_id!));
        }
      });
      let helloAction: (() => Promise<unknown>) | undefined;
      let helloMana: (() => Promise<unknown>) | undefined;
      let helloInteraction: (() => Promise<unknown>) | undefined;
      let helloDraft: (() => Promise<unknown>) | undefined;
      let timerMana: (() => Promise<unknown>) | undefined;
      const off = adapter.onEvent((event) => {
        if (event.type === "timerSync") {
          timerMana = trackRejection(adapter.previewManaPayment({ type: "PassPriority" }, 0));
        }
        if (event.type !== "serverHello") return;
        expect(authenticated).toBe(true);
        helloAction = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
        helloMana = trackRejection(adapter.previewManaPayment({ type: "PassPriority" }, 0));
        helloInteraction = trackRejection(adapter.previewInteraction({
          requestId: "setup-first-preview" as PreviewRequestId,
          interactionId: "setup-first-interaction" as InteractionId,
          response: { type: "shortcut", data: { decision: { type: "fixed", data: { iterations: 1 } }, pins: [] } },
        }, 0));
        if (kind !== "reconnect") helloDraft = trackRejection(adapter.submitSharedStackDecision(0, "Take"));
      });
      try {
        await completeHandshake(CORRELATED_HELLO);
        expect(wire.indexOf(setupType)).toBeGreaterThan(wire.indexOf("ClientHello"));
        for (const type of ["Action", "DraftAction", "PreviewManaPayment", "PreviewInteraction"]) {
          const index = wire.indexOf(type);
          if (index !== -1) expect(index).toBeGreaterThan(wire.indexOf(setupType));
        }
        expect(helloAction).toBeTypeOf("function");
        if (kind === "reconnect") {
          for (const read of [helloAction, helloMana, helloInteraction, timerMana]) {
            expect(await read!()).toMatchObject({ code: "ACTION_NOT_SENT" });
          }
          expect(submissionTypes(candidate)).toEqual([]);
          enterAcceptedFullMatch(adapter, candidate);
          await expect(adapter.submitAction({ type: "PassPriority" }, 0)).resolves.toMatchObject({ events: [{ marker: "hello-command" }] });
          await expect(adapter.previewManaPayment({ type: "PassPriority" }, 0)).resolves.toEqual([7]);
          // The decision is answered by its own refusal, staged after B's
          // initial view, not against that bootstrap.
          await expect(adapter.submitSharedStackDecision(0, "Take")).rejects.toMatchObject({ code: "ACTION_REJECTED" });
        } else {
          for (const read of [helloAction, helloMana, helloInteraction, helloDraft, timerMana]) {
            expect(await read!()).toMatchObject({ code: "PHASE_ERROR" });
          }
          expect(submissionTypes(candidate)).toEqual([]);
          expect(adapter.currentPhase).toBe("lobby");
          expect(adapter.currentMatchId).toBeNull();
          expect(adapter.gameCode).toBeNull();
          expect(adapter.playerId).toBeNull();
          await expect(adapter.getSnapshot()).rejects.toMatchObject({ message: "No game state available" });
          // A real new draft is usable after its own credentials arrive, but a
          // decision in Lobby is refused. Both refusals must free the slot.
          for (let attempt = 0; attempt < 2; attempt++) {
            const decision = trackRejection(adapter.submitSharedStackDecision(0, "Take"));
            expect(await decision()).toMatchObject({ code: "ACTION_REJECTED", message: "invalid transition from Lobby: SharedStackDecision" });
          }
          expect(candidate.send).toHaveBeenCalledWith(JSON.stringify({
            type: "DraftAction",
            data: {
              draft_code: "NEXT12",
              action: { type: "SharedStackDecision", data: { seat: 1, pile: 0, decision: "Take" } },
              request_id: sentRequestId(candidate, "DraftAction"),
            },
          }));
        }
        expect(await initialized()).toMatchObject({ resolvedWith: kind === "join" ? nextView : undefined });
      } finally {
        off();
      }
    },
  );

  it("refuses A's pending-false reentry unsent while B's ReconnectDraft is being written", async () => {
    enterAcceptedFullMatch(adapter, established);
    const first = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
    let next: (() => Promise<unknown>) | undefined;
    const off = adapter.onEvent((event) => {
      if (event.type !== "actionPendingChanged" || event.pending) return;
      off();
      next = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
    });
    const initialized = start("reconnect");
    const candidate = MockWebSocket.last!;
    let setupSent = false;
    candidate.send.mockImplementation((raw: string) => {
      const frame: { type: string } = JSON.parse(raw);
      if (frame.type === "ClientHello") return;
      if (frame.type === "ReconnectDraft") {
        deliverOwnershipStateUpdate(established, "first-A-command");
        expect(next).toBeTypeOf("function");
        setupSent = true;
      } else if (!setupSent) {
        throw new Error(`Strict peer rejected ${frame.type} before B setup`);
      }
    });
    await completeHandshake();
    expect(await first()).toMatchObject({ resolvedWith: { events: [{ marker: "first-A-command" }] } });
    // Once the ReconnectDraft is being written the seat may already be B's:
    // the reentrant command is refused unsent, on neither socket.
    expect(await next!()).toMatchObject({ code: "ACTION_NOT_SENT" });
    expect(submissionTypes(candidate)).toEqual([]);
    expect(submissionTypes(established)).toEqual(["Action"]);
    expect(candidate.close).not.toHaveBeenCalled();
    answerReconnected(candidate, createMockDraftView({ status: "MatchInProgress" }));
    expect(await initialized()).toEqual({ resolvedWith: undefined });
  });

  it("drains a hello-consumer pick's synchronous selected inventory after every buffered admission", async () => {
    const card = cutoverCard("fifo-selected");
    const selectable = createMockDraftView({
      status: "Drafting", current_pack: [card], required_pick_count: 1,
    });
    const ambientOlder = createMockDraftView({ status: "Drafting", pick_number: 2 });
    const selected = createMockDraftView({ status: "Drafting", pick_number: 3, pool: [card] });
    const initialized = start("reconnect");
    const candidate = MockWebSocket.last!;
    const wire: string[] = [];
    candidate.send.mockImplementation((raw: string) => {
      const frame: { type: string; data?: { request_id?: number } } = JSON.parse(raw);
      wire.push(frame.type);
      if (frame.type === "ReconnectDraft") {
        // Both frames are admitted before the candidate is published.
        answerReconnected(candidate, selectable, frame.data!.request_id!);
        receive(candidate, "DraftStateUpdate", { view: ambientOlder });
      } else if (frame.type === "DraftAction") {
        // The strict peer answers inside the send. That reply must queue behind
        // the admission already buffered, not overtake it.
        acceptCommand(candidate, "DraftAction", {
          type: "Applied", data: { prompt_id: null, view: selected },
        }, frame.data!.request_id!);
      }
    });
    let pick: (() => Promise<unknown>) | undefined;
    const off = adapter.onEvent((event) => {
      if (event.type !== "draftViewUpdated" || pick !== undefined) return;
      if (!event.view.current_pack?.some((entry) => entry.instance_id === card.instance_id)) return;
      pick = trackRejection(adapter.submitPick([card.instance_id]));
    });
    try {
      await completeHandshake();
      expect(await initialized()).toEqual({ resolvedWith: undefined });
      expect(pick).toBeTypeOf("function");
      await expect(pick!()).resolves.toMatchObject({ resolvedWith: { pool: [card] } });
      expect(adapter.currentDraftView?.pick_number).toBe(3);
      expect(adapter.currentDraftView?.pool).toEqual([card]);
      expect(wire.indexOf("DraftAction")).toBeGreaterThan(wire.indexOf("ReconnectDraft"));
    } finally {
      off();
    }
  });

  it("does not expose a failed setup candidate to hello consumers or steal A's pending pick", async () => {
    const card = cutoverCard("setup-failure-pick");
    await receiveDraftView(adapter, established, createMockDraftView({
      current_pack: [card], required_pick_count: 1,
    }));
    const pick = trackRejection(adapter.submitPick([card.instance_id]));
    const hello = vi.fn();
    const off = adapter.onEvent((event) => { if (event.type === "serverHello") hello(); });
    const initialized = start("reconnect");
    const candidate = MockWebSocket.last!;
    candidate.send.mockImplementation((raw: string) => {
      const frame: { type: string } = JSON.parse(raw);
      if (frame.type === "ReconnectDraft") {
        throw new Error("Strict peer setup send failed");
      }
    });
    try {
      await completeHandshake();
      expect(await initialized()).toMatchObject({ code: "WS_CLOSED", message: "Failed to send setup frame" });
      expect(hello).not.toHaveBeenCalled();
      expect(candidate.close).toHaveBeenCalledOnce();
      expect(await pick()).toBe("never settled");
      answerApplied(established, createMockDraftView({ pool: [card] }));
      expect(await pick()).toMatchObject({ resolvedWith: { pool: [card] } });
    } finally {
      off();
    }
  });

  it("settles unready game refusals and an owned draft request once when the hello callback disposes", async () => {
    enterAcceptedFullMatch(adapter, established);
    const action = vi.fn();
    const preview = vi.fn();
    const draft = vi.fn();
    const initialized = start("reconnect");
    const candidate = MockWebSocket.last!;
    adapter.onEvent((event) => {
      if (event.type !== "serverHello") return;
      void adapter.submitAction({ type: "PassPriority" }, 0).then(action, action);
      void adapter.previewManaPayment({ type: "PassPriority" }, 0).then(preview, preview);
      void adapter.submitSharedStackDecision(0, "Take").then(draft, draft);
      adapter.dispose();
    });
    await completeHandshake();
    expect(await initialized()).toMatchObject({ code: "WS_CLOSED" });
    await drainArt();
    expect(action).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ code: "ACTION_NOT_SENT" }));
    expect(preview).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ code: "ACTION_NOT_SENT" }));
    expect(draft).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ code: "WS_CLOSED" }));
    expect(candidate.close).toHaveBeenCalledOnce();
  });

  it("10 listener exception rejects its owner and closes the incomplete installed socket", async () => {
    const sentinel = new Error("hello listener sentinel");
    adapter.onEvent((event) => { if (event.type === "serverHello") throw sentinel; });
    const read = start("reconnect");
    const ws = await completeHandshake();
    expect(await read()).toBe(sentinel);
    expect(ws.close).toHaveBeenCalled();
    expect(await trackRejection(adapter.submitPick(["after-listener-failure"]))()).toMatchObject({ code: "WS_CLOSED" });
  });

  it("11 reentrant hello replacement closes A and rejects only its initializer", async () => {
    let next: (() => Promise<unknown>) | undefined;
    const off = adapter.onEvent((event) => {
      if (event.type === "serverHello") {
        off();
        next = start("create");
      }
    });
    const first = start("reconnect");
    const a = MockWebSocket.last!;
    await completeHandshake();
    expect(a.close).toHaveBeenCalled();
    expect(await first()).toMatchObject({ message: expect.stringMatching(/supersed/i) });
    expect(next).toBeTypeOf("function");
    const b = await completeHandshake();
    reply(b, "create");
    expect(await next!()).toEqual({ resolvedWith: undefined });
  });

  it("J1 opening reconnect is superseded by join", async () => {
    const first = start("reconnect");
    const a = MockWebSocket.last!;
    const join = trackRejection(adapter.joinDraft("NEXT12", "Alice"));
    const b = await completeHandshake();
    expect(await first()).toMatchObject({ message: expect.stringMatching(/supersed/i) });
    expect(a.close).toHaveBeenCalled();
    const view = createMockDraftView();
    answerJoined(b, view, credentials);
    expect(await join()).toEqual({ resolvedWith: view });
  });

  it.each(["success", "failure"] as const)("J2 sent join survives replacement create %s", async (outcome) => {
    const join = trackRejection(adapter.joinDraft("NEXT12", "Alice"));
    const j = await completeHandshake();
    expect(frames(j)).toContain("JoinDraftWithPassword");
    const read = start("create");
    const b = await completeHandshake();
    expect(j.close).not.toHaveBeenCalled();
    if (outcome === "failure") {
      answerRejected(b, "CreateDraftWithSettings", "create failed");
      expect(await read()).toMatchObject({ code: "ACTION_REJECTED", message: "create failed" });
      expect(await join()).toBe("never settled");
    }
    const view = createMockDraftView({ pick_number: 3 });
    answerJoined(j, view, credentials);
    expect(await join()).toEqual({ resolvedWith: view });
    if (outcome === "success") {
      expect(await read()).toBe("never settled");
      reply(b, "create");
      expect(await read()).toEqual({ resolvedWith: undefined });
    }
  });

  it("J3 opening join is cancelled by reconnect without rejecting the replacement", async () => {
    const join = trackRejection(adapter.joinDraft("NEXT12", "Alice"));
    const j = MockWebSocket.last!;
    const read = start("reconnect");
    const b = await completeHandshake();
    expect(await join()).toMatchObject({ message: expect.stringMatching(/supersed/i) });
    expect(j.close).toHaveBeenCalled();
    reply(b, "reconnect");
    expect(await read()).toEqual({ resolvedWith: undefined });
  });

  it("J4 join stays cancellable during its hello notification", async () => {
    let created: (() => Promise<unknown>) | undefined;
    const off = adapter.onEvent((event) => {
      if (event.type === "serverHello") {
        off();
        created = start("create");
      }
    });
    const join = trackRejection(adapter.joinDraft("NEXT12", "Alice"));
    const j = MockWebSocket.last!;
    await completeHandshake();
    expect(await join()).toMatchObject({ message: expect.stringMatching(/supersed/i) });
    expect(j.close).toHaveBeenCalled();
    expect(created).toBeTypeOf("function");
    const b = await completeHandshake();
    reply(b, "create");
    expect(await created!()).toEqual({ resolvedWith: undefined });
  });

  it.each(["close", "error"] as const)(
    "J6 keeps a dialing join pending through the established socket's %s and settles it on its own result",
    async (failure) => {
      const events = vi.fn();
      adapter.onEvent(events);
      const settle = vi.spyOn(
        adapter as unknown as { settleDraftAction: (result: unknown, onlySocket?: unknown) => boolean },
        "settleDraftAction",
      );
      const join = trackRejection(adapter.joinDraft("NEXT12", "Alice"));
      const j = MockWebSocket.last!;
      // The join holds the draft pair while its handshake is still open, so no
      // hello has been accepted and no setup frame can have gone out yet.
      expect(await join()).toBe("never settled");
      expect(frames(j)).toEqual([]);
      expect(events.mock.calls.filter(([event]) => event.type === "serverHello")).toHaveLength(0);

      // The join's reply can arrive only on its own candidate, so the
      // established socket's failure does not settle it.
      if (failure === "close") established.dispatchEvent(new Event("close"));
      else established.onerror?.();
      expect(settle).toHaveBeenCalledExactlyOnceWith(expect.any(Error), established);
      expect(settle.mock.results.map((result) => result.value)).toEqual([false]);
      expect(await join()).toBe("never settled");

      const resumed = await completeHandshake();
      expect(resumed).toBe(j);
      expect(frames(j).filter((type) => type === "JoinDraftWithPassword")).toHaveLength(1);
      const view = createMockDraftView({ pick_number: 2 });
      answerJoined(j, view, { draft_code: "NEXT12", player_token: "next-token", seat_index: 1 });
      expect(await join()).toEqual({ resolvedWith: view });
      expect(adapter.credential).toEqual({ draftCode: "NEXT12", playerToken: "next-token", seatIndex: 1 });
    },
  );

  it("abandons a join's candidate whose own error settled the join while its setup receipt was pending", async () => {
    const events = vi.fn();
    adapter.onEvent(events);
    const join = trackRejection(adapter.joinDraft("NEXT12", "Alice"));
    const j = MockWebSocket.last!;
    expect(j).not.toBe(established);
    let releaseReceipt!: () => void;
    j.sendReceipt = vi.fn(() => new Promise<void>((resolve) => { releaseReceipt = resolve; }));
    j.dispatchSynthetic("message", SERVER_HELLO);
    await vi.waitFor(() => expect(j.sendReceipt).toHaveBeenCalledOnce());
    // Reach: the held receipt carries the join's setup frame.
    expect(writtenFrames(j).map((frame) => frame.type)).toContain("JoinDraftWithPassword");

    // The handshake bound the claim to the candidate, so its own error settles the join.
    j.onerror!();
    expect(await join()).toMatchObject({ code: "WS_ERROR", message: "WebSocket connection failed" });

    releaseReceipt();
    for (let turn = 0; turn < 3; turn++) await new Promise((resolve) => setTimeout(resolve, 0));

    expect(j.close).toHaveBeenCalledOnce();
    expect(established.close).not.toHaveBeenCalled();
    expect(events.mock.calls.filter(([event]) => event.type === "serverHello")).toHaveLength(0);
    expect(adapter.credential).toEqual({ draftCode: "ABCD12", playerToken: "tok123", seatIndex: 0 });
  });

  it.each(["create", "reconnect", "join"] as const)("L1 dispose fences queued %s continuation", async (kind) => {
    const read = kind === "join"
      ? trackRejection(adapter.joinDraft("NEXT12", "Alice"))
      : start(kind);
    const a = MockWebSocket.last!;
    expect(a.onmessage).toBeTypeOf("function");
    a.dispatchSynthetic("message", SERVER_HELLO);
    adapter.dispose();
    await Promise.resolve();
    await Promise.resolve();
    expect(frames(a)).toEqual(["ClientHello"]);
    expect(a.close).toHaveBeenCalled();
    expect(await read()).toMatchObject({ code: "WS_CLOSED", message: expect.stringMatching(/disposed/) });
  });

  it("H1 preserves reconnect handshake timeout", async () => {
    vi.useFakeTimers();
    try {
      let outcome: unknown = "never settled";
      void adapter.reconnectDraft().then(
        (value) => { outcome = { resolvedWith: value }; },
        (error) => { outcome = error; },
      );
      const ws = MockWebSocket.last!;
      expect(ws.onmessage).toBeTypeOf("function");
      await vi.advanceTimersByTimeAsync(5000);
      expect(outcome).toMatchObject({ code: "WS_ERROR", message: expect.stringMatching(/5000ms/), recoverable: true });
      expect(ws.close).toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("H3 preserves reconnect websocket error before hello", async () => {
    const read = start("reconnect");
    const ws = MockWebSocket.last!;
    expect(ws.onerror).toBeTypeOf("function");
    ws.onerror!();
    expect(await read()).toMatchObject({ code: "WS_ERROR", message: "WebSocket error during handshake", recoverable: true });
    expect(ws.close).toHaveBeenCalled();
  });

  it.each(["error", "close"] as const)("H4 preserves current installed reconnect %s failure", async (type) => {
    const events = vi.fn();
    adapter.onEvent(events);
    const read = start("reconnect");
    const ws = await completeHandshake();
    expect(frames(ws)).toContain("ReconnectDraft");
    const callback = type === "error" ? ws.onerror : ws.onclose;
    expect(callback).toBeTypeOf("function");
    callback!();
    expect(await read()).toMatchObject({ code: type === "error" ? "WS_ERROR" : "WS_CLOSED", recoverable: true });
    // The close settled this socket's own reconnect init: that rejection is the
    // operation's failure signal, not a lost established connection.
    if (type === "close") expect(events).not.toHaveBeenCalledWith({ type: "disconnected" });
  });

  it("D1 settles the owning init before close notification listeners run (failing-before regression)", async () => {
    const reconnect = start("reconnect");
    const b = await completeHandshake();
    enterAcceptedFullMatch(adapter, b);
    const submission = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
    expect(b.onclose).toBeTypeOf("function");

    const sentinel = new Error("close notification listener sentinel");
    let listenerThrew = false;
    adapter.onEvent((event) => {
      // One-shot: `dispose()` re-emits `pending: false` in teardown and must
      // not turn this listener into a hook failure.
      if (event.type === "actionPendingChanged" && !event.pending && !listenerThrew) {
        listenerThrew = true;
        throw sentinel;
      }
    });
    // The listener runs and its exception escapes `onclose`. The owning init
    // must already be settled by then, so this rejection is observable.
    expect(() => b.onclose!()).toThrow(sentinel);
    expect(listenerThrew).toBe(true);
    expect(await reconnect()).toMatchObject({
      code: "WS_CLOSED",
      message: "Connection closed before draft started",
      recoverable: true,
    });
    expect(await submission()).toMatchObject({
      code: "WS_CLOSED",
      message: "Connection closed during action",
      recoverable: true,
    });
  });

  it("D2 a throwing waitingForPlayers listener does not strand a successful create (failing-before regression)", async () => {
    const create = start("create");
    const b = await completeHandshake();
    expect(frames(b)).toContain("CreateDraftWithSettings");
    expect(b.onmessage).toBeTypeOf("function");

    const sentinel = new Error("waitingForPlayers listener sentinel");
    let listenerThrew = false;
    adapter.onEvent((event) => {
      // One-shot: teardown emits other events, and a listener that fires twice
      // would blur which dispatch this row pins.
      if (event.type === "waitingForPlayers" && !listenerThrew) {
        listenerThrew = true;
        throw sentinel;
      }
    });
    // The listener runs and its exception escapes the message handler. The
    // create init must already be settled by then: the base adapter emitted
    // `waitingForPlayers` BEFORE resolving the create, so this row is
    // base-failing (the promise never settles there), not parent-failing.
    expect(() => answerCreated(b, credentials)).toThrow(sentinel);
    expect(listenerThrew).toBe(true);
    expect(await create()).toEqual({ resolvedWith: undefined });
  });

  it("H5 established socket close without a pending init emits disconnected once", () => {
    const events = vi.fn();
    adapter.onEvent(events);
    // beforeEach awaited the real create's result, so no init is pending
    // and `established` is the installed socket holding the draft token.
    // Dispatch the close event only: production listens through the `onclose`
    // property, and this test environment (happy-dom) routes a dispatched
    // "close" event to that property. `dispatchSynthetic("close")` also invokes
    // `onclose` directly, which delivers this one close twice.
    established.dispatchEvent(new Event("close"));
    expect(events.mock.calls.filter(([event]) => event.type === "disconnected")).toHaveLength(1);
  });

  it("P1 reconnect handshake failure does not reject a sent pick", async () => {
    const card = cutoverCard("card-1");
    await receiveDraftView(adapter, established, createMockDraftView({
      current_pack: [card], required_pick_count: 1,
    }));
    const pick = trackRejection(adapter.submitPick(["card-1"]));
    expect(frames(established)).toContain("DraftAction");
    const read = start("reconnect");
    const failed = MockWebSocket.last!;
    expect(failed.onerror).toBeTypeOf("function");
    failed.onerror!();
    expect(await read()).toMatchObject({ code: "WS_ERROR" });
    expect(await pick()).toBe("never settled");
    const view = createMockDraftView({ pick_number: 4, pool: [card] });
    answerApplied(established, view);
    expect(await pick()).toEqual({ resolvedWith: view });
  });

  it("P2 reconnect setup failure detaches before close and preserves a sent pick", async () => {
    const card = cutoverCard("card-1");
    await receiveDraftView(adapter, established, createMockDraftView({
      current_pack: [card], required_pick_count: 1,
    }));
    const pick = trackRejection(adapter.submitPick(["card-1"]));
    const read = start("reconnect");
    const failed = MockWebSocket.last!;
    let installedHandlers = false;
    failed.close.mockImplementation(() => failed.dispatchSynthetic("close"));
    failed.send.mockImplementation((raw: string) => {
      const frame: { type: string } = JSON.parse(raw);
      if (frame.type === "ReconnectDraft") {
        installedHandlers = typeof failed.onclose === "function" && typeof failed.onerror === "function";
        throw new Error("setup send sentinel");
      }
    });
    await completeHandshake();
    expect(installedHandlers).toBe(true);
    expect(await pick()).toBe("never settled");
    expect(await read()).toMatchObject({ code: "WS_CLOSED", message: "Failed to send setup frame" });
    expect(failed.close).toHaveBeenCalled();
    const view = createMockDraftView({ pick_number: 5, pool: [card] });
    answerApplied(established, view);
    expect(await pick()).toEqual({ resolvedWith: view });
  });

  it("S1 a throwing error listener during a failed setup send still rejects the reconnect (failing-before regression)", async () => {
    const card = cutoverCard("card-1");
    await receiveDraftView(adapter, established, createMockDraftView({
      current_pack: [card], required_pick_count: 1,
    }));
    const pick = trackRejection(adapter.submitPick(["card-1"]));
    expect(frames(established)).toContain("DraftAction");
    const reconnect = start("reconnect");
    const failed = MockWebSocket.last!;
    let setupSendAttempted = false;
    let listenerEntered = false;
    failed.send.mockImplementation((raw: string) => {
      const frame: { type: string } = JSON.parse(raw);
      if (frame.type === "ReconnectDraft") {
        setupSendAttempted = true;
        throw new Error("setup send sentinel");
      }
    });
    const listenerSentinel = new Error("setup-send error listener sentinel");
    adapter.onEvent((event) => {
      if (event.type === "error") {
        listenerEntered = true;
        throw listenerSentinel;
      }
    });
    await completeHandshake();
    expect(setupSendAttempted).toBe(true);
    expect(listenerEntered).toBe(true);
    // `send()` emits `error` before the attachment catch runs, so the listener's
    // exception escapes through that catch; the catch must still reject the
    // owning reconnect and close the incomplete socket.
    expect(await reconnect()).toBe(listenerSentinel);
    expect(failed.close).toHaveBeenCalled();
    const view = createMockDraftView({ pick_number: 6, pool: [card] });
    answerApplied(established, view);
    expect(await pick()).toEqual({ resolvedWith: view });
  });

  it("P3 reconnect without credentials rejects without opening a socket", async () => {
    adapter.dispose();
    const last = MockWebSocket.last;
    expect(await trackRejection(adapter.reconnectDraft())()).toMatchObject({
      code: "WS_ERROR", message: "No draft session to reconnect to", recoverable: false,
    });
    expect(MockWebSocket.last).toBe(last);
  });

  describe("correlated command results", () => {
    const OTHER1 = { draft_code: "OTHER1", player_token: "other-token", seat_index: 5 };
    const NEXT = { draft_code: "NEXT12", player_token: "next-token", seat_index: 1 };

    /** A view the shared classifier refuses. */
    function reviewView(): DraftPlayerView {
      return { ...createMockDraftView(), status: "Review" } as unknown as DraftPlayerView;
    }

    function recorded(target: ServerDraftAdapter = adapter): ServerDraftAdapterEvent[] {
      const seen: ServerDraftAdapterEvent[] = [];
      target.onEvent((event) => seen.push(event));
      return seen;
    }

    const types = (seen: ServerDraftAdapterEvent[]) => seen.map((event) => event.type);

    /** The raw setup frame `type` written on `ws`, which ends with its `request_id`. */
    function rawFrame(ws: MockWebSocket, type: DraftCommandType): string {
      const raw = ws.send.mock.calls.map(([frame]) => String(frame))
        .filter((frame) => (JSON.parse(frame) as { type?: string }).type === type).pop();
      if (raw === undefined) throw new Error(`No ${type} was written`);
      return raw;
    }

    /** Pends a pick of a card the current view offers on `socket`. */
    async function pendingPick(socket: MockWebSocket, instanceId: string) {
      const card = cutoverCard(instanceId);
      await receiveDraftView(adapter, socket, createMockDraftView({ current_pack: [card], required_pick_count: 1 }));
      const pick = adapter.submitPick([card.instance_id]);
      return { card, pick, read: trackRejection(pick), id: sentRequestId(socket, "DraftAction") };
    }

    it("settles a create only on its own Created result; unowned frames change nothing", async () => {
      const seen = recorded();
      const creating = adapter.createDraft(settings);
      const read = trackRejection(creating);
      const ws = await completeHandshake();
      const n = sentRequestId(ws, "CreateDraftWithSettings");
      expect(rawFrame(ws, "CreateDraftWithSettings").endsWith(`,"request_id":${n}}}`)).toBe(true);
      receive(ws, "DraftStateUpdate", { view: createMockDraftView() });
      receive(ws, "DraftStateUpdate", { view: reviewView() });
      receive(ws, "DraftCommandAccepted", { request_id: n + 1, result: { type: "Created", data: OTHER1 } });
      receive(ws, "DraftCommandAccepted", {
        request_id: n, result: { type: "Reconnected", data: { view: createMockDraftView() } },
      });
      receive(ws, "DraftCommandRefused", { request_id: n + 1, refusal: { type: "Rejected", data: { reason: "r" } } });
      receive(ws, "Error", { message: "unrelated" });
      expect(await read()).toBe("never settled");
      expect(adapter.credential).toBeNull();
      expect(types(seen)).not.toContain("draftActionRejected");
      expect(types(seen)).toContain("incompatible");
      expect(types(seen)).toContain("error");
      // The awaiting caller sees the event first and a complete credential.
      const log: string[] = [];
      adapter.onEvent((event) => { if (event.type === "waitingForPlayers") log.push("waitingForPlayers"); });
      void creating.then(() => log.push(`continuation:seat=${adapter.credential?.seatIndex}`));
      answerCreated(ws, { draft_code: "NEXT12", player_token: "next-token", seat_index: 0 });
      expect(await read()).toEqual({ resolvedWith: undefined });
      expect(log).toEqual(["waitingForPlayers", "continuation:seat=0"]);
      expect(adapter.credential).toEqual({ draftCode: "NEXT12", playerToken: "next-token", seatIndex: 0 });
    });

    it("installs nothing from a superseded create's late result; the successor settles on its own", async () => {
      const first = start("create");
      const a = await completeHandshake();
      const firstId = sentRequestId(a, "CreateDraftWithSettings");
      const second = start("create");
      expect(await first()).toMatchObject({ code: "WS_CLOSED", message: expect.stringMatching(/supersed/i) });
      // A's late answer arrives while A is still current and B is still dialing.
      receive(a, "DraftCommandAccepted", { request_id: firstId, result: { type: "Created", data: OTHER1 } });
      expect(adapter.credential).toBeNull();
      const b = await completeHandshake();
      answerCreated(b, NEXT);
      expect(await second()).toEqual({ resolvedWith: undefined });
      expect(adapter.credential).toEqual({ draftCode: "NEXT12", playerToken: "next-token", seatIndex: 1 });
    });

    it("does not settle a create from its id on another socket", async () => {
      const { read: pick } = await pendingPick(established, "create-other-socket");
      const read = start("create");
      const b = await completeHandshake();
      // A owns the pending pick, so it stays open.
      expect(established.close).not.toHaveBeenCalled();
      const n = sentRequestId(b, "CreateDraftWithSettings");
      receive(established, "DraftCommandAccepted", { request_id: n, result: { type: "Created", data: OTHER1 } });
      expect(await read()).toBe("never settled");
      expect(adapter.credential).toBeNull();
      answerCreated(b, NEXT);
      expect(await read()).toEqual({ resolvedWith: undefined });
      expect(adapter.credential).toEqual({ draftCode: "NEXT12", playerToken: "next-token", seatIndex: 1 });
      expect(await pick()).toBe("never settled");
    });

    it("settles an action whose result carries a refused view before announcing it, even when a listener throws", async () => {
      const { pick, read } = await pendingPick(established, "refused-view");
      const log: string[] = [];
      const sentinel = new Error("incompatible listener sentinel");
      let thrown = 0;
      adapter.onEvent((event) => { if (event.type === "incompatible") log.push("incompatible"); });
      adapter.onEvent((event) => {
        if (event.type !== "incompatible") return;
        thrown++;
        throw sentinel;
      });
      void pick.catch((error: unknown) => { log.push(`rejected:${(error as { code?: string }).code}`); });

      expect(() => answerApplied(established, reviewView())).toThrow(sentinel);
      const refusal = await read();
      expect(refusal).toBeInstanceOf(Draft27IncompatibilityError);
      expect(refusal).toMatchObject({ code: "review_status" });
      expect(thrown).toBe(1);
      expect(log).toEqual(["incompatible", "rejected:review_status"]);

      const draftActions = () => frames(established).filter((type) => type === "DraftAction").length;
      const writtenBefore = draftActions();
      const next = await pendingPick(established, "after-refused-view");
      expect(draftActions()).toBe(writtenBefore + 1);
      expect(await next.read()).toBe("never settled");
    });

    it("settles a join only on its own Joined result, which announces nothing itself", async () => {
      const seen = recorded();
      const read = trackRejection(adapter.joinDraft("NEXT12", "Alice"));
      const j = await completeHandshake();
      const id = sentRequestId(j, "JoinDraftWithPassword");
      expect(rawFrame(j, "JoinDraftWithPassword").endsWith(`,"request_id":${id}}}`)).toBe(true);
      receive(j, "DraftStateUpdate", { view: createMockDraftView({ pick_number: 1 }) });
      expect(await read()).toBe("never settled");
      expect(adapter.credential).toBeNull();
      receive(j, "DraftStateUpdate", { view: reviewView() });
      receive(j, "Error", { message: "unrelated" });
      receive(j, "DraftCommandAccepted", {
        request_id: id + 1, result: { type: "Joined", data: { ...OTHER1, view: createMockDraftView() } },
      });
      receive(j, "DraftCommandAccepted", {
        request_id: id, result: { type: "Applied", data: { prompt_id: null, view: createMockDraftView() } },
      });
      expect(await read()).toBe("never settled");
      expect(adapter.credential).toBeNull();
      const view = createMockDraftView({ status: "Lobby", pick_number: 2 });
      const before = seen.filter((event) => event.type === "draftViewUpdated").length;
      answerJoined(j, view, NEXT);
      expect(await read()).toEqual({ resolvedWith: view });
      expect(adapter.credential).toEqual({ draftCode: "NEXT12", playerToken: "next-token", seatIndex: 1 });
      expect(seen.filter((event) => event.type === "draftViewUpdated")).toHaveLength(before);
    });

    it("rejects a protected pod's join on its PasswordRequired refusal with the translated text", async () => {
      const read = trackRejection(adapter.joinDraft("NEXT12", "Alice"));
      const j = await completeHandshake();
      expect(rawFrame(j, "JoinDraftWithPassword").endsWith(`,"request_id":${sentRequestId(j, "JoinDraftWithPassword")}}}`))
        .toBe(true);
      // The lobby's own game-room frame answers no draft command.
      receive(j, "PasswordRequired", { game_code: "NEXT12" });
      expect(await read()).toBe("never settled");
      refuseCommand(j, "JoinDraftWithPassword", { type: "PasswordRequired" });
      const refused = await read();
      expect(refused).toBeInstanceOf(AdapterError);
      expect(refused).toMatchObject({ code: "PASSWORD_REQUIRED", message: "Password Required", recoverable: true });

      i18n.addResourceBundle("de", "multiplayer", deMultiplayer, true, true);
      await i18n.changeLanguage("de");
      try {
        const translated = trackRejection(adapter.joinDraft("NEXT12", "Alice"));
        const k = await completeHandshake();
        refuseCommand(k, "JoinDraftWithPassword", { type: "PasswordRequired" });
        expect(await translated()).toMatchObject({
          code: "PASSWORD_REQUIRED", message: "Passwort erforderlich", recoverable: true,
        });
      } finally {
        await i18n.changeLanguage("en");
      }
    });

    it("rejects a join on a wrong password's refusal with the server's reason", async () => {
      const read = trackRejection(adapter.joinDraft("NEXT12", "Alice", "guess"));
      const j = await completeHandshake();
      expect(rawFrame(j, "JoinDraftWithPassword").endsWith(`,"request_id":${sentRequestId(j, "JoinDraftWithPassword")}}}`))
        .toBe(true);
      answerRejected(j, "JoinDraftWithPassword", "Wrong password");
      expect(await read()).toMatchObject({ code: "ACTION_REJECTED", message: "Wrong password", recoverable: true });
    });

    it("settles a reconnect only on its own Reconnected result, announcing its view before the caller resumes", async () => {
      const reconnecting = adapter.reconnectDraft();
      const read = trackRejection(reconnecting);
      const ws = await completeHandshake();
      const n = sentRequestId(ws, "ReconnectDraft");
      receive(ws, "DraftStateUpdate", { view: createMockDraftView({ pick_number: 1 }) });
      expect(await read()).toBe("never settled");
      const log: string[] = [];
      adapter.onEvent((event) => {
        if (event.type === "draftViewUpdated") log.push(`event:view=${event.view.pick_number === 42}`);
      });
      void reconnecting.then(() => log.push(`continuation:installed=${adapter.currentDraftView?.pick_number === 42}`));
      answerReconnected(ws, createMockDraftView({ pick_number: 42 }), n);
      log.push("after-dispatch");
      expect(await read()).toEqual({ resolvedWith: undefined });
      expect(log).toEqual(["event:view=true", "after-dispatch", "continuation:installed=true"]);
    });

    it("leaves a reconnect pending through refused views, errors and results of another kind or id", async () => {
      const seen = recorded();
      const read = start("reconnect");
      const ws = await completeHandshake();
      const n = sentRequestId(ws, "ReconnectDraft");
      const held = adapter.credential;
      receive(ws, "DraftStateUpdate", { view: reviewView() });
      expect(types(seen)).toContain("incompatible");
      expect(await read()).toBe("never settled");
      receive(ws, "Error", { message: "unrelated" });
      expect(seen).toContainEqual({ type: "error", message: "unrelated" });
      expect(await read()).toBe("never settled");
      receive(ws, "DraftCommandAccepted", { request_id: n, result: { type: "Created", data: OTHER1 } });
      expect(await read()).toBe("never settled");
      expect(adapter.credential).toEqual(held);
      receive(ws, "DraftCommandAccepted", {
        request_id: n + 1, result: { type: "Reconnected", data: { view: createMockDraftView({ pick_number: 77 }) } },
      });
      expect(await read()).toBe("never settled");
      expect(adapter.currentDraftView?.pick_number).not.toBe(77);
      answerReconnected(ws, createMockDraftView({ pick_number: 3 }), n);
      expect(await read()).toEqual({ resolvedWith: undefined });
      expect(adapter.currentDraftView?.pick_number).toBe(3);
    });

    it("does not settle a reconnect from its id on another socket", async () => {
      const { pick, read: pickRead } = await pendingPick(established, "reconnect-other-socket");
      const read = start("reconnect");
      const b = await completeHandshake();
      expect(established.close).not.toHaveBeenCalled();
      const n = sentRequestId(b, "ReconnectDraft");
      receive(established, "DraftCommandAccepted", {
        request_id: n, result: { type: "Reconnected", data: { view: createMockDraftView({ pick_number: 88 }) } },
      });
      expect(await read()).toBe("never settled");
      expect(adapter.currentDraftView?.pick_number).not.toBe(88);
      answerReconnected(b, createMockDraftView({ pick_number: 4 }), n);
      expect(await read()).toEqual({ resolvedWith: undefined });
      expect(await pickRead()).toBe("never settled");
      const picked = createMockDraftView({ pick_number: 5 });
      answerApplied(established, picked);
      await expect(pick).resolves.toEqual(picked);
    });

    it("settles a pick only on its own Applied result; the pod's update that follows announces it once", async () => {
      const seen = recorded();
      const { card, pick, read, id } = await pendingPick(established, "own-applied");
      expect(rawFrame(established, "DraftAction").endsWith(`,"request_id":${id}}}`)).toBe(true);
      receive(established, "DraftStateUpdate", { view: createMockDraftView({ pool: [card] }) });
      expect(await read()).toBe("never settled");
      receive(established, "DraftStateUpdate", { view: reviewView() });
      expect(types(seen)).toContain("incompatible");
      receive(established, "Error", { message: "unrelated" });
      receive(established, "DraftCommandAccepted", {
        request_id: id, result: { type: "Joined", data: { draft_code: "ABCD12", player_token: "other", seat_index: 5, view: createMockDraftView() } },
      });
      receive(established, "DraftCommandAccepted", {
        request_id: id + 1, result: { type: "Applied", data: { prompt_id: null, view: createMockDraftView() } },
      });
      expect(await read()).toBe("never settled");
      expect(adapter.credential).toEqual({ draftCode: "ABCD12", playerToken: "tok123", seatIndex: 0 });
      const after = createMockDraftView({ pick_number: 9, pool: [card] });
      const log: string[] = [];
      adapter.onEvent((event) => { if (event.type === "draftViewUpdated") log.push("event"); });
      void pick.then(() => log.push("continuation"));
      answerApplied(established, after);
      expect(await read()).toEqual({ resolvedWith: after });
      expect(log).toEqual(["continuation"]);
      expect(adapter.currentDraftView).toEqual(after);
      receive(established, "DraftStateUpdate", { view: after });
      expect(log).toEqual(["continuation", "event"]);
    });

    it("rejects a pick on its own refusal and announces the reason once", async () => {
      const seen = recorded();
      const { read } = await pendingPick(established, "own-refusal");
      answerRejected(established, "DraftAction", "Not your turn");
      expect(await read()).toMatchObject({ code: "ACTION_REJECTED", message: "Not your turn", recoverable: true });
      expect(seen.filter((event) => event.type === "draftActionRejected")).toEqual([
        { type: "draftActionRejected", reason: "Not your turn" },
      ]);
    });

    it("refuses a pick's Applied result that carries a refused view, installing nothing", async () => {
      const seen = recorded();
      const { read } = await pendingPick(established, "refused-applied");
      const held = adapter.currentDraftView;
      answerApplied(established, reviewView());
      const refusal = await read();
      expect(refusal).toBeInstanceOf(Draft27IncompatibilityError);
      expect(refusal).toMatchObject({ code: "review_status" });
      expect(types(seen)).toContain("incompatible");
      expect(adapter.currentDraftView).toBe(held);
    });

    it.each(["shared-stack decision", "deck"] as const)(
      "settles a %s only on its own Applied result",
      async (kind) => {
        const action = kind === "deck" ? adapter.submitDeck(["Plains"], []) : adapter.submitSharedStackDecision(0, "Take");
        const read = trackRejection(action);
        await drainArt();
        const id = sentRequestId(established, "DraftAction");
        receive(established, "DraftStateUpdate", { view: createMockDraftView({ pick_number: 1 }) });
        expect(await read()).toBe("never settled");
        receive(established, "DraftStateUpdate", { view: reviewView() });
        receive(established, "Error", { message: "unrelated" });
        receive(established, "DraftCommandAccepted", {
          request_id: id, result: { type: "Joined", data: { ...OTHER1, view: createMockDraftView() } },
        });
        receive(established, "DraftCommandAccepted", {
          request_id: id + 1, result: { type: "Applied", data: { prompt_id: null, view: createMockDraftView() } },
        });
        expect(await read()).toBe("never settled");
        expect(adapter.credential).toEqual({ draftCode: "ABCD12", playerToken: "tok123", seatIndex: 0 });
        const after = createMockDraftView({ pick_number: 6 });
        answerApplied(established, after);
        expect(await read()).toEqual({ resolvedWith: after });
      },
    );

    const nextMatch = {
      match_id: "r2-t0", round: 2, game_code: "GAME02", full_key: { game_code: "GAME02", generation: 1 },
      player_token: "match-draft-token", your_player: 0, opponent_name: "Bob", opponent_player: 1,
    };

    it("treats a match transition's reattach as its own command", async () => {
      const { pick, read: pickRead, id: pickId } = await pendingPick(established, "reattach-own-command");
      receive(established, "DraftMatchStart", nextMatch);
      const m = sentRequestId(established, "ReconnectDraft");
      expect(m).not.toBe(pickId);
      const u = createMockDraftView({ pick_number: 11 });
      receive(established, "DraftStateUpdate", { view: u });
      receive(established, "DraftStateUpdate", { view: reviewView() });
      receive(established, "Error", { message: "unrelated" });
      receive(established, "DraftCommandAccepted", {
        request_id: m, result: { type: "Applied", data: { prompt_id: null, view: createMockDraftView({ pick_number: 12 }) } },
      });
      receive(established, "DraftCommandAccepted", {
        request_id: m + 1, result: { type: "Reconnected", data: { view: createMockDraftView({ pick_number: 13 }) } },
      });
      expect(adapter.currentDraftView).toEqual(u);
      const seen = recorded();
      const v = createMockDraftView({ pick_number: 14 });
      answerReconnected(established, v, m);
      expect(adapter.currentDraftView).toEqual(v);
      expect(seen.filter((event) => event.type === "draftViewUpdated")).toHaveLength(1);
      expect(await pickRead()).toBe("never settled");
      const picked = createMockDraftView({ pick_number: 15 });
      answerApplied(established, picked);
      await expect(pick).resolves.toEqual(picked);
    });

    it("announces a match reattach's refusal without settling the pending pick", async () => {
      const { pick, read: pickRead } = await pendingPick(established, "reattach-refused");
      const seen = recorded();
      receive(established, "DraftMatchStart", nextMatch);
      // The seat-authority refusal of the reattach, which the server answers
      // on this socket when another socket took the seat after this one saw
      // the transition.
      const reason = "This socket's draft session identity is no longer current";
      answerRejected(established, "ReconnectDraft", reason);
      expect(seen.filter((event) => event.type === "draftActionRejected")).toEqual([
        { type: "draftActionRejected", reason },
      ]);
      expect(await pickRead()).toBe("never settled");
      // Synthetic: the server answers this socket's frames in the order they
      // were written, so the pick's own answer comes before the reattach's.
      // This one stands in for it, to show the refusal left the pick owed.
      const picked = createMockDraftView({ pick_number: 16 });
      answerApplied(established, picked);
      await expect(pick).resolves.toEqual(picked);
    });

    it("answers a retired socket's pick only there", async () => {
      const { card, pick, read, id } = await pendingPick(established, "retired-pick");
      const reconnecting = start("reconnect");
      const b = await completeHandshake();
      const v = createMockDraftView({ pick_number: 21 });
      answerReconnected(b, v);
      expect(await reconnecting()).toEqual({ resolvedWith: undefined });
      const seen = recorded();
      receive(b, "DraftCommandAccepted", {
        request_id: id, result: { type: "Applied", data: { prompt_id: null, view: createMockDraftView({ pick_number: 22 }) } },
      });
      expect(adapter.currentDraftView).toEqual(v);
      expect(types(seen)).not.toContain("draftViewUpdated");
      expect(await read()).toBe("never settled");
      receive(established, "DraftStateUpdate", { view: createMockDraftView({ pool: [card] }) });
      expect(await read()).toBe("never settled");
      const picked = createMockDraftView({ pick_number: 23, pool: [card] });
      answerApplied(established, picked);
      await expect(pick).resolves.toEqual(picked);
      expect(adapter.currentDraftView).toEqual(v);
    });

    it("answers a match reattach only on the socket it was written on", async () => {
      await pendingPick(established, "retired-reattach");
      const reconnecting = start("reconnect");
      const b = await completeHandshake();
      answerReconnected(b, createMockDraftView({ pick_number: 31 }));
      expect(await reconnecting()).toEqual({ resolvedWith: undefined });
      receive(b, "DraftMatchStart", nextMatch);
      const m = sentRequestId(b, "ReconnectDraft");
      // The retired socket still owns the pick, so it is open to deliver this.
      expect(established.close).not.toHaveBeenCalled();
      receive(established, "DraftCommandAccepted", {
        request_id: m, result: { type: "Reconnected", data: { view: createMockDraftView({ pick_number: 32 }) } },
      });
      expect(adapter.currentDraftView?.pick_number).toBe(31);
      const v2 = createMockDraftView({ pick_number: 33 });
      answerReconnected(b, v2, m);
      expect(adapter.currentDraftView).toEqual(v2);
    });

    it("mints ids from 1, distinct and increasing per adapter, across socket replacement", async () => {
      MockWebSocket.last = null;
      const session = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
      try {
        const creating = session.createDraft(settings);
        const first = await completeHandshake();
        answerCreated(first, SEAT);
        await creating;
        const card = cutoverCard("minted-1");
        await receiveDraftView(session, first, createMockDraftView({ current_pack: [card], required_pick_count: 1 }));
        const pick = session.submitPick([card.instance_id]);
        answerApplied(first, createMockDraftView({ pool: [card] }));
        await pick;
        receive(first, "DraftMatchStart", nextMatch);
        MockWebSocket.last = null;
        const reconnecting = session.reconnectDraft();
        await vi.waitFor(() => expect(MockWebSocket.last).not.toBeNull());
        const second = MockWebSocket.last!;
        second.dispatchSynthetic("message", SERVER_HELLO);
        await vi.waitFor(() => expect(frames(second)).toContain("ReconnectDraft"));
        const nextCard = cutoverCard("minted-2");
        answerReconnected(second, createMockDraftView({ current_pack: [nextCard], required_pick_count: 1 }));
        await reconnecting;
        void session.submitPick([nextCard.instance_id]).catch(() => undefined);
        const ids = [first, second].flatMap((socket) => writtenFrames(socket)
          .filter((frame) => typeof frame.data?.request_id === "number")
          .map((frame) => [frame.type, frame.data!.request_id]));
        expect(ids).toEqual([
          ["CreateDraftWithSettings", 1], ["DraftAction", 2], ["ReconnectDraft", 3],
          ["ReconnectDraft", 4], ["DraftAction", 5],
        ]);
      } finally {
        session.dispose();
      }
    });

    it("serializes a FIFO policy intent before request_id, and omits it when absent", async () => {
      void adapter.createDraft({
        ...settings,
        fifoPolicy: { selection: { burns_per_pick: 1, discard_threshold: 2 }, review_seconds: 30 },
      }).catch(() => undefined);
      const ws = await completeHandshake();
      const id = sentRequestId(ws, "CreateDraftWithSettings");
      expect(rawFrame(ws, "CreateDraftWithSettings").endsWith(
        `"fifo_policy":{"selection":{"burns_per_pick":1,"discard_threshold":2},"review_seconds":30},"request_id":${id}}}`,
      )).toBe(true);
      void adapter.createDraft(settings).catch(() => undefined);
      const plain = await completeHandshake();
      const plainFrame = rawFrame(plain, "CreateDraftWithSettings");
      expect(plainFrame).not.toContain("fifo_policy");
      expect(plainFrame.endsWith(`"pod_size":8,"request_id":${sentRequestId(plain, "CreateDraftWithSettings")}}}`)).toBe(true);
    });

    describe("a server that hosts no drafts", () => {
      const noModeHello = JSON.stringify({
        ...JSON.parse(SERVER_HELLO),
        data: { ...JSON.parse(SERVER_HELLO).data, mode: undefined },
      });

      function freshAdapter(): ServerDraftAdapter {
        MockWebSocket.last = null;
        return new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
      }

      it.each([
        ["LobbyOnly", lobbyHello],
        ["no mode", noModeHello],
      ] as const)("refuses a create before its setup frame on a %s hello", async (_label, hello) => {
        const fresh = freshAdapter();
        const seen = recorded(fresh);
        try {
          const read = trackRejection(fresh.createDraft(settings));
          const candidate = await completeHandshake(hello);
          expect(frames(candidate)).toEqual(["ClientHello"]);
          const refused = await read();
          expect(refused).toBeInstanceOf(AdapterError);
          expect(refused).toMatchObject({ code: "WS_ERROR", message: "Connection Error", recoverable: false });
          expect(candidate.close).toHaveBeenCalled();
          receive(candidate, "Error", { message: "unknown tag: CreateDraftWithSettings" });
          expect(types(seen)).not.toContain("error");
          expect(fresh.credential).toBeNull();
        } finally {
          fresh.dispose();
        }
      });

      it("refuses it in the player's language", async () => {
        const fresh = freshAdapter();
        i18n.addResourceBundle("de", "draft", deDraft, true, true);
        await i18n.changeLanguage("de");
        try {
          const read = trackRejection(fresh.createDraft(settings));
          const candidate = await completeHandshake(lobbyHello);
          expect(frames(candidate)).toEqual(["ClientHello"]);
          expect(await read()).toMatchObject({ code: "WS_ERROR", message: "Verbindungsfehler", recoverable: false });
        } finally {
          await i18n.changeLanguage("en");
          fresh.dispose();
        }
      });

      it("refuses a join before its setup frame and frees the action slot", async () => {
        const fresh = freshAdapter();
        try {
          const read = trackRejection(fresh.joinDraft("NEXT12", "Alice"));
          const candidate = await completeHandshake(lobbyHello);
          expect(frames(candidate)).toEqual(["ClientHello"]);
          expect(await read()).toMatchObject({ code: "WS_ERROR", message: "Connection Error", recoverable: false });
          expect(candidate.close).toHaveBeenCalled();
          const next = trackRejection(fresh.joinDraft("NEXT12", "Alice"));
          const host = await completeHandshake();
          expect(frames(host)).toEqual(["ClientHello", "JoinDraftWithPassword"]);
          expect(await next()).toBe("never settled");
        } finally {
          fresh.dispose();
        }
      });

      it("refuses an explicit reconnect before its setup frame and keeps the incumbent", async () => {
        const held = adapter.credential;
        const read = start("reconnect");
        const candidate = await completeHandshake(lobbyHello);
        expect(frames(candidate)).toEqual(["ClientHello"]);
        expect(await read()).toMatchObject({ code: "WS_ERROR", message: "Connection Error", recoverable: false });
        expect(candidate.close).toHaveBeenCalled();
        expect(established.close).not.toHaveBeenCalled();
        expect(adapter.credential).toEqual(held);
        void adapter.submitPick(["after-host-refusal"]).catch(() => undefined);
        expect(frames(established)).toContain("DraftAction");
      });

      it("writes the setup frame on a Full hello", async () => {
        const fresh = freshAdapter();
        try {
          const read = trackRejection(fresh.createDraft(settings));
          const candidate = await completeHandshake();
          expect(frames(candidate)).toEqual(["ClientHello", "CreateDraftWithSettings"]);
          expect(await read()).toBe("never settled");
        } finally {
          fresh.dispose();
        }
      });
    });
  });
});

describe("draft attachment open failures", () => {
  const settings = {
    displayName: "Alice",
    setCodes: ["MKM"],
    kind: "Premier" as const,
    public: true,
    tournamentFormat: "Swiss" as const,
    podPolicy: "Competitive" as const,
    podSize: 8,
  };
  const credentials = { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 };
  let adapter: ServerDraftAdapter;

  beforeEach(async () => {
    injectedOpenFailure.current = null;
    openedUrls.length = 0;
    MockWebSocket.last = null;
    adapter = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
    const created = adapter.createDraft(settings);
    const established = await completeHandshake();
    answerCreated(established, credentials);
    await created;
    // Forget the setup connection: only the injected failure may open now.
    openedUrls.length = 0;
    MockWebSocket.last = null;
  });

  afterEach(() => {
    injectedOpenFailure.current = null;
    adapter.dispose();
    vi.restoreAllMocks();
  });

  function start(kind: "create" | "reconnect" | "join"): Promise<unknown> {
    switch (kind) {
      case "create":
        return adapter.createDraft(settings);
      case "reconnect":
        return adapter.reconnectDraft();
      case "join":
        return adapter.joinDraft("NEXT12", "Alice");
    }
  }

  // `openPhaseSocket` forwards ordinary rejections from LAN authorization
  // unwrapped, so both shapes reach `attachSocket` before a socket exists. The
  // player sees an `Error`'s own message, never its `String` form.
  const failures = [
    { label: "an Error", error: new Error("LAN approval denied"), message: "LAN approval denied" },
    { label: "a non-Error value", error: "denied", message: "denied" },
  ];

  it.each(
    (["create", "reconnect", "join"] as const).flatMap((kind) =>
      failures.map((failure) => ({ kind, ...failure })),
    ),
  )("$kind through $label rejects as a recoverable WS_ERROR without opening a socket", async ({ kind, error, message }) => {
    injectedOpenFailure.current = { error };
    const read = trackRejection(start(kind));

    const outcome = await read();
    expect(outcome).toBeInstanceOf(AdapterError);
    expect(outcome).toMatchObject({ code: "WS_ERROR", message, recoverable: true });
    // The failure came from the open itself: it was attempted exactly once and
    // no transport was ever created, so no setup frame could have been sent.
    expect(openedUrls).toEqual(["ws://localhost:9374/ws"]);
    expect(MockWebSocket.last).toBeNull();
  });
});

// ── Negotiated StateCodecV1 delivery ────────────────────────────────────
//
// The decoder is substituted: these rows prove the draft transport routes,
// gates and recovers. Exact reconstruction is the real-WASM integration row.

const CODEC_SERVER_HELLO = JSON.stringify({
  type: "ServerHello",
  data: {
    server_version: "0.0.0-test",
    build_commit: "testhash",
    protocol_version: PROTOCOL_VERSION,
    mode: "Full",
    command_correlation: "CommandIdV1",
    state_codecs: ["StateCodecV1"],
  },
});
const CODEC_SERVER_CONFIRMATION = JSON.stringify({
  type: "ServerHello",
  data: { server_version: "0.0.0-test", selected_state_codec: "StateCodecV1" },
});

type DraftDecodeResult =
  | { kind: "decoded"; json: string }
  | { kind: "resyncRequired" };

function draftCodecSession(handler: (frame: Uint8Array) => DraftDecodeResult) {
  const decode = vi.fn(async (frame: Uint8Array) => handler(frame));
  const close = vi.fn();
  return { session: { decode, close }, decode, close };
}

function draftFrame(type: "Full" | "Delta", envelope: unknown): string {
  return JSON.stringify({ type, data: { state: envelope, revision: 1 } });
}

/** Decode handler that unwraps the frame's embedded envelope verbatim. */
function decodeEnvelope(frame: Uint8Array): DraftDecodeResult {
  const parsed = JSON.parse(new TextDecoder().decode(frame)) as { data: { state: unknown } };
  return { kind: "decoded", json: JSON.stringify(parsed.data.state) };
}

async function startCodecDraft(session: StateCodecSession, correlated = true) {
  MockWebSocket.last = null;
  const provider = vi.fn(async () => session);
  const adapter = new ServerDraftAdapter("ws://localhost:9374/ws", {
    stateCodecSessionProvider: provider,
  });
  const createPromise = adapter.createDraft({
    displayName: "Alice",
    setCodes: ["MKM"],
    kind: "Premier",
    public: true,
    tournamentFormat: "Swiss",
    podPolicy: "Competitive",
    podSize: 8,
  });
  await vi.waitFor(() => expect(MockWebSocket.last).not.toBeNull());
  const ws = MockWebSocket.last!;
  const hello = JSON.parse(CODEC_SERVER_HELLO);
  if (!correlated) delete hello.data.command_correlation;
  ws.dispatchSynthetic("message", JSON.stringify(hello));
  await vi.waitFor(() => expect(ws.send).toHaveBeenCalledWith(
    expect.stringContaining('"type":"CreateDraftWithSettings"'),
  ));
  ws.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
  // The answered create's id: no pending command owns it afterwards.
  const createRequestId = sentRequestId(ws, "CreateDraftWithSettings");
  answerCreated(ws, { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 });
  await createPromise;
  // Private transport identity is observed only to discriminate retired-wrapper races.
  const attached = adapter as unknown as { ws: unknown };
  return { adapter, ws, session, provider, transport: attached.ws, createRequestId };
}

/**
 * Drives a codec socket to an accepted match: DraftMatchStart, then the Full
 * frame whose decoded text is the genuine GameStarted envelope.
 */
async function enterCodecMatch(
  ws: MockWebSocket,
  events: unknown[],
  matchId = "r1-t0",
): Promise<void> {
  const firstEvent = events.length;
  receive(ws, "DraftMatchStart", {
    match_id: matchId,
    round: 1,
    game_code: FULL_KEY.game_code,
    full_key: FULL_KEY,
    player_token: "match-draft-token",
    your_player: 0,
    opponent_name: "Bob",
    opponent_player: 1,
  });
  ws.dispatchSynthetic("message", draftFrame("Full", {
    type: "GameStarted",
    data: { state: matchState("accepted-full-start"), your_player: 0, full_key: FULL_KEY },
  }));
  await vi.waitFor(() =>
    expect(events.slice(firstEvent)).toContainEqual(expect.objectContaining({
      type: "gameStateUpdated", state: expect.objectContaining({ label: "accepted-full-start" }),
    })),
  );
  // GameStarted cannot be a Delta baseline. Establish StateUpdate shape first.
  ws.dispatchSynthetic("message", draftFrame("Full", {
    type: "StateUpdate",
    data: { state: matchState("accepted-update"), events: [], full_key: FULL_KEY },
  }));
  await vi.waitFor(() => expect(events.slice(firstEvent)).toContainEqual(expect.objectContaining({
    type: "gameStateUpdated", state: expect.objectContaining({ label: "accepted-update" }),
  })));
  ws.send.mockClear();
}

/** The snapshot-transport counterpart of {@link enterCodecMatch}: plain frames, no decoder. */
async function enterPlainMatch(
  ws: MockWebSocket,
  events: unknown[],
  matchId = "r1-t0",
): Promise<void> {
  receive(ws, "DraftMatchStart", {
    match_id: matchId,
    round: 1,
    game_code: FULL_KEY.game_code,
    full_key: FULL_KEY,
    player_token: "match-draft-token",
    your_player: 0,
    opponent_name: "Bob",
    opponent_player: 1,
  });
  receive(ws, "GameStarted", {
    state: matchState("plain-start"), your_player: 0, full_key: FULL_KEY,
  });
  await vi.waitFor(() =>
    expect(events).toContainEqual(expect.objectContaining({ type: "gameStateUpdated" })),
  );
  receive(ws, "StateUpdate", {
    state: matchState("plain-update"), events: [], full_key: FULL_KEY,
  });
  await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
    type: "gameStateUpdated", state: expect.objectContaining({ label: "plain-update" }),
  })));
  ws.send.mockClear();
}

/** Whether this socket's ClientHello offered StateCodecV1. */
function offeredCodec(ws: MockWebSocket): boolean {
  const hello = ws.send.mock.calls
    .map(([text]) => JSON.parse(text as string) as { type?: string; data?: { state_codecs?: unknown } })
    .find((frame) => frame.type === "ClientHello");
  if (!hello) throw new Error("no ClientHello was sent");
  return hello.data?.state_codecs !== undefined;
}

/** The adapter's delivery policy, observed only to discriminate when it was decided. */
function policyOf(adapter: ServerDraftAdapter): unknown {
  return (adapter as unknown as { stateCodec: { deliveryPolicy: unknown } }).stateCodec.deliveryPolicy;
}

/**
 * A real `StateCodecRuntime` over a scripted engine, exposed as the lease
 * provider the shared WasmAdapter facade hands out. The poison verdict is the
 * runtime's own and is not mocked: `script.trapNext` makes the engine's next
 * decode raise a genuine `WebAssembly.RuntimeError`, which the runtime latches
 * before it refuses every later open and decode, whichever session asks.
 */
function realRuntimeCodec() {
  interface FakeHandle { json(): string; free(): void; clone_handle(): FakeHandle }
  const script = { trapNext: false };
  const handle = (json: string): FakeHandle => ({
    json: () => json,
    free: vi.fn(),
    clone_handle: () => handle(json),
  });
  const decodedHandles: FakeHandle[] = [];
  const engine = {
    state_codec_decode: vi.fn((frame: Uint8Array) => {
      if (script.trapNext) {
        script.trapNext = false;
        throw new WebAssembly.RuntimeError("unreachable");
      }
      const parsed = JSON.parse(new TextDecoder().decode(frame)) as { data: { state: unknown } };
      const decoded = handle(JSON.stringify(parsed.data.state));
      decodedHandles.push(decoded);
      return decoded;
    }),
  };
  const runtime = new StateCodecRuntime(engine as unknown as EngineModule);
  const provider = vi.fn(async (): Promise<StateCodecSession | null> => {
    const sessionId = runtime.open();
    return {
      decode: async (frame) => runtime.decode(sessionId, frame),
      close: () => runtime.close(sessionId),
    };
  });
  const latestBaseline = () => {
    const baseline = decodedHandles[decodedHandles.length - 1];
    if (!baseline) throw new Error("No codec baseline was decoded");
    return baseline;
  };
  return { engine, runtime, script, provider, latestBaseline };
}

/**
 * Submits a command on `ws` and completes it with its correlated StateUpdate,
 * as a codec Delta frame or as a plain snapshot frame.
 */
async function completeDraftCommand(
  adapter: ServerDraftAdapter,
  ws: MockWebSocket,
  label: string,
  transport: "codec" | "plain",
): Promise<void> {
  const before = submissionTypes(ws).length;
  const settled = trackRejection(adapter.submitAction({ type: "PassPriority" } as GameAction, 0));
  await vi.waitFor(() => expect(submissionTypes(ws)).toHaveLength(before + 1));
  const completion = {
    type: "StateUpdate",
    command_id: lastSubmissionCommandId(ws),
    data: { state: matchState(label), events: [], full_key: FULL_KEY },
  };
  ws.dispatchSynthetic("message", transport === "codec"
    ? draftFrame("Delta", completion)
    : JSON.stringify(completion));
  await expect(settled()).resolves.toMatchObject({ resolvedWith: { events: [] } });
}

describe("ServerDraftAdapter — negotiated StateCodecV1", () => {
  it("emits the same match state and events as the snapshot stream", async () => {
    const matchStart = {
      match_id: "r1-t0",
      round: 1,
      game_code: FULL_KEY.game_code,
      full_key: FULL_KEY,
      player_token: "match-draft-token",
      your_player: 0,
      opponent_name: "Bob",
      opponent_player: 1,
    };
    const startedState = matchState("codec-start");
    const gameStarted = { type: "GameStarted", data: {
      state: startedState, your_player: 0, full_key: FULL_KEY,
      legal_actions: [{ type: "PassPriority" }], auto_pass_recommended: true,
      spell_costs: { "12": { generic: 1 } }, derived: { marker: "雪 🧙" },
    } };
    const updateState = matchState("codec-update");
    const stateUpdate = {
      type: "StateUpdate",
      data: { state: updateState, events: [{ marker: "codec-update" }], full_key: FULL_KEY,
        log_entries: [debugLogEntry("Éowyn")] },
    };

    const codec = await startCodecDraft(draftCodecSession(decodeEnvelope).session);
    const codecEvents: unknown[] = [];
    codec.adapter.onEvent((event) => codecEvents.push(event));
    receive(codec.ws, "DraftMatchStart", matchStart);
    codec.ws.dispatchSynthetic("message", draftFrame("Full", gameStarted));
    codec.ws.dispatchSynthetic("message", draftFrame("Full", stateUpdate));

    const snapshot = new ServerDraftAdapter("ws://localhost:9374/ws", {
      stateCodecSessionProvider: null,
    });
    const snapshotEvents: unknown[] = [];
    snapshot.onEvent((event) => snapshotEvents.push(event));
    MockWebSocket.last = null;
    const createPromise = snapshot.createDraft({
      displayName: "Alice",
      setCodes: ["MKM"],
      kind: "Premier",
      public: true,
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      podSize: 8,
    });
    await vi.waitFor(() => expect(MockWebSocket.last).not.toBeNull());
    const ws = MockWebSocket.last!;
    ws.dispatchSynthetic("message", SERVER_HELLO);
    await vi.waitFor(() =>
      expect((snapshot as unknown as { ws: unknown }).ws).not.toBeNull(),
    );
    answerCreated(ws, { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 });
    await createPromise;
    receive(ws, "DraftMatchStart", matchStart);
    ws.dispatchSynthetic("message", JSON.stringify(gameStarted));
    ws.dispatchSynthetic("message", JSON.stringify(stateUpdate));

    const shape = (events: unknown[]) => events
      .filter((event): event is { type: string } =>
        typeof event === "object" && event !== null && "type" in event)
      .filter((event) => event.type === "gameStateUpdated")
      .map((event) => {
        const typed = event as {
          state?: unknown;
          events?: unknown;
          legalResult?: unknown;
          logEntries?: unknown;
        };
        return {
          state: typed.state,
          events: typed.events,
          legalResult: typed.legalResult,
          logEntries: typed.logEntries,
        };
      });

    expect(shape(codecEvents)).toHaveLength(2);
    const expected = [{
      state: { ...startedState, derived: gameStarted.data.derived }, events: [],
      legalResult: { actions: gameStarted.data.legal_actions, autoPassRecommended: true,
        endContinuousEffectOffers: [], manaPaymentShortcutActions: [],
        spellCosts: gameStarted.data.spell_costs, legalActionsByObject: undefined,
        activationBlockReasons: undefined, viewerInteraction: undefined },
      logEntries: undefined,
    }, {
      state: { ...updateState, derived: undefined }, events: stateUpdate.data.events,
      legalResult: { actions: [], autoPassRecommended: false, endContinuousEffectOffers: [],
        manaPaymentShortcutActions: [], spellCosts: undefined, legalActionsByObject: undefined,
        activationBlockReasons: undefined, viewerInteraction: undefined },
      logEntries: stateUpdate.data.log_entries,
    }];
    expect(shape(snapshotEvents)).toEqual(expected);
    expect(shape(codecEvents)).toEqual(expected);
    expect(shape(codecEvents)).toEqual(shape(snapshotEvents));
    codec.adapter.dispose();
    snapshot.dispose();
  });

  it("treats a rejection in a new match as bootstrap-fatal, not recoverable", async () => {
    let calls = 0;
    const session = draftCodecSession((frame) => {
      calls++;
      // Match A's GameStarted and first update establish a live stream.
      return calls <= 2 ? decodeEnvelope(frame) : { kind: "resyncRequired" };
    });
    const { adapter, ws } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));

    await enterCodecMatch(ws, events);
    expect(events).toContainEqual(expect.objectContaining({ type: "gameStateUpdated" }));

    // Match B: a different match id resets bootstrap to pending.
    receive(ws, "DraftMatchStart", {
      match_id: "r2-t0",
      round: 2,
      game_code: FULL_KEY.game_code,
      full_key: FULL_KEY,
      player_token: "match-draft-token",
      your_player: 0,
      opponent_name: "Carol",
      opponent_player: 1,
    });
    const startedB = { type: "GameStarted", data: { state: matchState("b-start"), your_player: 0, full_key: FULL_KEY } };
    ws.dispatchSynthetic("message", draftFrame("Full", startedB));

    await vi.waitFor(() => expect(events).toContainEqual({ type: "disconnected" }));
    expect(ws.send).toHaveBeenCalledWith('{"type":"ResyncState"}');
    expect(
      ws.send.mock.calls.filter(([value]) => value === '{"type":"ResyncState"}'),
    ).toHaveLength(1);
    expect(
      events.some((event) =>
        (event as { type?: string; state?: { label?: string } }).type === "gameStateUpdated"
        && (event as { state?: { label?: string } }).state?.label === "b-start"),
    ).toBe(false);
  });

  it.each(["Action", "Interaction"] as const)(
    "rejects a reentrant %s during fatal codec close without stranding a submission",
    async (kind) => {
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws } = await startCodecDraft(session.session);
      const events: ServerDraftAdapterEvent[] = [];
      adapter.onEvent((event) => events.push(event));
      // Model native close without synthesizing another close event. The inner
      // socket remains OPEN throughout the wrapper's synchronous notification.
      ws.close.mockImplementation(() => { ws.readyState = 3; });
      let stop: (() => void) | undefined;
      try {
        await enterCodecMatch(ws, events);
        await completeDraftCommand(adapter, ws, "healthy-before-fatal-close", "codec");
        expect(session.decode).toHaveBeenCalledTimes(3);
        expect(submissionTypes(ws)).toEqual(["Action"]);
        expect(ws.close).not.toHaveBeenCalled();
        events.length = 0;

        const pendingStates: boolean[] = [];
        const innerStatesAtReentry: number[] = [];
        const reentrant: Array<() => Promise<unknown>> = [];
        let attempted = false;
        stop = adapter.onEvent((event) => {
          if (event.type !== "actionPendingChanged") return;
          pendingStates.push(event.pending);
          if (event.pending || attempted) return;
          attempted = true;
          innerStatesAtReentry.push(ws.readyState);
          // Attach rejection observation in the callback itself: neither an
          // immediate rejection nor a stranded replacement may go unobserved.
          reentrant.push(trackRejection(kind === "Action"
            ? adapter.submitAction({ type: "PassPriority" }, 0)
            : adapter.submitInteraction(interactionSubmission("fatal-close-reentry"), 0)));
        });

        const pending = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
        expect(submissionTypes(ws)).toEqual(["Action", "Action"]);
        const sentBeforeFatal = ws.send.mock.calls.length;
        // A rejected decode Promise is fatal, unlike a resyncRequired verdict.
        session.decode.mockRejectedValueOnce(new Error("decoder rejection sentinel"));
        ws.dispatchSynthetic("message", draftFrame("Delta", {
          type: "StateUpdate",
          data: { state: matchState("fatal-decode"), events: [], full_key: FULL_KEY },
        }));

        await vi.waitFor(() => expect(events).toContainEqual({ type: "disconnected" }));
        expect(session.decode).toHaveBeenCalledTimes(4);
        expect(await pending()).toBeInstanceOf(AdapterError);
        expect(reentrant).toHaveLength(1);
        expect(innerStatesAtReentry).toEqual([MockWebSocket.OPEN]);
        await expect(reentrant[0]()).resolves.toBeInstanceOf(AdapterError);
        expect(ws.send).toHaveBeenCalledTimes(sentBeforeFatal);
        expect(submissionTypes(ws)).toEqual(["Action", "Action"]);
        expect(pendingStates).toEqual([true, false]);
        expect(events.filter((event) => event.type === "disconnected")).toHaveLength(1);
        expect(ws.close).toHaveBeenCalledOnce();
        expect(session.close).toHaveBeenCalledOnce();
      } finally {
        stop?.();
        adapter.dispose();
      }
    },
  );

  it("keeps the incumbent's recovery gate closed when a replacement candidate fails before setup", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const candidate = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    // Test-only probe: the recovery gate has no public surface.
    const internals = adapter as unknown as { stateCodec: { assertNotRecovering(): void } };
    const gateOpen = () => {
      try {
        internals.stateCodec.assertNotRecovering();
        return true;
      } catch {
        return false;
      }
    };
    ws.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate",
      data: { state: matchState("recoverable-10"), events: [], full_key: FULL_KEY, state_revision: 10 },
    }));
    await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
      type: "gameStateUpdated", state: expect.objectContaining({ label: "recoverable-10" }),
    })));
    session.decode.mockResolvedValueOnce({ kind: "resyncRequired" });
    ws.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate",
      data: { state: matchState("rejected-delta"), events: [], full_key: FULL_KEY, state_revision: 11 },
    }));
    await vi.waitFor(() => expect(gateOpen()).toBe(false));
    // A failing candidate: its setup frame cannot be sent, so it is abandoned.
    provider.mockResolvedValueOnce(candidate.session);
    const initialized = trackRejection(adapter.createDraft({
      displayName: "Contender", setCodes: ["TST"], kind: "Premier", public: false,
      tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
    }));
    await drainArt();
    const contender = MockWebSocket.last!;
    expect(contender).not.toBe(ws);
    contender.send.mockImplementation((raw: string) => {
      const frame: { type: string } = JSON.parse(raw);
      if (frame.type === "CreateDraftWithSettings") throw new Error("Contender setup failed");
    });
    contender.dispatchSynthetic("message", CODEC_SERVER_HELLO);
    await drainArt();
    expect(await initialized()).toMatchObject({ code: "WS_CLOSED", message: "Failed to send setup frame" });
    // The incumbent stays current with its recovery gate intact: the failed
    // candidate's policy is consumed without adopting it.
    expect(gateOpen()).toBe(false);
    await expect(adapter.submitAction({ type: "PassPriority" } as GameAction, 0)).rejects
      .toMatchObject({ code: "ACTION_NOT_SENT" });
    // The incumbent's own recovery Full is still the accepted bootstrap.
    session.decode.mockImplementation(async (frame: Uint8Array) => decodeEnvelope(frame));
    ws.dispatchSynthetic("message", draftFrame("Full", {
      type: "StateUpdate",
      data: { state: matchState("recovered-11"), events: [], full_key: FULL_KEY, state_revision: 11 },
    }));
    await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
      type: "gameStateUpdated", state: expect.objectContaining({ label: "recovered-11" }),
    })));
    expect(gateOpen()).toBe(true);
    adapter.dispose();
  });

  it("keeps the incumbent usable when the candidate's setup write fails asynchronously", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    const candidateSession = draftCodecSession(decodeEnvelope);
    provider.mockResolvedValueOnce(candidateSession.session);
    const initialized = trackRejection(adapter.createDraft({
      displayName: "Contender", setCodes: ["TST"], kind: "Premier", public: false,
      tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
    }));
    await drainArt();
    const candidate = MockWebSocket.last!;
    expect(candidate).not.toBe(ws);
    candidate.sendReceipt = vi.fn(async () => {
      throw new Error("async write failed");
    });
    candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
    await drainArt();
    await expect(initialized()).resolves.toMatchObject({
      code: "WS_CLOSED", message: "Failed to send setup frame",
    });
    // Only the receipt failed; the incumbent and its authority are intact.
    expect(ws.close).not.toHaveBeenCalled();
    expect(adapter.currentMatchId).toBe("r1-t0");
    const command = adapter.submitAction({ type: "PassPriority" } as GameAction, 0);
    ws.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate", command_id: lastSubmissionCommandId(ws),
      data: { state: matchState("after-async-write-failure"), events: [{ marker: "async-ok" }], full_key: FULL_KEY },
    }));
    await expect(command).resolves.toMatchObject({ events: [{ marker: "async-ok" }] });
    adapter.dispose();
  });

  it("does not write a superseded candidate's setup after cancellation", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const first = draftCodecSession(decodeEnvelope);
    const second = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    provider.mockResolvedValueOnce(first.session);
    const superseded = trackRejection(adapter.createDraft({
      displayName: "First", setCodes: ["TST"], kind: "Premier", public: false,
      tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
    }));
    await drainArt();
    const candidate = MockWebSocket.last!;
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    candidate.sendReceipt = vi.fn(async (data: string, signal?: AbortSignal) => {
      await gate;
      if (signal?.aborted === true) throw new Error("write was cancelled");
      candidate.send(data);
    });
    candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
    await drainArt();
    // A newer attachment supersedes the candidate while its setup write is held.
    provider.mockResolvedValueOnce(second.session);
    void trackRejection(adapter.createDraft({
      displayName: "Second", setCodes: ["TST"], kind: "Premier", public: false,
      tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
    }));
    await drainArt();
    release();
    await drainArt();
    await expect(superseded()).resolves.toMatchObject({ code: "WS_CLOSED" });
    const setups = candidate.send.mock.calls
      .map(([raw]) => (JSON.parse(String(raw)) as { type?: string }).type)
      .filter((type) => type === "CreateDraftWithSettings");
    expect(setups).toEqual([]);
    expect(ws.close).not.toHaveBeenCalled();
    adapter.dispose();
  });

  it("retires the incumbent when a written ReconnectDraft candidate is superseded", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const first = draftCodecSession(decodeEnvelope);
    const second = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    provider.mockResolvedValueOnce(first.session);
    const superseded = trackRejection(adapter.reconnectDraft());
    await drainArt();
    const candidate = MockWebSocket.last!;
    expect(candidate).not.toBe(ws);
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    // The transport does not honor the signal: the frame still goes out.
    candidate.sendReceipt = vi.fn(async (data: string) => {
      await gate;
      candidate.send(data);
    });
    candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
    await drainArt();
    provider.mockResolvedValueOnce(second.session);
    void trackRejection(adapter.reconnectDraft());
    await drainArt();
    // Before the write the incumbent is untouched.
    expect(ws.close).not.toHaveBeenCalled();
    release();
    await drainArt();
    expect(candidate.send).toHaveBeenCalledWith(expect.stringContaining('"type":"ReconnectDraft"'));
    await expect(superseded()).resolves.toMatchObject({ code: "WS_CLOSED" });
    // The seat's sender moved to the written candidate: the incumbent is no
    // longer the connection and is released with the candidate.
    expect(ws.close).toHaveBeenCalledOnce();
    expect(candidate.close).toHaveBeenCalled();
    await expect(adapter.submitAction({ type: "PassPriority" } as GameAction, 0)).rejects
      .toMatchObject({ message: "WebSocket not connected" });
    adapter.dispose();
  });

  it("retires the incumbent and marks Stop unsent when a written ReconnectDraft candidate closes before adoption", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const candidateSession = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    provider.mockResolvedValueOnce(candidateSession.session);
    const reconnecting = trackRejection(adapter.reconnectDraft());
    await drainArt();
    const candidate = MockWebSocket.last!;
    expect(candidate).not.toBe(ws);
    candidate.sendReceipt = vi.fn(async (data: string) => {
      candidate.send(data);
      candidate.readyState = 3;
      candidate.dispatchSynthetic("close");
    });
    candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
    await drainArt();
    expect(candidate.send).toHaveBeenCalledWith(expect.stringContaining('"type":"ReconnectDraft"'));
    await expect(reconnecting()).resolves.toMatchObject({ code: "WS_CLOSED" });
    expect(ws.close).toHaveBeenCalledOnce();
    await expect(adapter.submitAction({ type: "CancelAutoPass" }, 0)).rejects
      .toMatchObject({ code: AdapterErrorCode.ACTION_NOT_SENT, message: "WebSocket not connected" });
    adapter.dispose();
  });

  it("keeps the incumbent when a written Create candidate is superseded", async () => {
    // Create attaches a different seat: the incumbent's seat is not replaced.
    const session = draftCodecSession(decodeEnvelope);
    const first = draftCodecSession(decodeEnvelope);
    const second = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    provider.mockResolvedValueOnce(first.session);
    const superseded = trackRejection(adapter.createDraft({
      displayName: "First", setCodes: ["TST"], kind: "Premier", public: false,
      tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
    }));
    await drainArt();
    const candidate = MockWebSocket.last!;
    let release!: () => void;
    const gate = new Promise<void>((resolve) => { release = resolve; });
    candidate.sendReceipt = vi.fn(async (data: string) => {
      await gate;
      candidate.send(data);
    });
    candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
    await drainArt();
    provider.mockResolvedValueOnce(second.session);
    void trackRejection(adapter.createDraft({
      displayName: "Second", setCodes: ["TST"], kind: "Premier", public: false,
      tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
    }));
    await drainArt();
    release();
    await drainArt();
    await expect(superseded()).resolves.toMatchObject({ code: "WS_CLOSED" });
    expect(ws.close).not.toHaveBeenCalled();
    adapter.dispose();
  });

  describe("the interval between a sent ReconnectDraft and its bootstrap", () => {
    /** Timer-free observation: these tests run under fake timers. */
    function watch(promise: Promise<unknown>) {
      let current: unknown = "never settled";
      void promise.then((result) => { current = { resolvedWith: result }; }, (error: unknown) => { current = error; });
      return { value: () => current };
    }

    /**
     * Incumbent A is in a match with one pending command (unless `withCommand`
     * is false); candidate B has sent ReconnectDraft.
     */
    async function sentCandidate({ withCommand = true } = {}) {
      const session = draftCodecSession(decodeEnvelope);
      const candidateSession = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);
      // Without a command, `command` watches nothing the adapter owns.
      const command = watch(withCommand
        ? adapter.submitAction({ type: "PassPriority" } as GameAction, 0)
        : new Promise<never>(() => undefined));
      provider.mockResolvedValueOnce(candidateSession.session);
      const reconnecting = watch(adapter.reconnectDraft());
      await drainArt();
      const candidate = MockWebSocket.last!;
      expect(candidate).not.toBe(ws);
      candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
      await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"ReconnectDraft"'),
      ));
      candidate.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
      return { adapter, ws, candidate, command, reconnecting, provider };
    }

    it("keeps the incumbent until the candidate's bootstrap, then adopts it", async () => {
      vi.useFakeTimers();
      const { adapter, ws, candidate, command, reconnecting } = await sentCandidate();
      try {
        // Synthetic: for a seat in a match this server answers a reattach with
        // DraftMatchStart, GameStarted and then the reattach's own result; the
        // result alone is the pre-match answer.
        // A slow but valid bootstrap: twice the 5 s handshake bound, inside this one.
        expect(SETUP_CONFIRMATION_TIMEOUT_MS).toBeGreaterThan(10_000);
        await vi.advanceTimersByTimeAsync(10_000);
        expect(ws.close).not.toHaveBeenCalled();
        expect(candidate.close).not.toHaveBeenCalled();
        expect(reconnecting.value()).toBe("never settled");
        answerReconnected(candidate, createMockDraftView());
        await vi.waitFor(() => expect(reconnecting.value()).toEqual({ resolvedWith: undefined }));
        // The incumbent still owns its pending command's reply, so it is kept
        // as a retired socket rather than closed (the adoption contract).
        expect(ws.close).not.toHaveBeenCalled();
        expect(candidate.close).not.toHaveBeenCalled();
        void command;
        // The settled interval leaves no timer that could retire the adopted socket.
        await vi.advanceTimersByTimeAsync(10_000);
        expect(candidate.close).not.toHaveBeenCalled();
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("keeps a terminal codec failure after the written ReconnectDraft for the next reattach, which is snapshot-only", async () => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);
      provider.mockResolvedValueOnce(draftCodecSession(decodeEnvelope).session);
      const reconnecting = watch(adapter.reconnectDraft());
      await drainArt();
      const candidate = MockWebSocket.last!;
      try {
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(
          expect.stringContaining('"type":"ReconnectDraft"'),
        ));
        // Reach guard: the codec was offered and the setup is on the wire.
        expect(offeredCodec(candidate)).toBe(true);
        expect(policyOf(adapter)).toEqual({ kind: "negotiate" });
        // Synthetic (adapter contract; this server cannot produce it: it sends a
        // confirmation only when it selected StateCodecV1 and echoes that
        // selection, phase-server socket_decode.rs:264-275): a confirmation that
        // contradicts the offer after the write, a terminal confirmationFailure
        // before adoption.
        candidate.dispatchSynthetic("message", JSON.stringify({
          type: "ServerHello", data: { server_version: "0.0.0-test", selected_state_codec: null },
        }));
        await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({ code: "WS_CLOSED" }));
        // The failure belongs to this adapter's draft episode.
        expect(policyOf(adapter)).toEqual({ kind: "snapshotOnly", reason: "confirmationFailure" });

        // The next reattach through the public API is snapshot-only.
        const next = watch(adapter.reconnectDraft());
        await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(candidate));
        const replacement = MockWebSocket.last!;
        replacement.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(replacement.send).toHaveBeenCalledWith(
          expect.stringContaining('"type":"ReconnectDraft"'),
        ));
        expect(offeredCodec(replacement)).toBe(false);
        expect(provider).toHaveBeenCalledTimes(2);
        answerReconnected(replacement, createMockDraftView());
        await vi.waitFor(() => expect(next.value()).toEqual({ resolvedWith: undefined }));
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it.each(["none", "actionPendingChanged"] as const)(
      "keeps the candidate's terminal codec failure for the reattach a %s listener starts",
      async (trigger) => {
        vi.useFakeTimers();
        const session = draftCodecSession(decodeEnvelope);
        const { adapter, ws, provider } = await startCodecDraft(session.session);
        const events: unknown[] = [];
        adapter.onEvent((event) => events.push(event));
        await enterCodecMatch(ws, events);
        const command = watch(adapter.submitAction({ type: "PassPriority" } as GameAction, 0));
        provider.mockResolvedValueOnce(draftCodecSession(decodeEnvelope).session);
        const reconnecting = watch(adapter.reconnectDraft());
        await drainArt();
        const candidate = MockWebSocket.last!;
        let successor: Promise<unknown> | null = null;
        adapter.onEvent((event) => {
          if (event.type !== trigger || successor !== null) return;
          successor = adapter.reconnectDraft().catch((error: unknown) => error);
        });
        try {
          candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
          await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(
            expect.stringContaining('"type":"ReconnectDraft"'),
          ));
          expect(offeredCodec(candidate)).toBe(true);
          // Synthetic (adapter contract; this server cannot produce it, see
          // above): a confirmation that contradicts the offer, after the write.
          candidate.dispatchSynthetic("message", JSON.stringify({
            type: "ServerHello", data: { server_version: "0.0.0-test", selected_state_codec: null },
          }));
          await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({ code: "WS_CLOSED" }));
          await vi.waitFor(() => expect(command.value()).toMatchObject({ code: "WS_CLOSED" }));
          if (trigger !== "none") expect(successor).not.toBeNull();
          expect(policyOf(adapter)).toEqual({ kind: "snapshotOnly", reason: "confirmationFailure" });
          // Whoever starts it, the next reattach does not offer the codec: a
          // successor started inside the settlement selects its lease after
          // `abandonCandidate` has moved the policy (`selectLease`).
          if (successor === null) void adapter.reconnectDraft().catch(() => undefined);
          await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(candidate));
          const next = MockWebSocket.last!;
          next.dispatchSynthetic("message", CODEC_SERVER_HELLO);
          await vi.waitFor(() => expect(next.send).toHaveBeenCalledWith(
            expect.stringContaining('"type":"ReconnectDraft"'),
          ));
          expect(offeredCodec(next)).toBe(false);
        } finally {
          adapter.dispose();
          vi.useRealTimers();
        }
      },
    );

    it("lets the decoder's own verdict on the reattach outlive the bound; the next reattach is snapshot-only", async () => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      // Synthetic order: on a reattach this server sends DraftMatchStart, a
      // plain frame that settles the interval, before any Full (phase-server
      // main.rs:2812-2818), so a Full decoded inside the interval does not
      // happen with it. This exercises the shared owner's deferral through the
      // draft adapter. The candidate's decode RPC hangs and fails at its own
      // deadline, counted from its call, as the worker and fallback decoders do.
      const hanging = draftCodecSession(decodeEnvelope);
      hanging.decode.mockImplementationOnce(() => new Promise((_, reject) => {
        setTimeout(() => reject(new Error("decode RPC timed out")), STATE_CODEC_DECODE_TIMEOUT_MS);
      }));
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);
      provider.mockResolvedValueOnce(hanging.session);
      const reconnecting = watch(adapter.reconnectDraft());
      await drainArt();
      const candidate = MockWebSocket.last!;
      try {
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(
          expect.stringContaining('"type":"ReconnectDraft"'),
        ));
        candidate.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
        expect(offeredCodec(candidate)).toBe(true);
        await vi.advanceTimersByTimeAsync(50_000);
        candidate.dispatchSynthetic("message", draftFrame("Full", {
          type: "GameStarted",
          data: { state: matchState("reattach-start"), your_player: 0, full_key: FULL_KEY },
        }));
        // Past the bound: it defers to the decode instead of pre-empting it.
        await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS - 50_000 + 1000);
        expect(candidate.close).not.toHaveBeenCalled();
        expect(reconnecting.value()).toBe("never settled");
        await vi.advanceTimersByTimeAsync(50_000);
        await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({ code: "WS_CLOSED" }));
        expect(policyOf(adapter)).toEqual({ kind: "snapshotOnly", reason: "decodeFailure" });
        const next = watch(adapter.reconnectDraft());
        await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(candidate));
        const replacement = MockWebSocket.last!;
        replacement.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(replacement.send).toHaveBeenCalledWith(
          expect.stringContaining('"type":"ReconnectDraft"'),
        ));
        expect(offeredCodec(replacement)).toBe(false);
        answerReconnected(replacement, createMockDraftView());
        await vi.waitFor(() => expect(next.value()).toEqual({ resolvedWith: undefined }));
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("rejects the reattach and retires both sockets when its decode never settles on a candidate that stays open", async () => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      // Synthetic order (see the test above): a Full decoded inside the
      // interval. The injected session's decode never answers and the peer
      // never closes.
      const hanging = draftCodecSession(decodeEnvelope);
      hanging.decode.mockImplementationOnce(() => new Promise(() => undefined));
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);
      provider.mockResolvedValueOnce(hanging.session);
      const reconnecting = watch(adapter.reconnectDraft());
      await drainArt();
      const candidate = MockWebSocket.last!;
      try {
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(
          expect.stringContaining('"type":"ReconnectDraft"'),
        ));
        candidate.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
        await vi.advanceTimersByTimeAsync(50_000);
        candidate.dispatchSynthetic("message", draftFrame("Full", {
          type: "GameStarted",
          data: { state: matchState("reattach-start"), your_player: 0, full_key: FULL_KEY },
        }));
        await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS - 50_000 + 1000);
        expect(candidate.close).not.toHaveBeenCalled();
        expect(reconnecting.value()).toBe("never settled");
        // The deferral is bounded without the decode.
        await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS);
        await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({ code: "WS_CLOSED" }));
        expect(candidate.close).toHaveBeenCalled();
        expect(ws.close).toHaveBeenCalledOnce();
        expect(hanging.close).toHaveBeenCalled();
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("refuses the incumbent's new seat-bound requests unsent while the reattach is unconfirmed", async () => {
      vi.useFakeTimers();
      const { adapter, ws, candidate, reconnecting } = await sentCandidate();
      try {
        // The answer below is the reattach's result alone, synthetic for a seat
        // in a match (see the previous test); the gate is what this test pins.
        const sentBefore = ws.send.mock.calls.length;
        const notSent = {
          code: "ACTION_NOT_SENT",
          message: "The connection is being re-established; this action was not sent.",
        };
        await expect(adapter.submitAction({ type: "PassPriority" } as GameAction, 0)).rejects.toMatchObject(notSent);
        await expect(adapter.submitPick(["not-yet-picked"])).rejects.toMatchObject(notSent);
        await expect(adapter.submitSharedStackDecision(0, "Take")).rejects.toMatchObject(notSent);
        await expect(adapter.submitDeck([], [])).rejects.toMatchObject(notSent);
        expect(ws.send.mock.calls.slice(sentBefore)).toEqual([]);
        // After the server answers, the adopted candidate takes requests again.
        answerReconnected(candidate, createMockDraftView());
        await vi.waitFor(() => expect(reconnecting.value()).toEqual({ resolvedWith: undefined }));
        const afterAdoption = adapter.submitPick(["picked-after-adoption"]).catch((error: unknown) => error);
        await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(
          expect.stringContaining('"type":"DraftAction"'),
        ));
        void afterAdoption;
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("concedes nothing while the reattach is unconfirmed, and on the adopted socket once it accepts the match", async () => {
      vi.useFakeTimers();
      const { adapter, ws, candidate, reconnecting } = await sentCandidate({ withCommand: false });
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      const conceded = (socket: MockWebSocket) => writtenFrames(socket).filter((frame) => frame.type === "ConcedeMatch");
      try {
        adapter.sendMatchConcede();
        expect(conceded(ws)).toEqual([]);
        expect(conceded(candidate)).toEqual([]);

        // Positive control: once adopted, the candidate's own GameStarted lets it concede.
        answerReconnected(candidate, createMockDraftView());
        await vi.waitFor(() => expect(reconnecting.value()).toEqual({ resolvedWith: undefined }));
        candidate.dispatchSynthetic("message", draftFrame("Full", {
          type: "GameStarted",
          data: { state: matchState("adopted-start"), your_player: 0, full_key: FULL_KEY },
        }));
        await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
          type: "gameStateUpdated", state: expect.objectContaining({ label: "adopted-start" }),
        })));
        adapter.sendMatchConcede();
        expect(conceded(candidate)).toHaveLength(1);
        expect(conceded(ws)).toEqual([]);
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("refuses unsent a deck whose preparation finishes after the ReconnectDraft was written", async () => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);
      usePreferencesStore.setState({ artChain: [{ type: "newest" }], artOverrides: {} });
      const metadata = heldArt<PrintingEntry[]>();
      artIO.catalog.mockReturnValue(metadata.promise);
      try {
        // The deck is still preparing (its printings metadata is held) when
        // the reattach writes its setup.
        const deck = watch(adapter.submitDeck(["Plains"], []));
        await drainArt();
        provider.mockResolvedValueOnce(draftCodecSession(decodeEnvelope).session);
        const reconnecting = watch(adapter.reconnectDraft());
        await drainArt();
        const candidate = MockWebSocket.last!;
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(
          expect.stringContaining('"type":"ReconnectDraft"'),
        ));
        metadata.resolve([ART_A]);
        await drainArt();
        await vi.waitFor(() => expect(deck.value()).toMatchObject({
          code: "ACTION_NOT_SENT",
          message: "The connection is being re-established; this action was not sent.",
        }));
        expect(ws.send.mock.calls.filter(([frame]) => String(frame).includes('"type":"DraftAction"'))).toEqual([]);
        void reconnecting;
      } finally {
        usePreferencesStore.setState({ artChain: [], artOverrides: {} });
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("leaves a match transition seen on the incumbent to the candidate's own reattach", async () => {
      vi.useFakeTimers();
      const { adapter, ws, candidate, reconnecting } = await sentCandidate();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      const roundTwo = {
        match_id: "r2-t0", round: 2, game_code: "GAME02", full_key: { game_code: "GAME02", generation: 1 },
        player_token: "match-draft-token", your_player: 0, opponent_name: "Bob", opponent_player: 1,
      };
      try {
        const incumbentSends = ws.send.mock.calls.length;
        const candidateSends = candidate.send.mock.calls.length;
        // The server paired the next round before it installed the candidate:
        // the pairing reaches the incumbent inside the interval.
        receive(ws, "DraftMatchStart", roundTwo);
        await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({ type: "matchStarting", matchId: "r2-t0" })));
        // Neither socket repeats ReconnectDraft: the incumbent's would meet the
        // seat-authority refusal, and the candidate's is already written.
        expect(ws.send.mock.calls.slice(incumbentSends)).toEqual([]);
        expect(candidate.send.mock.calls.slice(candidateSends)).toEqual([]);
        // The server answers the candidate's reattach with the current match,
        // its GameStarted and then the reattach's own result, in that order.
        receive(candidate, "DraftMatchStart", roundTwo);
        candidate.dispatchSynthetic("message", draftFrame("Full", {
          type: "GameStarted",
          data: { state: matchState("round-two-start"), your_player: 0, full_key: roundTwo.full_key },
        }));
        answerReconnected(candidate, createMockDraftView({ status: "MatchInProgress" }));
        await vi.waitFor(() => expect(reconnecting.value()).toEqual({ resolvedWith: undefined }));
        expect(adapter.currentMatchId).toBe("r2-t0");
        // The new match runs on the candidate: its next command goes out there.
        const command = adapter.submitAction({ type: "PassPriority" } as GameAction, 0).catch((error: unknown) => error);
        await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(expect.stringContaining('"type":"Action"')));
        void command;
        expect(events).not.toContainEqual(expect.objectContaining({ type: "draftActionRejected" }));
        expect(candidate.close).not.toHaveBeenCalled();
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("sends a match transition the incumbent deferred when the reattach's setup is not written", async () => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);
      provider.mockResolvedValueOnce(draftCodecSession(decodeEnvelope).session);
      const reconnecting = watch(adapter.reconnectDraft());
      await drainArt();
      const candidate = MockWebSocket.last!;
      let failWrite!: (error: Error) => void;
      candidate.sendReceipt = vi.fn(() => new Promise<void>((_, reject) => { failWrite = reject; }));
      try {
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.sendReceipt).toHaveBeenCalledOnce());
        // The next round's pairing reaches the incumbent while the setup's
        // receipt is still pending: the transition is left to the reattach.
        const incumbentSends = ws.send.mock.calls.length;
        receive(ws, "DraftMatchStart", {
          match_id: "r2-t0", round: 2, game_code: "GAME02", full_key: { game_code: "GAME02", generation: 1 },
          player_token: "match-draft-token", your_player: 0, opponent_name: "Bob", opponent_player: 1,
        });
        await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({ type: "matchStarting", matchId: "r2-t0" })));
        expect(ws.send.mock.calls.slice(incumbentSends)).toEqual([]);
        // The setup is not written after all: the kept incumbent still owns
        // the seat and attaches the new match itself.
        failWrite(new Error("async write failed"));
        await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({
          code: "WS_CLOSED", message: "Failed to send setup frame",
        }));
        expect(ws.close).not.toHaveBeenCalled();
        expect(ws.send.mock.calls.slice(incumbentSends).map(([frame]) => JSON.parse(String(frame)).type))
          .toEqual(["ReconnectDraft"]);
        // It is its own command: a fresh id, not the unwritten reattach's.
        expect(sentRequestId(ws, "ReconnectDraft")).toBeGreaterThan(sentRequestId(candidate, "ReconnectDraft"));
        expect(adapter.currentMatchId).toBe("r2-t0");
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("retires the candidate and releases the gate at once when a create supersedes a reattach whose receipt is pending", async () => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);
      provider.mockResolvedValueOnce(draftCodecSession(decodeEnvelope).session);
      const reconnecting = watch(adapter.reconnectDraft());
      await drainArt();
      const candidate = MockWebSocket.last!;
      // The write receipt never settles: its fate is unknown.
      candidate.sendReceipt = vi.fn(() => new Promise<void>(() => undefined));
      try {
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.sendReceipt).toHaveBeenCalledOnce());
        provider.mockResolvedValueOnce(draftCodecSession(decodeEnvelope).session);
        void adapter.createDraft({
          displayName: "Contender", setCodes: ["TST"], kind: "Premier", public: false,
          tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
        }).catch(() => undefined);
        await drainArt();
        // The superseded reattach does not wait out the bound: its candidate is
        // closed and the interval's gate is released in the same turn.
        await expect(reconnecting.value()).toMatchObject({ code: "WS_CLOSED" });
        expect(candidate.close).toHaveBeenCalled();
        expect(() => (adapter as unknown as { assertNoReattachInterval(): void }).assertNoReattachInterval())
          .not.toThrow();
        // The incumbent's fate still depends on the unknown receipt: untouched
        // until the bound says otherwise.
        expect(ws.close).not.toHaveBeenCalled();
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it.each(["reject", "resolve", "bound"] as const)(
      "decides the incumbent by the receipt's fate when a create aborts a pending reattach receipt (%s)",
      async (fate) => {
        vi.useFakeTimers();
        const session = draftCodecSession(decodeEnvelope);
        const { adapter, ws, provider } = await startCodecDraft(session.session);
        const events: unknown[] = [];
        adapter.onEvent((event) => events.push(event));
        await enterCodecMatch(ws, events);
        provider.mockResolvedValueOnce(draftCodecSession(decodeEnvelope).session);
        void watch(adapter.reconnectDraft());
        await drainArt();
        const candidate = MockWebSocket.last!;
        let settle!: { resolve: () => void; reject: (error: Error) => void };
        candidate.sendReceipt = vi.fn(() => new Promise<void>((resolve, reject) => { settle = { resolve, reject }; }));
        try {
          candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
          await vi.waitFor(() => expect(candidate.sendReceipt).toHaveBeenCalledOnce());
          provider.mockResolvedValueOnce(draftCodecSession(decodeEnvelope).session);
          void adapter.createDraft({
            displayName: "Contender", setCodes: ["TST"], kind: "Premier", public: false,
            tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
          }).catch(() => undefined);
          await drainArt();
          expect(candidate.close).toHaveBeenCalled();
          expect(ws.close).not.toHaveBeenCalled();
          if (fate === "reject") {
            // The frame was not written: the incumbent still owns the seat.
            settle.reject(new Error("write failed"));
            await vi.advanceTimersByTimeAsync(0);
            await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS + 1000);
            expect(ws.close).not.toHaveBeenCalled();
          } else if (fate === "resolve") {
            // The frame was written: the incumbent is deaf and is retired.
            settle.resolve();
            await drainArt();
            await vi.waitFor(() => expect(ws.close).toHaveBeenCalledOnce());
          } else {
            // The receipt never settles: at the bound the frame counts as
            // written and the incumbent is retired.
            await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS - 1000);
            expect(ws.close).not.toHaveBeenCalled();
            await vi.advanceTimersByTimeAsync(1000);
            await vi.waitFor(() => expect(ws.close).toHaveBeenCalledOnce());
          }
        } finally {
          adapter.dispose();
          vi.useRealTimers();
        }
      },
    );

    it("retires a superseded create's candidate and its lease at once while its setup receipt is held", async () => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, provider } = await startCodecDraft(session.session);
      const settings: Parameters<typeof adapter.createDraft>[0] = {
        displayName: "Contender", setCodes: ["TST"], kind: "Premier", public: false,
        tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
      };
      const first = draftCodecSession(decodeEnvelope);
      provider.mockResolvedValueOnce(first.session);
      void adapter.createDraft(settings).catch(() => undefined);
      await drainArt();
      const candidate = MockWebSocket.last!;
      // The encoder holds the receipt: the frame's fate is unknown.
      candidate.sendReceipt = vi.fn(() => new Promise<void>(() => undefined));
      try {
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.sendReceipt).toHaveBeenCalledOnce());
        provider.mockResolvedValueOnce(draftCodecSession(decodeEnvelope).session);
        void adapter.createDraft(settings).catch(() => undefined);
        await drainArt();
        // Before the encoder answers: the superseded candidate is closed and its
        // lease is released exactly once.
        expect(candidate.close).toHaveBeenCalled();
        expect(first.close).toHaveBeenCalledOnce();
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("keeps a created draft's attachment when a waitingForPlayers listener throws on a frame buffered during its held setup write", async () => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      const { adapter } = await startCodecDraft(session.session);
      let armed = true;
      adapter.onEvent((event) => {
        if (event.type !== "waitingForPlayers" || !armed) return;
        armed = false;
        throw new Error("waitingForPlayers listener failed");
      });
      const onError = (event: ErrorEvent) => { event.preventDefault(); };
      window.addEventListener("error", onError);
      const created = watch(adapter.createDraft({
        displayName: "Contender", setCodes: ["TST"], kind: "Premier", public: false,
        tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
      }));
      await drainArt();
      const candidate = MockWebSocket.last!;
      let release: () => void = () => undefined;
      candidate.sendReceipt = vi.fn(() => new Promise<void>((resolve) => { release = resolve; }));
      try {
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.sendReceipt).toHaveBeenCalledOnce());
        // The server's answer arrives while the write receipt is still held.
        answerCreated(candidate, {
          draft_code: "DRAFT1", player_token: "draft-token", seat_index: 0,
        });
        release();
        await vi.waitFor(() => expect(armed).toBe(false));
        // The create succeeded, so the socket it succeeded on stays.
        await vi.waitFor(() => expect(created.value()).not.toBe("never settled"));
        expect(created.value()).not.toMatchObject({ code: expect.anything() });
        await vi.advanceTimersByTimeAsync(0);
        expect(candidate.close).not.toHaveBeenCalled();
      } finally {
        window.removeEventListener("error", onError);
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it.each([
      ["frame count", 65, 1024],
      ["expanded text", 17, 1024 * 1024],
    ] as const)(
      "cuts off a reattach candidate whose unsettled frames exceed the buffer's %s",
      async (_budget, frames, size) => {
        vi.useFakeTimers();
        const { adapter, ws, candidate, reconnecting } = await sentCandidate();
        try {
          const padding = "x".repeat(size);
          for (let index = 0; index < frames; index++) {
            candidate.dispatchSynthetic("message", JSON.stringify({
              type: "Pong", data: { timestamp: index, padding },
            }));
            await vi.advanceTimersByTimeAsync(0);
          }
          await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({ code: "WS_CLOSED" }));
          expect(ws.close).toHaveBeenCalledOnce();
          expect(candidate.close).toHaveBeenCalled();
        } finally {
          adapter.dispose();
          vi.useRealTimers();
        }
      },
    );

    it("leaves a join that supersedes the reattach to its own attachment when the incumbent is retired", async () => {
      vi.useFakeTimers();
      const { adapter, ws, candidate, command, reconnecting } = await sentCandidate();
      try {
        // The reattach is written and unconfirmed when a join supersedes it.
        const join = watch(adapter.joinDraft("ABCD12", "Joiner"));
        await drainArt();
        await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({ code: "WS_CLOSED" }));
        // The superseded reattach retired the incumbent and its own work...
        await vi.waitFor(() => expect(ws.close).toHaveBeenCalled());
        await vi.waitFor(() => expect(command.value()).toMatchObject({ code: "WS_CLOSED" }));
        expect(candidate.close).toHaveBeenCalled();
        // ...but not the join's claim: it is still pending, and its own
        // attachment dials and sends JoinDraftWithPassword.
        expect(join.value()).toBe("never settled");
        const joinSocket = MockWebSocket.last!;
        expect(joinSocket).not.toBe(candidate);
        joinSocket.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(joinSocket.send).toHaveBeenCalledWith(
          expect.stringContaining('"type":"JoinDraftWithPassword"'),
        ));
        expect(join.value()).toBe("never settled");
        answerJoined(joinSocket, createMockDraftView(), {
          draft_code: "ABCD12", player_token: "join-token", seat_index: 1,
        });
        await vi.waitFor(() => expect(join.value()).toMatchObject({ resolvedWith: expect.anything() }));
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("parses a large reattach bootstrap once, through adoption", async () => {
      vi.useFakeTimers();
      const { adapter, candidate, reconnecting } = await sentCandidate();
      // Synthetic padding: a view larger than 8 Mi UTF-16 code units.
      const view = { ...createMockDraftView({ pick_number: 2 }), padding: "x".repeat(8_388_608) };
      const bootstrap = JSON.stringify({
        type: "DraftCommandAccepted",
        data: { request_id: sentRequestId(candidate, "ReconnectDraft"), result: { type: "Reconnected", data: { view } } },
      });
      expect(bootstrap.length).toBeGreaterThan(8_388_608);
      // The confirmation drains first, as frames arriving in separate tasks
      // do: a frame this large is admitted only as the transport's sole message.
      await vi.advanceTimersByTimeAsync(0);
      const parse = vi.spyOn(JSON, "parse");
      try {
        candidate.dispatchSynthetic("message", bootstrap);
        await vi.waitFor(() => expect(reconnecting.value()).toEqual({ resolvedWith: undefined }));
        // The interval parses the view once to settle on it, and the adopted
        // socket dispatches that envelope instead of parsing again.
        expect(parse.mock.calls.filter(([text]) => text === bootstrap)).toHaveLength(1);
      } finally {
        parse.mockRestore();
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("adopts on the reattach's own refusal: closes the incumbent, rejects the reattach with the reason and nothing retries", async () => {
      vi.useFakeTimers();
      const { adapter, ws, candidate, reconnecting } = await sentCandidate({ withCommand: false });
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        // The mode gate's correlated refusal of a ReconnectDraft: the result
        // does not say whether the seat was installed, so it adopts.
        answerRejected(candidate, "ReconnectDraft", "Server is in lobby-only mode — this message is not supported");
        await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({
          code: "ACTION_REJECTED", message: "Server is in lobby-only mode — this message is not supported",
        }));
        expect(events).toContainEqual({
          type: "draftActionRejected", reason: "Server is in lobby-only mode — this message is not supported",
        });
        // Adopted: the incumbent, which owns nothing, is closed; the candidate is not.
        await vi.waitFor(() => expect(ws.close).toHaveBeenCalledOnce());
        expect(candidate.close).not.toHaveBeenCalled();
        // Nothing redials on its own.
        const dialed = MockWebSocket.last;
        await vi.advanceTimersByTimeAsync(130_000);
        expect(MockWebSocket.last).toBe(dialed);
        expect(candidate.close).not.toHaveBeenCalled();
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("does not adopt on an Error: retires both sockets, surfaces the reason and nothing retries", async () => {
      vi.useFakeTimers();
      const { adapter, ws, candidate, command, reconnecting } = await sentCandidate();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        // The answer to a frame the server could not decode, which carries no id.
        receive(candidate, "Error", { message: "Invalid message: missing field `request_id`" });
        await vi.waitFor(() => expect(ws.close).toHaveBeenCalledOnce());
        await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({
          code: "WS_ERROR", message: "Invalid message: missing field `request_id`",
        }));
        // The same event the Error handler emits on an adopted socket.
        expect(events).toContainEqual({ type: "error", message: "Invalid message: missing field `request_id`" });
        await vi.waitFor(() => expect(command.value()).toMatchObject({ code: "WS_CLOSED" }));
        expect(candidate.close).toHaveBeenCalled();
        await expect(adapter.submitAction({ type: "PassPriority" } as GameAction, 0)).rejects
          .toMatchObject({ message: "WebSocket not connected" });
        // Nothing retries on its own.
        const dialed = MockWebSocket.last;
        await vi.advanceTimersByTimeAsync(130_000);
        expect(MockWebSocket.last).toBe(dialed);
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("adopts on its own refusal and lands a later DraftStateUpdate", async () => {
      vi.useFakeTimers();
      const { adapter, candidate, reconnecting } = await sentCandidate();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        // A reattach refused before the seat was installed: the save of the
        // seat's grant failed, and the server answers that on the reattach.
        const reason = "failed to save draft result: database or disk is full";
        answerRejected(candidate, "ReconnectDraft", reason);
        // The refusal adopts the candidate and is dispatched there: it rejects
        // the reattach at once.
        await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({
          code: "ACTION_REJECTED", message: reason,
        }));
        expect(events).toContainEqual({ type: "draftActionRejected", reason });
        // Synthetic: a refused reattach installs no sender, so the server
        // routes this candidate no fan-out; this one shows that a later
        // fan-out to an adopted candidate lands.
        const view = createMockDraftView({ pick_number: 3 });
        receive(candidate, "DraftStateUpdate", { view });
        await vi.waitFor(() => expect(events).toContainEqual({ type: "draftViewUpdated", view }));
        await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS + 1000);
        expect(candidate.close).not.toHaveBeenCalled();
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it.each([
      // A refusal before the seat is installed.
      ["Invalid player token"],
      // A refusal before the seat is installed, at the save of a held result
      // the reattach saves before it grants the seat.
      ["failed to save draft result: database is locked"],
    ] as const)("keeps the candidate its own refusal (%s) answered", async (reason) => {
      vi.useFakeTimers();
      const { adapter, candidate, reconnecting } = await sentCandidate();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        answerRejected(candidate, "ReconnectDraft", reason);
        // Rejected at once, not at the bound.
        await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({ code: "ACTION_REJECTED", message: reason }));
        expect(events).toContainEqual({ type: "draftActionRejected", reason });
        // No bound retires the candidate its refusal adopted, and nothing
        // redials.
        const dialed = MockWebSocket.last;
        await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS + 130_000);
        expect(candidate.close).not.toHaveBeenCalled();
        expect(MockWebSocket.last).toBe(dialed);
        // A later broadcast to that seat still lands (synthetic: neither
        // refusal installs this candidate, so the server routes nothing here).
        const view = createMockDraftView({ pick_number: 5 });
        receive(candidate, "DraftStateUpdate", { view });
        await vi.waitFor(() => expect(events).toContainEqual({ type: "draftViewUpdated", view }));
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("does not adopt on a truncated canonical bootstrap: the bound retires both sockets and rejects the reattach", async () => {
      vi.useFakeTimers();
      const { adapter, ws, candidate, command, reconnecting } = await sentCandidate();
      try {
        // Synthetic (this server sends whole frames): canonical prefix of the
        // reattach's own result, body that does not parse.
        candidate.dispatchSynthetic("message",
          `{"type":"DraftCommandAccepted","data":{"request_id":${sentRequestId(candidate, "ReconnectDraft")},"result":`);
        await vi.advanceTimersByTimeAsync(4000);
        expect(ws.close).not.toHaveBeenCalled();
        expect(candidate.close).not.toHaveBeenCalled();
        expect(reconnecting.value()).toBe("never settled");
        await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS);
        await vi.waitFor(() => expect(ws.close).toHaveBeenCalledOnce());
        await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({
          code: "WS_CLOSED", message: "Reconnect was not confirmed in time",
        }));
        await vi.waitFor(() => expect(command.value()).toMatchObject({ code: "WS_CLOSED" }));
        expect(candidate.close).toHaveBeenCalled();
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it.each([
      ["Created", { type: "Created", data: SEAT }],
      ["Applied", { type: "Applied", data: { prompt_id: null, view: createMockDraftView() } }],
    ] as const)(
      "does not adopt on an accepted %s result carrying the reattach's id: the bound retires both sockets and rejects the reattach",
      async (_kind, result) => {
        vi.useFakeTimers();
        const { adapter, ws, candidate, command, reconnecting } = await sentCandidate();
        try {
          // Synthetic: an accepted result of another kind carrying the reattach's own id.
          acceptCommand(candidate, "ReconnectDraft", result as DraftCommandResult);
          await vi.advanceTimersByTimeAsync(4000);
          expect(ws.close).not.toHaveBeenCalled();
          expect(candidate.close).not.toHaveBeenCalled();
          expect(reconnecting.value()).toBe("never settled");
          await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS);
          await vi.waitFor(() => expect(ws.close).toHaveBeenCalledOnce());
          await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({
            code: "WS_CLOSED", message: "Reconnect was not confirmed in time",
          }));
          await vi.waitFor(() => expect(command.value()).toMatchObject({ code: "WS_CLOSED" }));
          expect(candidate.close).toHaveBeenCalled();
        } finally {
          adapter.dispose();
          vi.useRealTimers();
        }
      },
    );

    it.each([
      ["a newer revision", 12, "rev12"],
      ["an older revision", 9, "rev9"],
    ] as const)(
      "applies a retired reply at %s to the revision authority before the replacement's bootstrap",
      async (_label, revision, replyLabel) => {
        vi.useFakeTimers();
        const session = draftCodecSession(decodeEnvelope);
        const candidateSession = draftCodecSession(decodeEnvelope);
        const { adapter, ws, provider } = await startCodecDraft(session.session);
        const events: unknown[] = [];
        adapter.onEvent((event) => events.push(event));
        await enterCodecMatch(ws, events);
        // A has applied revision 10 and owns a pending command.
        ws.dispatchSynthetic("message", draftFrame("Full", {
          type: "StateUpdate",
          data: { state: matchState("rev10"), events: [], state_revision: 10, full_key: FULL_KEY },
        }));
        await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
          type: "gameStateUpdated", state: expect.objectContaining({ label: "rev10" }),
        })));
        const command = watch(adapter.submitAction({ type: "PassPriority" } as GameAction, 0));
        const commandId = lastSubmissionCommandId(ws);
        provider.mockResolvedValueOnce(candidateSession.session);
        const reattach = watch(adapter.reconnectDraft());
        await drainArt();
        const candidate = MockWebSocket.last!;
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(
          expect.stringContaining('"type":"ReconnectDraft"'),
        ));
        candidate.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
        try {
          // B adopts a same-match DraftMatchStart before its GameStarted.
          receive(candidate, "DraftMatchStart", {
            match_id: "r1-t0", round: 1, game_code: FULL_KEY.game_code, full_key: FULL_KEY,
            player_token: "match-draft-token", your_player: 0, opponent_name: "Bob", opponent_player: 1,
          });
          await vi.advanceTimersByTimeAsync(0);
          // A's addressed completion arrives on the retired socket.
          ws.dispatchSynthetic("message", JSON.stringify({
            type: "StateUpdate", command_id: commandId,
            data: {
              state: matchState(replyLabel), events: [], state_revision: revision, full_key: FULL_KEY,
            },
          }));
          await vi.waitFor(() => expect(command.value()).toMatchObject({ resolvedWith: expect.anything() }));
          // The command settled either way; the snapshot is the newer of the
          // applied revision and the reply: a reply older than it is not applied.
          expect((await adapter.getSnapshot()).state).toMatchObject({
            label: revision === 12 ? "rev12" : "rev10",
          });
          // B's same-key GameStarted at revision 11 is checked against it.
          candidate.dispatchSynthetic("message", draftFrame("Full", {
            type: "GameStarted",
            data: { state: matchState("rev11-bootstrap"), state_revision: 11, your_player: 0, full_key: FULL_KEY },
          }));
          await vi.advanceTimersByTimeAsync(0);
          await vi.waitFor(async () => expect(
            (await adapter.getSnapshot()).state,
          ).toMatchObject({ label: revision === 12 ? "rev12" : "rev11-bootstrap" }));
          // Either way B's bootstrap authorized it: the reattach settles on its
          // own result, and B then completes a command of its own.
          answerReconnected(candidate, createMockDraftView({ status: "MatchInProgress" }));
          await vi.waitFor(() => expect(reattach.value()).toMatchObject({ resolvedWith: undefined }));
          const next = watch(adapter.submitAction({ type: "PassPriority" } as GameAction, 0));
          await vi.waitFor(() => expect(submissionTypes(candidate)).toHaveLength(1));
          const nextId = lastSubmissionCommandId(candidate);
          candidate.dispatchSynthetic("message", JSON.stringify({
            type: "StateUpdate", command_id: nextId,
            data: {
              state: matchState("rev13"), events: [], state_revision: 13, full_key: FULL_KEY,
            },
          }));
          await vi.waitFor(() => expect(next.value()).toMatchObject({ resolvedWith: expect.anything() }));
        } finally {
          adapter.dispose();
          vi.useRealTimers();
        }
      },
    );

    it("keeps the adopted candidate when a listener throws while its bootstrap is dispatched", async () => {
      vi.useFakeTimers();
      const { adapter, candidate, reconnecting } = await sentCandidate();
      let armed = true;
      const failure = new Error("draftViewUpdated listener failed");
      adapter.onEvent((event) => {
        if (event.type !== "draftViewUpdated" || !armed) return;
        armed = false;
        throw failure;
      });
      // Reported as an uncaught error, which telemetry records as js_error.
      const reported: unknown[] = [];
      const onError = (event: ErrorEvent) => { reported.push(event.error); event.preventDefault(); };
      window.addEventListener("error", onError);
      try {
        answerReconnected(candidate, createMockDraftView());
        await vi.waitFor(() => expect(reconnecting.value()).toEqual({ resolvedWith: undefined }));
        expect(armed).toBe(false);
        expect(reported).toEqual([failure]);
        expect(candidate.close).not.toHaveBeenCalled();
        const pick = adapter.submitPick(["picked-after-throw"]).catch((error: unknown) => error);
        await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(
          expect.stringContaining('"type":"DraftAction"'),
        ));
        void pick;
      } finally {
        window.removeEventListener("error", onError);
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("completes the reattach with the whole bootstrap applied when a matchStarting subscriber throws on its DraftMatchStart", async () => {
      vi.useFakeTimers();
      const { adapter, candidate, reconnecting } = await sentCandidate();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      let armed = true;
      const failure = new Error("matchStarting subscriber failed");
      adapter.onEvent((event) => {
        if (event.type !== "matchStarting" || !armed) return;
        armed = false;
        throw failure;
      });
      const reported: unknown[] = [];
      const onError = (event: ErrorEvent) => { reported.push(event.error); event.preventDefault(); };
      window.addEventListener("error", onError);
      const roundTwo = {
        match_id: "r2-t0", round: 2, game_code: "GAME02", full_key: { game_code: "GAME02", generation: 1 },
        player_token: "match-draft-token", your_player: 0, opponent_name: "Bob", opponent_player: 1,
      };
      try {
        // The server's order for a reattach into a new match: the match, its
        // GameStarted, then the reattach's own result.
        receive(candidate, "DraftMatchStart", roundTwo);
        candidate.dispatchSynthetic("message", draftFrame("Full", {
          type: "GameStarted",
          data: { state: matchState("round-two-start"), your_player: 0, full_key: roundTwo.full_key },
        }));
        answerReconnected(candidate, createMockDraftView({ status: "MatchInProgress" }));
        await vi.waitFor(() => expect(reconnecting.value()).toEqual({ resolvedWith: undefined }));
        expect(armed).toBe(false);
        expect(reported).toEqual([failure]);
        expect(candidate.close).not.toHaveBeenCalled();
        expect(adapter.currentMatchId).toBe("r2-t0");
        // The rest of the bootstrap was applied: the round-two snapshot is
        // published and the candidate carries on.
        await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
          type: "gameStateUpdated", state: expect.objectContaining({ label: "round-two-start" }),
        })));
        expect((await adapter.getSnapshot()).state).toMatchObject({ label: "round-two-start" });
      } finally {
        window.removeEventListener("error", onError);
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("fails the reattach when the settling frame throws before it settles it", async () => {
      vi.useFakeTimers();
      const { adapter, candidate, reconnecting } = await sentCandidate();
      try {
        // Synthetic: the reattach's own Reconnected result without its data.
        // It confirms the candidate, and handling the frame throws before the
        // reattach is settled.
        receive(candidate, "DraftCommandAccepted", {
          request_id: sentRequestId(candidate, "ReconnectDraft"), result: { type: "Reconnected" },
        });
        // Nothing else would settle the reattach, so it fails and the
        // candidate is retired, as before the drain was isolated.
        await vi.waitFor(() => expect(reconnecting.value()).toBeInstanceOf(Error));
        await vi.waitFor(() => expect(candidate.close).toHaveBeenCalled());
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("keeps a malformed frame ahead of the bootstrap from undoing the adopted reattach", async () => {
      vi.useFakeTimers();
      const { adapter, candidate, reconnecting } = await sentCandidate();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        // Synthetic (this server sends whole frames): a malformed frame first.
        candidate.dispatchSynthetic("message", '{"type":"DraftStateUpdate","data":{"view":');
        answerReconnected(candidate, createMockDraftView());
        await vi.waitFor(() => expect(reconnecting.value()).toEqual({ resolvedWith: undefined }));
        expect(candidate.close).not.toHaveBeenCalled();
        const view = createMockDraftView({ pick_number: 6 });
        receive(candidate, "DraftStateUpdate", { view });
        await vi.waitFor(() => expect(events).toContainEqual({ type: "draftViewUpdated", view }));
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("an unrelated frame neither adopts nor refuses; the positive bootstrap then adopts", async () => {
      vi.useFakeTimers();
      const { adapter, ws, candidate, reconnecting } = await sentCandidate();
      try {
        receive(candidate, "Pong", { timestamp: 1 });
        await vi.advanceTimersByTimeAsync(4000);
        expect(ws.close).not.toHaveBeenCalled();
        expect(reconnecting.value()).toBe("never settled");
        answerReconnected(candidate, createMockDraftView());
        await vi.waitFor(() => expect(reconnecting.value()).toEqual({ resolvedWith: undefined }));
        expect(candidate.close).not.toHaveBeenCalled();
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("adopts on DraftMatchStart, the other positive frame of a reattach", async () => {
      vi.useFakeTimers();
      const { adapter, candidate, reconnecting } = await sentCandidate();
      try {
        receive(candidate, "DraftMatchStart", {
          match_id: "r2-t0", round: 2, game_code: FULL_KEY.game_code, full_key: FULL_KEY,
          player_token: "match-draft-token", your_player: 0, opponent_name: "Bob", opponent_player: 1,
        });
        await vi.advanceTimersByTimeAsync(0);
        expect(candidate.close).not.toHaveBeenCalled();
        // The new match is only published once the candidate is adopted.
        await vi.waitFor(() => expect(adapter.currentMatchId).toBe("r2-t0"));
        void reconnecting;
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it.each(["close", "timeout"] as const)(
      "retires both sockets and settles the incumbent's command and the reattach when the candidate %s before its bootstrap",
      async (ending) => {
        vi.useFakeTimers();
        const { adapter, ws, candidate, command, reconnecting } = await sentCandidate();
        try {
          if (ending === "close") {
            candidate.readyState = 3;
            candidate.dispatchSynthetic("close");
          } else {
            await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS);
          }
          await vi.waitFor(() => expect(ws.close).toHaveBeenCalledOnce());
          await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({ code: "WS_CLOSED" }));
          await vi.waitFor(() => expect(command.value()).toMatchObject({ code: "WS_CLOSED" }));
          if (ending === "timeout") expect(candidate.close).toHaveBeenCalled();
          await expect(adapter.submitAction({ type: "PassPriority" } as GameAction, 0)).rejects
            .toMatchObject({ message: "WebSocket not connected" });
          // The draft adapter has no retry owner and nothing in the product
          // retries a reattach: no second dial is scheduled by anyone.
          const dialed = MockWebSocket.last;
          await vi.advanceTimersByTimeAsync(130_000);
          expect(MockWebSocket.last).toBe(dialed);
        } finally {
          adapter.dispose();
          vi.useRealTimers();
        }
      },
    );

    it("retires both sockets and settles the incumbent's command when the attachment is aborted before the bootstrap", async () => {
      vi.useFakeTimers();
      const { adapter, ws, candidate, command, reconnecting, provider } = await sentCandidate();
      try {
        provider.mockResolvedValueOnce(draftCodecSession(decodeEnvelope).session);
        void watch(adapter.reconnectDraft());
        await drainArt();
        await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({ code: "WS_CLOSED" }));
        await vi.waitFor(() => expect(ws.close).toHaveBeenCalledOnce());
        await vi.waitFor(() => expect(candidate.close).toHaveBeenCalled());
        await vi.waitFor(() => expect(command.value()).toMatchObject({ code: "WS_CLOSED" }));
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("does not leave the reattach waiting on a receipt that stays pending across candidate and incumbent loss", async () => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      const candidateSession = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);
      provider.mockResolvedValueOnce(candidateSession.session);
      const reconnecting = watch(adapter.reconnectDraft());
      await drainArt();
      const candidate = MockWebSocket.last!;
      try {
        candidate.sendReceipt = vi.fn(() => new Promise<void>(() => undefined));
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.sendReceipt).toHaveBeenCalledOnce());
        // The incumbent is lost first, then the candidate closes: the receipt is
        // still pending, yet the reattach settles through the candidate's close.
        ws.readyState = 3;
        ws.dispatchSynthetic("close");
        candidate.readyState = 3;
        candidate.dispatchSynthetic("close");
        await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({ code: "WS_CLOSED" }));
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("leaves a successor that became current alone when a superseded reattach's bound expires", async () => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);
      provider.mockResolvedValueOnce(draftCodecSession(decodeEnvelope).session);
      const first = watch(adapter.reconnectDraft());
      await drainArt();
      const stale = MockWebSocket.last!;
      try {
        // Reattach A's receipt never settles, so only its bound can end it.
        stale.sendReceipt = vi.fn(() => new Promise<void>(() => undefined));
        stale.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(stale.sendReceipt).toHaveBeenCalledOnce());
        // Reattach B supersedes it and is adopted on its bootstrap.
        provider.mockResolvedValueOnce(draftCodecSession(decodeEnvelope).session);
        const second = watch(adapter.reconnectDraft());
        await drainArt();
        const successor = MockWebSocket.last!;
        expect(successor).not.toBe(stale);
        successor.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(successor.send).toHaveBeenCalledWith(
          expect.stringContaining('"type":"ReconnectDraft"'),
        ));
        successor.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
        answerReconnected(successor, createMockDraftView());
        await vi.waitFor(() => expect(second.value()).toEqual({ resolvedWith: undefined }));
        expect(first.value()).toMatchObject({ code: "WS_CLOSED" });
        // A's bound expires after B is current: only A is retired.
        await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS);
        await vi.waitFor(() => expect(stale.close).toHaveBeenCalled());
        expect(successor.close).not.toHaveBeenCalled();
        const view = createMockDraftView({ pick_number: 4 });
        receive(successor, "DraftStateUpdate", { view });
        await vi.waitFor(() => expect(events).toContainEqual({ type: "draftViewUpdated", view }));
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("adopts a confirmed reattach candidate without waiting for a setup receipt its transport still holds", async () => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      const candidateSession = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);
      provider.mockResolvedValueOnce(candidateSession.session);
      const reconnecting = watch(adapter.reconnectDraft());
      await drainArt();
      const candidate = MockWebSocket.last!;
      try {
        candidate.sendReceipt = vi.fn(() => new Promise<void>(() => undefined));
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.sendReceipt).toHaveBeenCalledOnce());
        // The server's answer proves it has the frame; the receipt never settles.
        answerReconnected(candidate, createMockDraftView());
        await vi.waitFor(() => expect(reconnecting.value()).toEqual({ resolvedWith: undefined }));
        expect(candidate.close).not.toHaveBeenCalled();
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it.each(["create", "join"] as const)(
      "completes an initial %s on the server's answer while its setup receipt is still held",
      async (kind) => {
        vi.useFakeTimers();
        const session = draftCodecSession(decodeEnvelope);
        const { adapter, provider } = await startCodecDraft(session.session);
        const first = draftCodecSession(decodeEnvelope);
        provider.mockResolvedValueOnce(first.session);
        const started = watch(kind === "create"
          ? adapter.createDraft({
            displayName: "Contender", setCodes: ["TST"], kind: "Premier", public: false,
            tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
          })
          : adapter.joinDraft("DRAFT1", "Contender"));
        await drainArt();
        const candidate = MockWebSocket.last!;
        candidate.sendReceipt = vi.fn(() => new Promise<void>(() => undefined));
        try {
          candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
          await vi.waitFor(() => expect(candidate.sendReceipt).toHaveBeenCalledOnce());
          // The server's answer proves it has the frame; the receipt never settles.
          if (kind === "create") {
            answerCreated(candidate, { draft_code: "DRAFT1", player_token: "draft-token", seat_index: 0 });
          } else {
            answerJoined(candidate, createMockDraftView(), {
              draft_code: "DRAFT1", player_token: "draft-token", seat_index: 1,
            });
          }
          await vi.waitFor(() => expect(started.value()).not.toBe("never settled"));
          expect(started.value()).not.toMatchObject({ code: expect.anything() });
          // Nothing is left waiting on the receipt: the bound passes quietly.
          await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS + 1000);
          expect(candidate.close).not.toHaveBeenCalled();
          expect(first.close).not.toHaveBeenCalled();
        } finally {
          adapter.dispose();
          vi.useRealTimers();
        }
      },
    );

    it("completes a join on a large answer delivered inside the transport's setup send", async () => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, provider } = await startCodecDraft(session.session);
      // Snapshot-only, so the raw transport delivers inside the send itself.
      provider.mockResolvedValueOnce(null as never);
      const joined = watch(adapter.joinDraft("DRAFT1", "Contender"));
      await drainArt();
      const candidate = MockWebSocket.last!;
      // Above the backlog's 16 MiB text budget.
      const answer = (requestId: unknown) => JSON.stringify({
        type: "DraftCommandAccepted",
        data: {
          request_id: requestId,
          result: {
            type: "Joined",
            data: {
              draft_code: "DRAFT1", player_token: "draft-token", seat_index: 1,
              view: { ...createMockDraftView(), padding: "x".repeat(8_400_000) },
            },
          },
        },
      });
      candidate.sendReceipt = vi.fn((data: string) => {
        candidate.dispatchSynthetic("message", answer((JSON.parse(data) as WrittenFrame).data?.request_id));
        return new Promise<void>(() => undefined);
      });
      try {
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(joined.value()).not.toBe("never settled"));
        expect(joined.value()).not.toMatchObject({ code: expect.anything() });
        expect(candidate.close).not.toHaveBeenCalled();
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it.each(["create", "reattach"] as const)(
      "retires a %s candidate and its lease at once when a superseding create lands inside the transport's setup send",
      async (kind) => {
        vi.useFakeTimers();
        const session = draftCodecSession(decodeEnvelope);
        const { adapter, ws, provider } = await startCodecDraft(session.session);
        const settings: Parameters<typeof adapter.createDraft>[0] = {
          displayName: "Contender", setCodes: ["TST"], kind: "Premier", public: false,
          tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
        };
        if (kind === "reattach") {
          const events: unknown[] = [];
          adapter.onEvent((event) => events.push(event));
          await enterCodecMatch(ws, events);
        }
        const first = draftCodecSession(decodeEnvelope);
        provider.mockResolvedValueOnce(first.session);
        void (kind === "create" ? adapter.createDraft(settings) : adapter.reconnectDraft()).catch(() => undefined);
        await drainArt();
        const candidate = MockWebSocket.last!;
        // The receipt callback supersedes synchronously, then returns a receipt
        // that never settles.
        candidate.sendReceipt = vi.fn(() => {
          provider.mockResolvedValueOnce(draftCodecSession(decodeEnvelope).session);
          void adapter.createDraft(settings).catch(() => undefined);
          return new Promise<void>(() => undefined);
        });
        try {
          candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
          await vi.waitFor(() => expect(candidate.sendReceipt).toHaveBeenCalledOnce());
          await drainArt();
          // Before the receipt or any deadline: candidate closed, lease released once.
          expect(candidate.close).toHaveBeenCalled();
          expect(first.close).toHaveBeenCalledOnce();
        } finally {
          adapter.dispose();
          vi.useRealTimers();
        }
      },
    );

    it("fails a create at the bound when its setup receipt never settles on a socket that stays open", async () => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, provider } = await startCodecDraft(session.session);
      const first = draftCodecSession(decodeEnvelope);
      provider.mockResolvedValueOnce(first.session);
      const created = watch(adapter.createDraft({
        displayName: "Contender", setCodes: ["TST"], kind: "Premier", public: false,
        tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
      }));
      await drainArt();
      const candidate = MockWebSocket.last!;
      candidate.sendReceipt = vi.fn(() => new Promise<void>(() => undefined));
      try {
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.sendReceipt).toHaveBeenCalledOnce());
        await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS - 1000);
        expect(created.value()).toBe("never settled");
        await vi.advanceTimersByTimeAsync(1000);
        await vi.waitFor(() => expect(created.value()).toMatchObject({ code: "WS_CLOSED" }));
        expect(candidate.close).toHaveBeenCalled();
        expect(first.close).toHaveBeenCalledOnce();
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });

    it("bounds a receipt that never settles and settles the reattach", async () => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      const candidateSession = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);
      provider.mockResolvedValueOnce(candidateSession.session);
      const reconnecting = watch(adapter.reconnectDraft());
      await drainArt();
      const candidate = MockWebSocket.last!;
      try {
        candidate.sendReceipt = vi.fn(() => new Promise<void>(() => undefined));
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.sendReceipt).toHaveBeenCalledOnce());
        await vi.advanceTimersByTimeAsync(SETUP_CONFIRMATION_TIMEOUT_MS);
        await vi.waitFor(() => expect(reconnecting.value()).toMatchObject({ code: "WS_CLOSED" }));
        await vi.waitFor(() => expect(ws.close).toHaveBeenCalledOnce());
        expect(candidate.close).toHaveBeenCalled();
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    });
  });

  it.each(["Action", "Interaction"] as const)(
    "settles a sent %s command, and releases its slot, when its match ends on the same socket",
    async (kind) => {
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        await enterCodecMatch(ws, events);
        const claimed = kind === "Action"
          ? adapter.submitAction({ type: "PassPriority" }, 0)
          : adapter.submitInteraction(interactionSubmission("match-ends"), 0);
        const outcome = trackRejection(claimed);
        const commandId = lastSubmissionCommandId(ws);
        receive(ws, "GameOver", { winner: 0, reason: "concession" });
        // The ended match does not leave the promise pending, and the slot is free.
        expect(await outcome()).toMatchObject({ code: "REQUEST_FAILED", recoverable: true });
        // A late exact answer for the same command changes nothing.
        ws.dispatchSynthetic("message", JSON.stringify({
          type: "ActionFailed", command_id: commandId, data: { message: "late" },
        }));
        await drainArt();
        expect(events).not.toContainEqual(expect.objectContaining({ type: "error", message: "late" }));
        // The next command is not refused as pending.
        const next = adapter.submitAction({ type: "PassPriority" }, 0).catch((error: unknown) => error);
        await drainArt();
        expect(await Promise.race([next, Promise.resolve("still-pending")])).not.toMatchObject({
          code: "ACTION_NOT_SENT", message: expect.stringContaining("Another game submission is pending"),
        });
      } finally {
        adapter.dispose();
      }
    },
  );

  it("does not accept a same-key GameStarted Full older than the applied revision", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    ws.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate",
      data: { state: matchState("bootstrap-base-10"), events: [], full_key: FULL_KEY, state_revision: 10 },
    }));
    await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
      type: "gameStateUpdated", state: expect.objectContaining({ label: "bootstrap-base-10" }),
    })));
    session.decode.mockResolvedValueOnce({ kind: "resyncRequired" });
    ws.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate",
      data: { state: matchState("rejected-delta"), events: [], full_key: FULL_KEY, state_revision: 11 },
    }));
    // A same-key GameStarted bootstrap older than the applied revision is not
    // accepted evidence: it neither applies nor completes recovery.
    const beforeStale = events.length;
    ws.dispatchSynthetic("message", draftFrame("Full", {
      type: "GameStarted",
      data: {
        state: matchState("bootstrap-9"), your_player: 0, full_key: FULL_KEY, state_revision: 9,
      },
    }));
    await vi.waitFor(() => expect(events.slice(beforeStale)).toContainEqual(
      expect.objectContaining({ type: "disconnected" }),
    ));
    expect(events.slice(beforeStale)).not.toContainEqual(expect.objectContaining({
      type: "gameStateUpdated",
    }));
    expect(await adapter.getSnapshot().catch(() => null)).not.toMatchObject({
      state: expect.objectContaining({ label: "bootstrap-9" }),
    });
    adapter.dispose();
  });

  it("does not accept a same-key recovery Full older than the applied revision", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws } = await startCodecDraft(session.session, true);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    // Test-only probe: the recovery gate has no public surface.
    const internals = adapter as unknown as { stateCodec: { assertNotRecovering(): void } };
    const gateOpen = () => {
      try {
        internals.stateCodec.assertNotRecovering();
        return true;
      } catch {
        return false;
      }
    };
    ws.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate",
      data: { state: matchState("revision-10"), events: [], full_key: FULL_KEY, state_revision: 10 },
    }));
    await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
      type: "gameStateUpdated", state: expect.objectContaining({ label: "revision-10" }),
    })));
    // A rejected Delta opens recovery.
    session.decode.mockResolvedValueOnce({ kind: "resyncRequired" });
    ws.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate",
      data: { state: matchState("rejected-delta"), events: [], full_key: FULL_KEY, state_revision: 11 },
    }));
    await vi.waitFor(() => expect(gateOpen()).toBe(false));
    // A same-key recovery Full at an older revision is not accepted as recovery
    // evidence: it must not apply, and the codec declines the delivery instead
    // of completing recovery against a backwards snapshot.
    const beforeStale = events.length;
    ws.dispatchSynthetic("message", draftFrame("Full", {
      type: "StateUpdate",
      data: { state: matchState("stale-9"), events: [], full_key: FULL_KEY, state_revision: 9 },
    }));
    await vi.waitFor(() => expect(events.slice(beforeStale)).toContainEqual(
      expect.objectContaining({ type: "disconnected" }),
    ));
    expect(events.slice(beforeStale)).not.toContainEqual(expect.objectContaining({
      type: "gameStateUpdated",
    }));
    expect(await adapter.getSnapshot().catch(() => null)).not.toMatchObject({
      state: expect.objectContaining({ label: "stale-9" }),
    });
    adapter.dispose();
  });

  it.each([
    ["Action", true], ["Interaction", true], ["Action", false], ["Interaction", false],
  ] as const)("recovers an established %s (correlated=%s), gating new submissions until Full", async (kind, correlated) => {
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws } = await startCodecDraft(session.session, correlated);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);

    // Reject an established StateUpdate Delta, then recover on a new Full.
    let calls = 0;
    session.decode.mockImplementation(async (frame: Uint8Array) => {
      calls++;
      return calls === 1 ? { kind: "resyncRequired" } : decodeEnvelope(frame);
    });

    const pending = kind === "Action" ? adapter.submitAction({ type: "PassPriority" }, 0)
      : adapter.submitInteraction(interactionSubmission("codec-initial"), 0);
    const observed = trackRejection(pending);
    const oldId = correlated ? lastSubmissionCommandId(ws) : undefined;
    const reentrant: Promise<unknown>[] = [];
    const stop = adapter.onEvent((event) => {
      if ((event.type === "actionPendingChanged" && !event.pending) || event.type === "gameStateUpdated") {
        reentrant.push(adapter.submitInteraction(interactionSubmission("codec-reentrant"), 0).catch((error: unknown) => error));
      }
    });
    ws.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate",
      data: { state: matchState("peer"), events: [], full_key: FULL_KEY },
    }));
    await expect(observed()).resolves.toMatchObject({
      code: "WS_CLOSED",
      recoverable: true,
    });

    const sentBefore = submissionTypes(ws).length;
    await expect(adapter.submitAction({ type: "PassPriority" } as GameAction, 0)).rejects
      .toMatchObject({ code: "ACTION_NOT_SENT" });
    expect(submissionTypes(ws)).toHaveLength(sentBefore);

    ws.dispatchSynthetic("message", draftFrame("Full", {
      type: "StateUpdate",
      data: { state: matchState("resync"), events: [], full_key: FULL_KEY },
    }));
    await vi.waitFor(() => expect(() => (adapter as unknown as { stateCodec: { assertNotRecovering(): void } }).stateCodec.assertNotRecovering()).not.toThrow());
    expect(await Promise.all(reentrant)).toEqual([
      expect.objectContaining({ code: "ACTION_NOT_SENT" }),
      expect.objectContaining({ code: "ACTION_NOT_SENT" }),
    ]);
    stop();

    const resumed = adapter.submitAction({ type: "PassPriority" } as GameAction, 0);
    await vi.waitFor(() => expect(submissionTypes(ws)).toHaveLength(sentBefore + 1));
    const settled = vi.fn();
    void resumed.then(settled);
    if (correlated) {
      ws.dispatchSynthetic("message", draftFrame("Delta", {
        type: "StateUpdate", command_id: oldId,
        data: { state: matchState("old-echo"), events: [], full_key: FULL_KEY },
      }));
      await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
        type: "gameStateUpdated", state: expect.objectContaining({ label: "old-echo" }),
      })));
      expect(settled).not.toHaveBeenCalled();
    }
    ws.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate", command_id: correlated ? lastSubmissionCommandId(ws) : undefined,
      data: { state: matchState("own"), events: [], full_key: FULL_KEY },
    }));
    await expect(resumed).resolves.toMatchObject({ events: [] });
    adapter.dispose();
  });

  it.each(["StateUpdate", "GameStarted"] as const)(
    "closes a rejected %s recovery Full before stale-snapshot submissions can resume",
    async (type) => {
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      // Native close changes readyState before its asynchronous close event.
      ws.close.mockImplementation(() => { ws.readyState = 3; });
      const foreignKey = { ...FULL_KEY, generation: FULL_KEY.generation + 1 };
      const foreign = type === "GameStarted"
        ? { type, data: { state: matchState("foreign"), your_player: 0, full_key: foreignKey } }
        : { type, data: { state: matchState("foreign"), events: [], full_key: foreignKey } };
      try {
        await enterCodecMatch(ws, events);
        const accepted = await adapter.getSnapshot();

        // Healthy-stream ignores are intentional and must remain non-terminal.
        const healthyDecodes = session.decode.mock.calls.length;
        ws.dispatchSynthetic("message", draftFrame("Full", foreign));
        await vi.waitFor(() => expect(session.decode).toHaveBeenCalledTimes(healthyDecodes + 1));
        expect(await adapter.getSnapshot()).toEqual(accepted);
        expect(ws.close).not.toHaveBeenCalled();
        ws.dispatchSynthetic("message", draftFrame("Full", {
          type: "StateUpdate",
          data: { state: matchState("matching-healthy"), events: [], full_key: FULL_KEY },
        }));
        await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
          type: "gameStateUpdated", state: expect.objectContaining({ label: "matching-healthy" }),
        })));
        const healthyAction = adapter.submitAction({ type: "PassPriority" }, 0);
        await vi.waitFor(() => expect(submissionTypes(ws)).toHaveLength(1));
        ws.dispatchSynthetic("message", draftFrame("Delta", {
          type: "StateUpdate", command_id: lastSubmissionCommandId(ws),
          data: { state: matchState("before-recovery"), events: [], full_key: FULL_KEY },
        }));
        await expect(healthyAction).resolves.toMatchObject({ events: [] });
        const beforeRecovery = await adapter.getSnapshot();

        const pending = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
        await vi.waitFor(() => expect(submissionTypes(ws)).toHaveLength(2));
        session.decode.mockResolvedValueOnce({ kind: "resyncRequired" });
        ws.dispatchSynthetic("message", draftFrame("Delta", {
          type: "StateUpdate",
          data: { state: matchState("rejected-delta"), events: [], full_key: FULL_KEY },
        }));
        await expect(pending()).resolves.toMatchObject({ code: "WS_CLOSED", recoverable: true });
        await expect(adapter.submitInteraction(interactionSubmission("during-recovery"), 0)).rejects
          .toMatchObject({ code: "ACTION_NOT_SENT" });
        expect(ws.send).toHaveBeenCalledWith('{"type":"ResyncState"}');
        const sentBeforeForeign = submissionTypes(ws).length;

        const recoveryDecodes = session.decode.mock.calls.length;
        ws.dispatchSynthetic("message", draftFrame("Full", foreign));
        await vi.waitFor(() => expect(session.decode).toHaveBeenCalledTimes(recoveryDecodes + 1));
        expect(await adapter.getSnapshot()).toEqual(beforeRecovery);
        expect(events).not.toContainEqual(expect.objectContaining({
          type: "gameStateUpdated", state: expect.objectContaining({ label: "foreign" }),
        }));

        const action = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
        const interaction = trackRejection(adapter.submitInteraction(interactionSubmission("after-rejected-full"), 0));
        expect(submissionTypes(ws)).toHaveLength(sentBeforeForeign);
        await expect(action()).resolves.toBeInstanceOf(AdapterError);
        await expect(interaction()).resolves.toBeInstanceOf(AdapterError);
        expect(ws.close).toHaveBeenCalledOnce();
        expect(session.close).toHaveBeenCalledOnce();
        expect(events).toContainEqual({ type: "disconnected" });
      } finally {
        adapter.dispose();
      }
    },
  );
});

describe("ServerDraftAdapter — retired codec transport", () => {
  it("does not let a retired socket's recovery drop the replacement's pending command", async () => {
    // Two attachments live during the overlap; only the current one owns the
    // command slot. Full suite semantics allow a superseded socket to keep
    // delivering its own draft replies (see J2), so the isolation must come
    // from the attachment identity check, not from dropping frames.
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider, transport } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    // The retired attachment remains live only because its preview still owns a reply.
    void adapter.previewManaPayment({ type: "PassPriority" }, 0).catch(() => undefined);

    const replacementSession = draftCodecSession(decodeEnvelope);
    provider.mockResolvedValueOnce(replacementSession.session);
    // A replacement attachment takes over the adapter.
    const reconnecting = adapter.reconnectDraft();
    await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(ws));
    const replacement = MockWebSocket.last!;
    replacement.dispatchSynthetic("message", CODEC_SERVER_HELLO);
    await vi.waitFor(() => expect(replacement.send).toHaveBeenCalledWith(
      expect.stringContaining('"type":"ReconnectDraft"'),
    ));
    replacement.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
    // The incumbent is replaced when the candidate's bootstrap arrives.
    answerReconnected(replacement, createMockDraftView({ pick_number: 1 }));
    await vi.waitFor(() => {
      const attached = adapter as unknown as { ws: unknown };
      expect(attached.ws).not.toBe(transport);
    });
    await reconnecting;
    events.length = 0;
    await enterCodecMatch(replacement, events);
    events.length = 0;
    // The command is owned and sent by the replacement, not its predecessor.
    const pending = adapter.submitAction({ type: "PassPriority" } as GameAction, 0);
    const observed = trackRejection(pending);
    const commandId = lastSubmissionCommandId(replacement);

    // A rejection on the RETIRED transport must not touch the live slot.
    session.decode.mockImplementationOnce(async () => ({ kind: "resyncRequired" }));
    ws.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate",
      data: { state: matchState("retired"), events: [], full_key: FULL_KEY },
    }));
    await vi.waitFor(() => expect(ws.send).toHaveBeenCalledWith('{"type":"ResyncState"}'));
    expect(events).not.toContainEqual({ type: "actionPendingChanged", pending: false });
    expect(() => (adapter as unknown as { stateCodec: { assertNotRecovering(): void } }).stateCodec.assertNotRecovering()).not.toThrow();

    // The live command still settles on its own correlated completion,
    // delivered on the transport that now owns the slot.
    replacement.dispatchSynthetic("message", draftFrame("Full", {
      type: "StateUpdate",
      data: { state: matchState("own"), events: [], full_key: FULL_KEY },
      command_id: commandId,
    }));
    await expect(observed()).resolves.toMatchObject({ resolvedWith: { events: [] } });
    adapter.dispose();
  });

  it("fences a retired delayed decode while the replacement accepts a live update", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    let finish!: (value: DraftDecodeResult) => void;
    session.decode.mockImplementationOnce(() => new Promise((resolve) => { finish = resolve; }));
    ws.dispatchSynthetic("message", draftFrame("Delta", {}));
    await vi.waitFor(() => expect(finish).toBeTypeOf("function"));
    const replacementSession = draftCodecSession(decodeEnvelope);
    provider.mockResolvedValueOnce(replacementSession.session);
    const reattached = adapter.reconnectDraft();
    await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(ws));
    const replacement = MockWebSocket.last!;
    replacement.dispatchSynthetic("message", CODEC_SERVER_HELLO);
    await vi.waitFor(() => expect(replacement.send).toHaveBeenCalledWith(
      expect.stringContaining('"type":"ReconnectDraft"')));
    replacement.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
    answerReconnected(replacement, createMockDraftView());
    await reattached;
    events.length = 0;
    await enterCodecMatch(replacement, events);
    events.length = 0;
    finish({ kind: "decoded", json: JSON.stringify({ type: "StateUpdate",
      data: { state: matchState("retired-late"), events: [], full_key: FULL_KEY } }) });
    replacement.dispatchSynthetic("message", draftFrame("Delta", { type: "StateUpdate",
      data: { state: matchState("live"), events: [], full_key: FULL_KEY } }));
    await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
      type: "gameStateUpdated", state: expect.objectContaining({ label: "live" }),
    })));
    expect(events).not.toContainEqual(expect.objectContaining({
      type: "gameStateUpdated", state: expect.objectContaining({ label: "retired-late" }),
    }));
    adapter.dispose();
    ws.dispatchSynthetic("close");
  });
});

describe("ServerDraftAdapter — codec identity and bootstrap boundaries", () => {
  it("keeps ignored identity frames on the wire baseline and accepts the matching stream", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    events.length = 0;
    const wrongKey = { ...FULL_KEY, generation: FULL_KEY.generation + 1 };
    const rejected = { type: "StateUpdate", data: { state: matchState("ignored-key"),
      events: [], full_key: wrongKey } };
    ws.dispatchSynthetic("message", draftFrame("Full", rejected));
    ws.dispatchSynthetic("message", draftFrame("Delta", rejected));
    ws.dispatchSynthetic("message", draftFrame("Full", { type: "GameStarted",
      data: { state: matchState("wrong-player"), your_player: 1, full_key: FULL_KEY } }));
    ws.dispatchSynthetic("message", draftFrame("Full", { type: "StateUpdate",
      data: { state: matchState("missing-key"), events: [] } }));
    ws.dispatchSynthetic("message", draftFrame("Full", { type: "StateUpdate",
      data: { state: matchState("matching-full"), events: [], full_key: FULL_KEY } }));
    ws.dispatchSynthetic("message", draftFrame("Delta", { type: "StateUpdate",
      data: { state: matchState("matching-delta"), events: [], full_key: FULL_KEY } }));
    await vi.waitFor(() => expect(events).toHaveLength(2));
    expect(events).toEqual([
      expect.objectContaining({ type: "gameStateUpdated", state: expect.objectContaining({ label: "matching-full" }) }),
      expect.objectContaining({ type: "gameStateUpdated", state: expect.objectContaining({ label: "matching-delta" }) }),
    ]);
    expect(session.decode).toHaveBeenCalledTimes(8);
    expect(session.close).not.toHaveBeenCalled();
    expect(ws.send).not.toHaveBeenCalledWith('{"type":"ResyncState"}');
    expect(ws.close).not.toHaveBeenCalled();
    adapter.dispose();
  });

  it.each(["Full", "Delta"] as const)("closes on an initial rejected %s and reattaches with genuine bootstrap", async (type) => {
    const first = draftCodecSession(() => ({ kind: "resyncRequired" }));
    const { adapter, ws, provider } = await startCodecDraft(first.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    receive(ws, "DraftMatchStart", { match_id: "r1-t0", round: 1,
      game_code: FULL_KEY.game_code, full_key: FULL_KEY,
      player_token: "match-token", your_player: 0, opponent_name: "Opponent", opponent_player: 1 });
    ws.dispatchSynthetic("message", draftFrame(type, { type: "GameStarted",
      data: { state: matchState("bad-start"), your_player: 0, full_key: FULL_KEY } }));
    await vi.waitFor(() => expect(events).toContainEqual({ type: "disconnected" }));
    expect(first.close).toHaveBeenCalledOnce();
    expect(ws.send.mock.calls.filter(([text]) => text === '{"type":"ResyncState"}')).toHaveLength(1);
    ws.dispatchSynthetic("message", draftFrame("Full", { type: "StateUpdate",
      data: { state: matchState("late"), full_key: FULL_KEY, events: [] } }));
    ws.dispatchSynthetic("message", draftFrame("Delta", {}));
    await expect(adapter.getSnapshot()).rejects.toThrow("No game state");
    // A rejection before bootstrap is a terminal codec reason: this adapter's
    // next attachment is snapshot-only, so the provider is not consulted again
    // and play is restored from plain frames.
    expect(provider).toHaveBeenCalledOnce();
    const reattached = adapter.reconnectDraft();
    await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(ws));
    const replacement = MockWebSocket.last!;
    replacement.dispatchSynthetic("message", CODEC_SERVER_HELLO);
    await vi.waitFor(() => expect(replacement.send).toHaveBeenCalledWith(expect.stringContaining('"type":"ReconnectDraft"')));
    expect(offeredCodec(replacement)).toBe(false);
    answerReconnected(replacement, createMockDraftView());
    await reattached;
    events.length = 0;
    await enterPlainMatch(replacement, events);
    receive(replacement, "StateUpdate", { state: matchState("reattached-update"), events: [], full_key: FULL_KEY });
    await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
      type: "gameStateUpdated", state: expect.objectContaining({ label: "reattached-update" }),
    })));
    expect(provider).toHaveBeenCalledOnce();
    expect(first.decode).toHaveBeenCalledOnce();
    expect(replacement.send).not.toHaveBeenCalledWith('{"type":"ResyncState"}');
    adapter.dispose();
  });
});

describe("ServerDraftAdapter — codec degradation policy", () => {
  const pass = { type: "PassPriority" } as GameAction;
  const stateUpdate = (label: string) => ({
    type: "StateUpdate", data: { state: matchState(label), events: [], full_key: FULL_KEY },
  });

  async function reattachSnapshotOnly(adapter: ServerDraftAdapter, previous: MockWebSocket) {
    const reattached = adapter.reconnectDraft();
    await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(previous));
    const replacement = MockWebSocket.last!;
    replacement.dispatchSynthetic("message", CODEC_SERVER_HELLO);
    await vi.waitFor(() => expect(replacement.send).toHaveBeenCalledWith(
      expect.stringContaining('"type":"ReconnectDraft"')));
    answerReconnected(replacement, createMockDraftView());
    await reattached;
    return replacement;
  }

  // Confirmation has no deadline and heartbeat does not bound the wait,
  // so an initial attachment whose second hello is slow still completes and
  // is not degraded: a deadline would fail it after the create/join request
  // was sent, orphaning the seat whose credentials arrive in the reply.
  it.each(["create", "join"] as const)(
    "completes an initial %s whose confirmation hello arrives after the former deadline, leaving the policy negotiating",
    async (kind) => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      const provider = vi.fn(async () => session.session);
      MockWebSocket.last = null;
      const adapter = new ServerDraftAdapter("ws://localhost:9374/ws", {
        stateCodecSessionProvider: provider,
      });
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        const attachment = kind === "create"
          ? adapter.createDraft({
            displayName: "Alice", setCodes: ["MKM"], kind: "Premier", public: true,
            tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
          })
          : adapter.joinDraft("ABCD12", "Alice");
        const outcome = attachment.then(
          () => "resolved" as const,
          (error: unknown) => error,
        );
        await vi.waitFor(() => expect(MockWebSocket.last).not.toBeNull());
        const ws = MockWebSocket.last!;
        ws.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        const setupType = kind === "create" ? "CreateDraftWithSettings" : "JoinDraftWithPassword";
        await vi.waitFor(() => expect(ws.send).toHaveBeenCalledWith(
          expect.stringContaining(`"type":"${setupType}"`)));
        // Reach guard: the codec was offered and the setup request is on the wire.
        expect(offeredCodec(ws)).toBe(true);

        await vi.advanceTimersByTimeAsync(STATE_CODEC_SOCKET_TIMEOUT_MS + 1000);
        expect(ws.close).not.toHaveBeenCalled();
        expect(session.close).not.toHaveBeenCalled();
        expect(policyOf(adapter)).toEqual({ kind: "negotiate" });
        // The settlement helpers below wait on real macrotasks.
        vi.useRealTimers();

        ws.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
        if (kind === "create") {
          answerCreated(ws, { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 });
        } else {
          answerJoined(ws, createMockDraftView(), { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 });
        }
        // The owner is settled with the reply, not rejected.
        expect(await outcome).toBe("resolved");
        expect(ws.close).not.toHaveBeenCalled();
        expect(session.close).not.toHaveBeenCalled();

        // The match start (a GameStarted Full) bootstraps through the codec.
        await enterCodecMatch(ws, events);
        expect(session.decode).toHaveBeenCalledTimes(2);
        await completeDraftCommand(adapter, ws, "slow-confirmation-command", "codec");
        expect(session.decode).toHaveBeenCalledTimes(3);
        expect(policyOf(adapter)).toEqual({ kind: "negotiate" });
        expect(provider).toHaveBeenCalledOnce();
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    },
  );

  it("tolerates one completed recovery, closes after the second and reattaches snapshot-only; a fresh adapter negotiates", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    const seen = (label: string) => expect(events).toContainEqual(expect.objectContaining({
      type: "gameStateUpdated", state: expect.objectContaining({ label }),
    }));
    try {
      // Recovery one completes; the command after it is admitted.
      session.decode.mockImplementationOnce(async () => ({ kind: "resyncRequired" }));
      ws.dispatchSynthetic("message", draftFrame("Delta", stateUpdate("corrupt-1")));
      await vi.waitFor(() => expect(ws.send.mock.calls.filter(([t]) => t === '{"type":"ResyncState"}')).toHaveLength(1));
      ws.dispatchSynthetic("message", draftFrame("Full", stateUpdate("resync-1")));
      await vi.waitFor(() => seen("resync-1"));
      void adapter.submitAction(pass, 0).catch(() => undefined);
      await vi.waitFor(() => expect(submissionTypes(ws)).toHaveLength(1));
      expect(ws.close).not.toHaveBeenCalled();

      // Recovery two: the Full is delivered, then the stream closes.
      ws.dispatchSynthetic("message", draftFrame("Delta", stateUpdate("healthy")));
      await vi.waitFor(() => seen("healthy"));
      session.decode.mockImplementationOnce(async () => ({ kind: "resyncRequired" }));
      ws.dispatchSynthetic("message", draftFrame("Delta", stateUpdate("corrupt-2")));
      await vi.waitFor(() => expect(ws.send.mock.calls.filter(([t]) => t === '{"type":"ResyncState"}')).toHaveLength(2));
      ws.dispatchSynthetic("message", draftFrame("Full", stateUpdate("resync-2")));
      await vi.waitFor(() => seen("resync-2"));
      await vi.waitFor(() => expect(events).toContainEqual({ type: "disconnected" }));
      expect(session.close).toHaveBeenCalledOnce();

      const replacement = await reattachSnapshotOnly(adapter, ws);
      expect(provider).toHaveBeenCalledOnce();
      expect(offeredCodec(replacement)).toBe(false);
      events.length = 0;
      await enterPlainMatch(replacement, events);
      expect(provider).toHaveBeenCalledOnce();

      // The degraded adapter stays usable: a plain command completes ...
      await completeDraftCommand(adapter, replacement, "plain-command-1", "plain");
      // ... a new match on the snapshot socket stays snapshot ...
      events.length = 0;
      await enterPlainMatch(replacement, events, "r2-t0");
      await completeDraftCommand(adapter, replacement, "plain-command-2", "plain");
      expect(provider).toHaveBeenCalledOnce();
      // ... and the new match did not re-enable negotiation for the next attachment.
      replacement.dispatchSynthetic("close");
      await vi.waitFor(() => expect(events).toContainEqual({ type: "disconnected" }));
      const again = await reattachSnapshotOnly(adapter, replacement);
      expect(offeredCodec(again)).toBe(false);
      expect(provider).toHaveBeenCalledOnce();
    } finally {
      adapter.dispose();
    }

    const next = draftCodecSession(decodeEnvelope);
    const fresh = await startCodecDraft(next.session);
    const freshEvents: unknown[] = [];
    fresh.adapter.onEvent((event) => freshEvents.push(event));
    try {
      expect(offeredCodec(fresh.ws)).toBe(true);
      // The fresh adapter decodes, bootstraps and completes a command, not only advertises.
      await enterCodecMatch(fresh.ws, freshEvents);
      expect(next.decode).toHaveBeenCalledTimes(2);
      await completeDraftCommand(fresh.adapter, fresh.ws, "fresh-command", "codec");
      expect(next.decode).toHaveBeenCalledTimes(3);
    } finally {
      fresh.adapter.dispose();
    }
  });

  it("closes a lease that arrives after the adapter degraded, opens the pending attachment snapshot-only and settles it", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    let release!: (lease: StateCodecSession | null) => void;
    provider.mockImplementationOnce(() => new Promise<StateCodecSession>((resolve) => {
      release = resolve as (lease: StateCodecSession | null) => void;
    }));
    const late = draftCodecSession(decodeEnvelope);
    try {
      const reattached = adapter.reconnectDraft();
      const settled = trackRejection(reattached);
      await vi.waitFor(() => expect(release).toBeTypeOf("function"));

      session.decode.mockImplementationOnce(async () => { throw new Error("decoder trapped"); });
      ws.dispatchSynthetic("message", draftFrame("Delta", stateUpdate("never-applied")));
      await vi.waitFor(() => expect(session.close).toHaveBeenCalledOnce());
      // Reach guard: A is gone and B's preparation is still outstanding.
      expect(late.close).not.toHaveBeenCalled();

      release(late.session);
      await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(ws));
      const replacement = MockWebSocket.last!;
      replacement.dispatchSynthetic("message", CODEC_SERVER_HELLO);
      await vi.waitFor(() => expect(replacement.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"ReconnectDraft"')));
      expect(late.close).toHaveBeenCalledOnce();
      expect(offeredCodec(replacement)).toBe(false);
      answerReconnected(replacement, createMockDraftView());
      // The attachment owner is settled, not stranded.
      expect(await settled()).not.toBe("never settled");
      await enterPlainMatch(replacement, events);
      expect(late.decode).not.toHaveBeenCalled();
    } finally {
      adapter.dispose();
    }
  });

  afterEach(() => { artIO.openCodec = null; });

  it("captures a confirmation failure that lands before adoption, rejects the reattachment once and reattaches snapshot-only", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider, transport } = await startCodecDraft(session.session);
    const early = draftCodecSession(decodeEnvelope);
    provider.mockResolvedValueOnce(early.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => { events.push(event); });
    try {
      const reattached = trackRejection(adapter.reconnectDraft());
      await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(ws));
      const candidate = MockWebSocket.last!;
      const adoptedAtFailure: boolean[] = [];
      // The contradictory confirmation is delivered from inside the ClientHello
      // send, i.e. after the wrapper is installed and before openPhaseSocket
      // resolves: the failure is published before the adapter adopts the socket.
      candidate.send.mockImplementation((text: unknown) => {
        if (typeof text !== "string" || !text.includes('"type":"ClientHello"')) return;
        adoptedAtFailure.push((adapter as unknown as { ws: unknown }).ws !== transport);
        candidate.dispatchSynthetic("message", JSON.stringify({
          type: "ServerHello",
          data: { server_version: "0.0.0-test", selected_state_codec: "SomeOtherCodec" },
        }));
      });
      candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);

      expect(await reattached()).toMatchObject({
        code: "WS_CLOSED", message: "Connection closed before draft started", recoverable: true,
      });
      // Reach guard: the codec really was offered, and no socket was adopted yet.
      expect(offeredCodec(candidate)).toBe(true);
      expect(adoptedAtFailure).toEqual([false]);
      expect(provider).toHaveBeenCalledTimes(2);
      // One wrapper failure releases the lease without exposing an unauthenticated candidate.
      expect(early.close).toHaveBeenCalledOnce();
      expect(candidate.send.mock.calls.filter(([text]) => text === '{"type":"ResyncState"}')).toHaveLength(0);
      expect(policyOf(adapter)).toEqual({ kind: "snapshotOnly", reason: "confirmationFailure" });
      expect(events).not.toContainEqual(expect.objectContaining({ type: "serverHello" }));

      // The next explicit attachment of the same adapter is snapshot-only.
      const next = await reattachSnapshotOnly(adapter, candidate);
      expect(offeredCodec(next)).toBe(false);
      expect(provider).toHaveBeenCalledTimes(2);
    } finally {
      adapter.dispose();
    }
  });

  it("adopts an already-negotiated candidate when the current attachment degrades, then reattaches snapshot-only", async () => {
    const first = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(first.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    const second = draftCodecSession(decodeEnvelope);
    provider.mockResolvedValueOnce(second.session);
    try {
      // B holds its lease and awaits its hello while A is still current.
      const settled = trackRejection(adapter.reconnectDraft());
      await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(ws));
      const candidate = MockWebSocket.last!;
      expect(provider).toHaveBeenCalledTimes(2);

      first.decode.mockImplementationOnce(async () => { throw new Error("decoder trapped"); });
      ws.dispatchSynthetic("message", draftFrame("Delta", stateUpdate("never-applied")));
      await vi.waitFor(() => expect(first.close).toHaveBeenCalledOnce());
      expect(policyOf(adapter)).toEqual({ kind: "snapshotOnly", reason: "decodeFailure" });
      // Reach guard: A is gone and B's lease and handshake are untouched.
      expect(second.close).not.toHaveBeenCalled();
      expect(candidate.close).not.toHaveBeenCalled();

      // B is not retired for A's failure: it negotiates, answers the reattachment and bootstraps.
      candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
      await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"ReconnectDraft"')));
      expect(offeredCodec(candidate)).toBe(true);
      candidate.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
      answerReconnected(candidate, createMockDraftView());
      // The attachment owner is settled by the authoritative reply, not stranded.
      expect(await settled()).toEqual({ resolvedWith: undefined });
      events.length = 0;
      await enterCodecMatch(candidate, events);
      await completeDraftCommand(adapter, candidate, "overlap-command", "codec");
      expect(second.decode).toHaveBeenCalledTimes(3);
      expect(second.close).not.toHaveBeenCalled();

      // The next attachment (C) is plain.
      candidate.dispatchSynthetic("close");
      const plain = await reattachSnapshotOnly(adapter, candidate);
      expect(offeredCodec(plain)).toBe(false);
      expect(provider).toHaveBeenCalledTimes(2);
    } finally {
      adapter.dispose();
    }
  });

  it("keeps negotiating across a recovery, a network reconnect and a second recovery on the replacement", async () => {
    const first = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(first.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    const seen = (label: string) => expect(events).toContainEqual(expect.objectContaining({
      type: "gameStateUpdated", state: expect.objectContaining({ label }),
    }));
    const resyncs = (socket: MockWebSocket) =>
      socket.send.mock.calls.filter(([text]) => text === '{"type":"ResyncState"}').length;
    try {
      // Recovery one completes without closing and admits a command.
      first.decode.mockImplementationOnce(async () => ({ kind: "resyncRequired" }));
      ws.dispatchSynthetic("message", draftFrame("Delta", stateUpdate("corrupt-1")));
      await vi.waitFor(() => expect(resyncs(ws)).toBe(1));
      ws.dispatchSynthetic("message", draftFrame("Full", stateUpdate("resync-1")));
      await vi.waitFor(() => seen("resync-1"));
      await completeDraftCommand(adapter, ws, "command-1", "codec");
      expect(ws.close).not.toHaveBeenCalled();

      // An explicit reattachment after a network loss still advertises the codec.
      ws.dispatchSynthetic("close");
      await vi.waitFor(() => expect(events).toContainEqual({ type: "disconnected" }));
      const second = draftCodecSession(decodeEnvelope);
      provider.mockResolvedValueOnce(second.session);
      const reattached = adapter.reconnectDraft();
      await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(ws));
      const replacement = MockWebSocket.last!;
      replacement.dispatchSynthetic("message", CODEC_SERVER_HELLO);
      await vi.waitFor(() => expect(replacement.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"ReconnectDraft"')));
      // Reach guard: the first recovery did not degrade the adapter.
      expect(offeredCodec(replacement)).toBe(true);
      replacement.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
      answerReconnected(replacement, createMockDraftView());
      await reattached;
      events.length = 0;
      await enterCodecMatch(replacement, events);

      // One recovery on the replacement wrapper is the first for that wrapper.
      second.decode.mockImplementationOnce(async () => ({ kind: "resyncRequired" }));
      replacement.dispatchSynthetic("message", draftFrame("Delta", stateUpdate("corrupt-2")));
      await vi.waitFor(() => expect(resyncs(replacement)).toBe(1));
      replacement.dispatchSynthetic("message", draftFrame("Full", stateUpdate("resync-2")));
      await vi.waitFor(() => seen("resync-2"));
      await completeDraftCommand(adapter, replacement, "command-2", "codec");
      expect(replacement.close).not.toHaveBeenCalled();
      expect(second.close).not.toHaveBeenCalled();
      expect(policyOf(adapter)).toEqual({ kind: "negotiate" });
      expect(provider).toHaveBeenCalledTimes(2);
    } finally {
      adapter.dispose();
    }
  });

  it("creates the degraded attachment's socket in the same turn, while a negotiating attachment still awaits its lease", async () => {
    const first = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(first.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    const second = draftCodecSession(decodeEnvelope);
    provider.mockResolvedValueOnce(second.session);
    try {
      ws.dispatchSynthetic("close");
      await vi.waitFor(() => expect(events).toContainEqual({ type: "disconnected" }));

      // Positive provider case: a negotiating adapter creates no socket until
      // its lease has been prepared.
      const reattached = adapter.reconnectDraft();
      expect(provider).toHaveBeenCalledTimes(2);
      expect(MockWebSocket.last).toBe(ws);
      await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(ws));
      const candidate = MockWebSocket.last!;
      candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
      await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"ReconnectDraft"')));
      expect(offeredCodec(candidate)).toBe(true);
      candidate.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
      answerReconnected(candidate, createMockDraftView());
      await reattached;

      // A real qualifying failure degrades the adapter ...
      second.decode.mockImplementationOnce(async () => { throw new Error("decoder trapped"); });
      candidate.dispatchSynthetic("message", draftFrame("Delta", stateUpdate("never-applied")));
      await vi.waitFor(() => expect(second.close).toHaveBeenCalledOnce());
      expect(policyOf(adapter)).toEqual({ kind: "snapshotOnly", reason: "decodeFailure" });

      // ... so the next attachment opens its socket without any await in between.
      const again = adapter.reconnectDraft();
      expect(MockWebSocket.last).not.toBe(candidate);
      expect(provider).toHaveBeenCalledTimes(2);
      const plain = MockWebSocket.last!;
      plain.dispatchSynthetic("message", CODEC_SERVER_HELLO);
      await vi.waitFor(() => expect(plain.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"ReconnectDraft"')));
      expect(offeredCodec(plain)).toBe(false);
      answerReconnected(plain, createMockDraftView());
      await again;
    } finally {
      adapter.dispose();
    }
  });

  it("settles an adopted candidate normally when the shared runtime traps on the retired attachment before the candidate's next decode", async () => {
    const { runtime, script, provider: runtimeProvider } = realRuntimeCodec();
    const lease = await runtimeProvider();
    const { adapter, ws, provider } = await startCodecDraft(lease!);
    provider.mockImplementation(async () => (await runtimeProvider())!);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    try {
      expect(runtime.state).toEqual({ kind: "ready" });
      // A owns a permitted preview reply, so replacement must retain its decoder.
      const retiredPreview = adapter.previewManaPayment(pass, 0);
      const retiredPreviewSettled = vi.fn();
      void retiredPreview.then(retiredPreviewSettled, retiredPreviewSettled);
      // B bootstraps on its own session of the same runtime while A is retired but still live.
      const reattached = adapter.reconnectDraft();
      await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(ws));
      const candidate = MockWebSocket.last!;
      candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
      await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"ReconnectDraft"')));
      expect(offeredCodec(candidate)).toBe(true);
      candidate.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
      answerReconnected(candidate, createMockDraftView());
      await reattached;
      events.length = 0;
      await enterCodecMatch(candidate, events);
      expect(provider).toHaveBeenCalledTimes(2);
      const pending = trackRejection(adapter.submitAction(pass, 0));
      await vi.waitFor(() => expect(submissionTypes(candidate)).toHaveLength(1));
      expect(retiredPreviewSettled).not.toHaveBeenCalled();

      // A genuine wasm trap on the retired attachment poisons the shared runtime.
      script.trapNext = true;
      ws.dispatchSynthetic("message", draftFrame("Delta", stateUpdate("trap")));
      await vi.waitFor(() => expect(runtime.state).toEqual({ kind: "poisoned", reason: "wasmTrap" }));
      await vi.waitFor(() => expect(ws.close).toHaveBeenCalled());
      await expect(retiredPreview).rejects.toMatchObject({
        code: "WS_CLOSED", message: "Connection closed during mana-payment preview",
      });
      // Reach guard: B already held a session and was neither closed nor degraded by A's trap.
      expect(candidate.close).not.toHaveBeenCalled();
      expect(policyOf(adapter)).toEqual({ kind: "negotiate" });

      // B's next decode meets the poison: its owner settles, it is not abandoned.
      events.length = 0;
      candidate.dispatchSynthetic("message", draftFrame("Delta", stateUpdate("poisoned")));
      expect(await pending()).toMatchObject({
        code: "WS_CLOSED", message: "Connection closed during action", recoverable: true,
      });
      await vi.waitFor(() => expect(events).toContainEqual({ type: "disconnected" }));
      expect(candidate.close).toHaveBeenCalled();
      expect(policyOf(adapter)).toEqual({ kind: "snapshotOnly", reason: "decodeFailure" });

      // The explicit reattachment continues on plain frames without the provider.
      const plain = await reattachSnapshotOnly(adapter, candidate);
      expect(offeredCodec(plain)).toBe(false);
      expect(provider).toHaveBeenCalledTimes(2);
      await enterPlainMatch(plain, events);
      await completeDraftCommand(adapter, plain, "after-trap", "plain");
    } finally {
      adapter.dispose();
    }
  });

  it("completes a command on a default-constructed fresh draft adapter after the trap, through the shared facade", async () => {
    const { engine, runtime, script, provider } = realRuntimeCodec();
    artIO.openCodec = provider;
    const settings = { displayName: "Alice", setCodes: ["MKM"], kind: "Premier" as const,
      public: true, tournamentFormat: "Swiss" as const, podPolicy: "Competitive" as const, podSize: 8 };
    MockWebSocket.last = null;
    const first = new ServerDraftAdapter("ws://localhost:9374/ws");
    const firstEvents: unknown[] = [];
    first.onEvent((event) => firstEvents.push(event));
    const creating = first.createDraft(settings);
    void creating.catch(() => undefined);
    let trapped: MockWebSocket;
    try {
      // The shared default races discovery, so send the hello only after its lease is ready.
      await vi.waitFor(() => expect(provider).toHaveBeenCalledOnce());
      await provider.mock.results[0]!.value;
      await Promise.resolve();
      await vi.waitFor(() => expect(MockWebSocket.last).not.toBeNull());
      trapped = MockWebSocket.last!;
      trapped.dispatchSynthetic("message", CODEC_SERVER_HELLO);
      await vi.waitFor(() => expect(trapped.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"CreateDraftWithSettings"')));
      expect(offeredCodec(trapped)).toBe(true);
      trapped.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
      answerCreated(trapped, { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 });
      await creating;
      receive(trapped, "DraftMatchStart", { match_id: "r1-t0", round: 1, game_code: FULL_KEY.game_code,
        full_key: FULL_KEY, player_token: "match-token", your_player: 0, opponent_name: "Bob", opponent_player: 1 });
      script.trapNext = true;
      trapped.dispatchSynthetic("message", draftFrame("Full", { type: "GameStarted",
        data: { state: matchState("trap"), your_player: 0, full_key: FULL_KEY } }));
      await vi.waitFor(() => expect(firstEvents).toContainEqual({ type: "disconnected" }));
      expect(runtime.state).toEqual({ kind: "poisoned", reason: "wasmTrap" });
    } finally {
      first.dispose();
    }

    const second = new ServerDraftAdapter("ws://localhost:9374/ws");
    const events: unknown[] = [];
    second.onEvent((event) => events.push(event));
    try {
      const creatingNext = second.createDraft(settings);
      void creatingNext.catch(() => undefined);
      await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(trapped));
      const plain = MockWebSocket.last!;
      plain.dispatchSynthetic("message", CODEC_SERVER_HELLO);
      await vi.waitFor(() => expect(plain.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"CreateDraftWithSettings"')));
      // The default route consulted the shared facade; the runtime itself refused the lease.
      expect(provider).toHaveBeenCalledTimes(2);
      expect(offeredCodec(plain)).toBe(false);
      answerCreated(plain, { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 });
      await creatingNext;

      // A genuine plain match, then a correlated command completion.
      await enterPlainMatch(plain, events);
      await completeDraftCommand(second, plain, "plain-after-trap", "plain");
      expect(engine.state_codec_decode).toHaveBeenCalledOnce();
    } finally {
      second.dispose();
    }
  });

  it("offers no codec from a fresh draft adapter after a decoder trap on the shared runtime", async () => {
    const engine = {
      state_codec_decode: vi.fn(() => { throw new WebAssembly.RuntimeError("unreachable"); }),
    };
    const runtime = new StateCodecRuntime(engine as unknown as EngineModule);
    const provider = vi.fn(async (): Promise<StateCodecSession | null> => {
      const sessionId = runtime.open();
      return {
        decode: async (frame) => runtime.decode(sessionId, frame),
        close: () => runtime.close(sessionId),
      };
    });
    const create = (adapter: ServerDraftAdapter) => adapter.createDraft({
      displayName: "Alice", setCodes: ["MKM"], kind: "Premier", public: true,
      tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
    });

    MockWebSocket.last = null;
    const first = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: provider });
    const firstEvents: unknown[] = [];
    first.onEvent((event) => firstEvents.push(event));
    const creating = create(first);
    await vi.waitFor(() => expect(MockWebSocket.last).not.toBeNull());
    const trapped = MockWebSocket.last!;
    trapped.dispatchSynthetic("message", CODEC_SERVER_HELLO);
    await vi.waitFor(() => expect(trapped.send).toHaveBeenCalledWith(
      expect.stringContaining('"type":"CreateDraftWithSettings"')));
    expect(offeredCodec(trapped)).toBe(true);
    trapped.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
    answerCreated(trapped, { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 });
    await creating;
    receive(trapped, "DraftMatchStart", { match_id: "r1-t0", round: 1, game_code: FULL_KEY.game_code,
      full_key: FULL_KEY, player_token: "match-token", your_player: 0, opponent_name: "Bob", opponent_player: 1 });
    trapped.dispatchSynthetic("message", draftFrame("Full", { type: "GameStarted",
      data: { state: matchState("trap"), your_player: 0, full_key: FULL_KEY } }));
    await vi.waitFor(() => expect(firstEvents).toContainEqual({ type: "disconnected" }));
    expect(engine.state_codec_decode).toHaveBeenCalledOnce();
    expect(runtime.state).toEqual({ kind: "poisoned", reason: "wasmTrap" });
    first.dispose();

    const second = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: provider });
    try {
      const creatingNext = create(second);
      await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(trapped));
      const plain = MockWebSocket.last!;
      plain.dispatchSynthetic("message", CODEC_SERVER_HELLO);
      await vi.waitFor(() => expect(plain.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"CreateDraftWithSettings"')));
      // The provider was consulted and refused by the runtime itself.
      expect(provider).toHaveBeenCalledTimes(2);
      expect(offeredCodec(plain)).toBe(false);
      answerCreated(plain, { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 });
      await creatingNext;
      expect(engine.state_codec_decode).toHaveBeenCalledOnce();
    } finally {
      second.dispose();
    }
  });
});

describe("ServerDraftAdapter — bounded codec preparation", () => {
  const settings = { displayName: "Alice", setCodes: ["MKM"], kind: "Premier" as const,
    public: true, tournamentFormat: "Swiss" as const, podPolicy: "Competitive" as const, podSize: 8 };

  it.each(["throw", "reject", "timeout", "before deadline"] as const)(
    "connects through preparation %s with the selected transport", async (mode) => {
      vi.useFakeTimers();
      const session = draftCodecSession(decodeEnvelope);
      let finish!: (value: StateCodecSession) => void;
      const provider = () => {
        if (mode === "throw") throw new Error("unavailable");
        if (mode === "reject") return Promise.reject(new Error("unavailable"));
        return new Promise<StateCodecSession>((resolve) => { finish = resolve; });
      };
      MockWebSocket.last = null;
      const adapter = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: provider });
      try {
        const created = adapter.createDraft(settings);
        if (mode === "before deadline") {
          await vi.advanceTimersByTimeAsync(4999);
          expect(MockWebSocket.last).toBeNull();
          finish(session.session);
        }
        await vi.advanceTimersByTimeAsync(mode === "timeout" ? 5000 : 0);
        const socket = MockWebSocket.last as MockWebSocket | null;
        expect(socket).not.toBeNull();
        socket!.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.advanceTimersByTimeAsync(0);
        const negotiated = mode === "before deadline";
        expect(socket!.send.mock.calls.some(([text]) => text.includes("state_codecs"))).toBe(negotiated);
        if (negotiated) socket!.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
        answerCreated(socket!, { draft_code: "ABCD12", player_token: "tok", seat_index: 0 });
        await vi.advanceTimersByTimeAsync(0);
        await created;
        if (mode === "timeout") {
          finish(session.session);
          await vi.advanceTimersByTimeAsync(0);
          expect(session.close).toHaveBeenCalledOnce();
          expect(MockWebSocket.last).toBe(socket);
        }
      } finally {
        adapter.dispose();
        vi.useRealTimers();
      }
    },
  );

  it.each(["dispose", "supersede", "resolved then dispose"] as const)(
    "releases the late lease after %s without opening an abandoned socket", async (mode) => {
      MockWebSocket.last = null;
      const session = draftCodecSession(decodeEnvelope);
      let finish!: (value: StateCodecSession) => void;
      const provider = vi.fn(() => new Promise<StateCodecSession | null>((resolve) => { finish = resolve; }));
      const adapter = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: provider });
      const abandoned = adapter.createDraft(settings).catch((error: unknown) => error);
      if (mode === "resolved then dispose") finish(session.session);
      let replacement: Promise<unknown> | null = null;
      if (mode === "supersede") {
        provider.mockImplementationOnce(async () => null);
        replacement = adapter.createDraft(settings).catch((error: unknown) => error);
      } else adapter.dispose();
      expect(await abandoned).toMatchObject({ code: "WS_CLOSED" });
      if (mode !== "resolved then dispose") finish(session.session);
      await vi.waitFor(() => expect(session.close).toHaveBeenCalledOnce());
      if (mode === "supersede") {
        const raw = MockWebSocket.last!;
        expect(raw).not.toBeNull();
        raw.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(raw.send).toHaveBeenCalledWith(expect.stringContaining('"type":"CreateDraftWithSettings"')));
        answerCreated(raw, { draft_code: "ABCD12", player_token: "tok", seat_index: 0 });
        await replacement;
      } else expect(MockWebSocket.last).toBeNull();
      adapter.dispose();
    },
  );
});

describe("ServerDraftAdapter — commands across socket replacement", () => {
  async function replaceSocket(
    adapter: ServerDraftAdapter,
    provider: { mockResolvedValueOnce: (session: StateCodecSession) => unknown },
    previous: MockWebSocket,
  ) {
    const replacementSession = draftCodecSession(decodeEnvelope);
    provider.mockResolvedValueOnce(replacementSession.session);
    const reattached = adapter.reconnectDraft();
    await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(previous));
    const replacement = MockWebSocket.last!;
    replacement.dispatchSynthetic("message", CODEC_SERVER_HELLO);
    await vi.waitFor(() => expect(replacement.send).toHaveBeenCalledWith(
      expect.stringContaining('"type":"ReconnectDraft"')));
    replacement.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
    answerReconnected(replacement, createMockDraftView({ status: "MatchInProgress" }));
    await reattached;
    return { replacement, replacementSession };
  }

  async function startRuntimeDraft() {
    const codec = realRuntimeCodec();
    const session = await codec.provider();
    if (!session) throw new Error("The runtime did not open its first codec lease");
    const leaseClose = vi.spyOn(session, "close");
    return { ...await startCodecDraft(session), codec, leaseClose };
  }

  async function replaceRuntimeSocket(
    adapter: ServerDraftAdapter,
    provider: { mockResolvedValueOnce: (session: StateCodecSession) => unknown },
    openSession: () => Promise<StateCodecSession | null>,
    previous: MockWebSocket,
    finishReconnect = true,
  ) {
    const session = await openSession();
    if (!session) throw new Error("The runtime did not open a replacement codec lease");
    const leaseClose = vi.spyOn(session, "close");
    provider.mockResolvedValueOnce(session);
    const reconnected = adapter.reconnectDraft();
    void reconnected.catch(() => undefined);
    await drainArt();
    const ws = MockWebSocket.last!;
    expect(ws).not.toBe(previous);
    ws.dispatchSynthetic("message", CODEC_SERVER_HELLO);
    await drainArt();
    expect(ws.send).toHaveBeenCalledWith(expect.stringContaining('"type":"ReconnectDraft"'));
    ws.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
    if (finishReconnect) {
      answerReconnected(ws, createMockDraftView());
      await reconnected;
    } else {
      // The candidate is adopted on its first post-setup frame; a neutral one
      // adopts it without settling the reattach.
      receive(ws, "DraftMatchStart", { match_id: "stand-in", round: 1, game_code: "G", player_token: "t", your_player: 0, opponent_name: "x" });
      await drainArt();
    }
    return { ws, session, leaseClose, reconnected };
  }

  it("closes each idle attachment and frees its runtime baseline exactly once across healthy replacements", async () => {
    const { adapter, ws, session, provider, codec, leaseClose } = await startRuntimeDraft();
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    try {
      await enterCodecMatch(ws, events);
      const attachments = [{ ws, session, leaseClose, baseline: codec.latestBaseline() }];
      for (let replacementIndex = 0; replacementIndex < 3; replacementIndex++) {
        const previous = attachments[attachments.length - 1];
        // Local close can reenter immediately; it must already be a retired binding.
        previous.ws.close.mockImplementation(() => previous.ws.dispatchSynthetic("close"));
        const next = await replaceRuntimeSocket(adapter, provider, codec.provider, previous.ws);
        expect.soft(previous.ws.close).toHaveBeenCalledOnce();
        expect.soft(previous.leaseClose).toHaveBeenCalledOnce();
        expect.soft(previous.baseline.free).toHaveBeenCalledOnce();
        expect(next.ws.close).not.toHaveBeenCalled();
        expect(next.leaseClose).not.toHaveBeenCalled();
        events.length = 0;
        await enterCodecMatch(next.ws, events);
        attachments.push({ ...next, baseline: codec.latestBaseline() });
        expect(events).not.toContainEqual({ type: "disconnected" });
      }

      const current = attachments[attachments.length - 1];
      const command = adapter.submitInteraction(interactionSubmission("healthy-replacement"), 0);
      current.ws.dispatchSynthetic("message", draftFrame("Delta", {
        type: "StateUpdate", command_id: lastSubmissionCommandId(current.ws),
        data: { state: matchState("still-current"), events: [], full_key: FULL_KEY },
      }));
      await expect(command).resolves.toMatchObject({ events: [] });
      const finalBaseline = codec.latestBaseline();
      adapter.dispose();
      adapter.dispose();
      for (const attachment of attachments) {
        expect(attachment.ws.close).toHaveBeenCalledOnce();
        expect(attachment.leaseClose).toHaveBeenCalledOnce();
        expect(attachment.baseline.free).toHaveBeenCalledOnce();
      }
      expect(finalBaseline.free).toHaveBeenCalledOnce();
    } finally {
      adapter.dispose();
      codec.runtime.dispose();
    }
  });

  it.each(["Action", "Interaction"] as const)(
    "retains a retired %s lease until its owned reply, then frees it without changing the current snapshot or command",
    async (kind) => {
      const { adapter, ws, provider, codec, leaseClose } = await startRuntimeDraft();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        await enterCodecMatch(ws, events);
        const baseline = codec.latestBaseline();
        const claimed = kind === "Action"
          ? adapter.submitAction({ type: "PassPriority" }, 0)
          : adapter.submitInteraction(interactionSubmission("retired-lease"), 0);
        const settled = vi.fn();
        void claimed.then(settled, settled);
        const commandId = lastSubmissionCommandId(ws);
        const replacement = await replaceRuntimeSocket(adapter, provider, codec.provider, ws);
        events.length = 0;
        await enterCodecMatch(replacement.ws, events);
        const currentSnapshot = await adapter.getSnapshot();
        const currentBaseline = codec.latestBaseline();
        events.length = 0;
        expect(settled).not.toHaveBeenCalled();
        expect(ws.close).not.toHaveBeenCalled();
        expect(leaseClose).not.toHaveBeenCalled();
        expect(baseline.free).not.toHaveBeenCalled();

        const completion = draftFrame("Delta", {
          type: "StateUpdate", command_id: commandId,
          data: { state: matchState("owned-retired-reply"), events: [{ marker: "owned-retired-reply" }], full_key: FULL_KEY },
        });
        ws.dispatchSynthetic("message", completion);
        await expect(claimed).resolves.toMatchObject({ events: [{ marker: "owned-retired-reply" }] });
        const retiredFinalBaseline = codec.latestBaseline();
        expect.soft(ws.close).toHaveBeenCalledOnce();
        expect.soft(leaseClose).toHaveBeenCalledOnce();
        expect.soft(retiredFinalBaseline.free).toHaveBeenCalledOnce();
        expect(await adapter.getSnapshot()).toEqual(currentSnapshot);
        expect(currentBaseline.free).not.toHaveBeenCalled();
        expect(events).not.toContainEqual(expect.objectContaining({ type: "gameStateUpdated" }));

        const successor = adapter.submitAction({ type: "PassPriority" }, 0);
        const successorSettled = vi.fn();
        void successor.then(successorSettled, successorSettled);
        ws.dispatchSynthetic("message", completion);
        await drainArt();
        expect(successorSettled).not.toHaveBeenCalled();
        expect(await adapter.getSnapshot()).toEqual(currentSnapshot);
        replacement.ws.dispatchSynthetic("message", draftFrame("Delta", {
          type: "StateUpdate", command_id: lastSubmissionCommandId(replacement.ws),
          data: { state: matchState("current-completion"), events: [{ marker: "current-completion" }], full_key: FULL_KEY },
        }));
        await expect(successor).resolves.toMatchObject({ events: [{ marker: "current-completion" }] });
        adapter.dispose();
        expect(leaseClose).toHaveBeenCalledOnce();
        expect(ws.close).toHaveBeenCalledOnce();
      } finally {
        adapter.dispose();
        codec.runtime.dispose();
      }
    },
  );

  it.each([
    ["create", "success"], ["join", "success"], ["create", "failure"], ["join", "failure"],
  ] as const)(
    "keeps A's request ownership while %s adopts a fresh draft with setup %s",
    async (kind, outcome) => {
      const { adapter, ws, provider, codec, leaseClose } = await startRuntimeDraft();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        await enterCodecMatch(ws, events);
        const priorSnapshot = await adapter.getSnapshot();
        const command = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
        const commandId = lastSubmissionCommandId(ws);
        const candidateSession = await codec.provider();
        if (!candidateSession) throw new Error("No fresh draft codec lease");
        const candidateClose = vi.spyOn(candidateSession, "close");
        provider.mockResolvedValueOnce(candidateSession);
        const initialized = trackRejection(kind === "create" ? adapter.createDraft({
          displayName: "Fresh host", setCodes: ["TST"], kind: "Premier", public: false,
          tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
        }) : adapter.joinDraft("NEXT12", "Fresh guest"));
        await drainArt();
        const candidate = MockWebSocket.last!;
        const hello = vi.fn();
        let helloSnapshot: (() => Promise<unknown>) | undefined;
        const off = adapter.onEvent((event) => {
          if (event.type !== "serverHello") return;
          hello();
          helloSnapshot = trackRejection(adapter.getSnapshot());
          expect(adapter.currentPhase).toBe("lobby");
          expect(adapter.currentDraftView).toBeNull();
          expect(adapter.currentMatchId).toBeNull();
          expect(adapter.gameCode).toBeNull();
          expect(adapter.playerId).toBeNull();
        });
        if (outcome === "failure") candidate.send.mockImplementation((raw: string) => {
          const frame: { type: string } = JSON.parse(raw);
          if (frame.type === (kind === "create" ? "CreateDraftWithSettings" : "JoinDraftWithPassword")) {
            throw new Error("Fresh draft setup failed");
          }
        });
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await drainArt();
        off();
        if (outcome === "failure") {
          expect(await initialized()).toMatchObject({ code: "WS_CLOSED", message: "Failed to send setup frame" });
          expect(hello).not.toHaveBeenCalled();
          expect(candidateClose).toHaveBeenCalledOnce();
          expect(await adapter.getSnapshot()).toEqual(priorSnapshot);
          expect(adapter.currentPhase).toBe("match");
          expect(adapter.currentMatchId).toBe("r1-t0");
          expect(adapter.gameCode).toBe(FULL_KEY.game_code);
        } else {
          expect(hello).toHaveBeenCalledOnce();
          expect(await helloSnapshot!()).toMatchObject({ message: "No game state available" });
          expect(await initialized()).toBe("never settled");
          candidate.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
        }
        expect(await command()).toBe("never settled");
        expect(leaseClose).not.toHaveBeenCalled();
        ws.dispatchSynthetic("message", draftFrame("Delta", {
          type: "StateUpdate", command_id: commandId,
          data: { state: matchState("A-owned-after-fresh-draft"), events: [{ marker: "A-owned-after-fresh-draft" }], full_key: FULL_KEY },
        }));
        expect(await command()).toMatchObject({ resolvedWith: { events: [{ marker: "A-owned-after-fresh-draft" }] } });
        if (outcome === "failure") {
          expect(leaseClose).not.toHaveBeenCalled();
          expect(adapter.currentPhase).toBe("match");
          await completeDraftCommand(adapter, ws, "A-still-current", "codec");
          return;
        }
        expect(leaseClose).toHaveBeenCalledOnce();
        expect(codec.latestBaseline().free).toHaveBeenCalledOnce();
        await expect(adapter.getSnapshot()).rejects.toMatchObject({ message: "No game state available" });
        const credentials = { draft_code: "NEXT12", player_token: "next-draft-token", seat_index: 1 };
        const view = createMockDraftView({ status: "Lobby" });
        if (kind === "create") answerCreated(candidate, credentials);
        else answerJoined(candidate, view, credentials);
        expect(await initialized()).toMatchObject({ resolvedWith: kind === "create" ? undefined : view });
        await expect(adapter.submitAction({ type: "PassPriority" }, 0)).rejects.toMatchObject({ code: "PHASE_ERROR" });
        const decision = trackRejection(adapter.submitSharedStackDecision(0, "Take"));
        expect(candidate.send).toHaveBeenCalledWith(JSON.stringify({
          type: "DraftAction", data: {
            draft_code: "NEXT12", action: { type: "SharedStackDecision", data: { seat: 1, pile: 0, decision: "Take" } },
            request_id: sentRequestId(candidate, "DraftAction"),
          },
        }));
        answerRejected(candidate, "DraftAction", "invalid transition from Lobby: SharedStackDecision");
        expect(await decision()).toMatchObject({ code: "ACTION_REJECTED" });
        const reattached = await replaceRuntimeSocket(adapter, provider, codec.provider, candidate);
        expect(reattached.ws.send).toHaveBeenCalledWith(JSON.stringify({
          type: "ReconnectDraft", data: {
            draft_code: "NEXT12", player_token: "next-draft-token", request_id: sentRequestId(reattached.ws, "ReconnectDraft"),
          },
        }));
      } finally {
        adapter.dispose();
        codec.runtime.dispose();
      }
    },
  );

  it.each(["StateUpdate", "ActionNoOp", "ActionRejected", "ActionFailed", "StateWithheld"] as const)(
    "does not let a different B match's %s consume A's legacy command",
    async (type) => {
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session, false);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        await enterCodecMatch(ws, events);
        const command = trackRejection(adapter.submitAction({ type: "PassPriority" }, 0));
        expect(lastSubmissionCommandId(ws)).toBeUndefined();
        const { replacement } = await replaceSocket(adapter, provider, ws);
        const nextKey = { game_code: "GAME02", generation: 8 };
        receive(replacement, "DraftMatchStart", {
          match_id: "r2-t0", round: 2, game_code: nextKey.game_code, full_key: nextKey,
          player_token: "next-match-token", your_player: 1, opponent_name: "Next opponent", opponent_player: 0,
        });
        replacement.dispatchSynthetic("message", draftFrame("Full", {
          type: "GameStarted", data: { state: matchState("B-start"), your_player: 1, full_key: nextKey },
        }));
        await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
          type: "gameStateUpdated", state: expect.objectContaining({ label: "B-start" }),
        })));
        events.length = 0;
        const completion = {
          type,
          data: {
            state: matchState("B-completion"), events: [{ marker: "B-completion" }], full_key: nextKey,
            withheld: { type: "StateUpdate" }, reason: "B withheld", message: "B failed",
          },
        };
        replacement.dispatchSynthetic("message", type === "StateUpdate" ? draftFrame("Full", completion) : JSON.stringify(completion));
        expect(await command()).toBe("never settled");
        expect(events).not.toContainEqual({ type: "actionPendingChanged", pending: false });
        const currentSnapshot = await adapter.getSnapshot();
        ws.dispatchSynthetic("message", draftFrame("Delta", {
          type: "StateUpdate",
          data: { state: matchState("A-completion"), events: [{ marker: "A-completion" }], full_key: FULL_KEY },
        }));
        expect(await command()).toMatchObject({ resolvedWith: { events: [{ marker: "A-completion" }] } });
        expect(await adapter.getSnapshot()).toEqual(currentSnapshot);
        expect(session.close).toHaveBeenCalledOnce();
      } finally {
        adapter.dispose();
      }
    },
  );

  it.each(["before bootstrap", "after bootstrap"] as const)(
    "settles an A-owned command after a different B match starts %s without borrowing B's key or snapshot",
    async (timing) => {
      const { adapter, ws, provider, codec, leaseClose } = await startRuntimeDraft();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      const nextKey = { game_code: "GAME02", generation: FULL_KEY.generation + 1 };
      try {
        await enterCodecMatch(ws, events);
        const originalBaseline = codec.latestBaseline();
        const command = adapter.submitAction({ type: "PassPriority" }, 0);
        const settled = vi.fn();
        void command.then(settled, settled);
        const observed = trackRejection(command);
        const commandId = lastSubmissionCommandId(ws);
        const replacement = await replaceRuntimeSocket(adapter, provider, codec.provider, ws);
        const currentView = createMockDraftView({ status: "MatchInProgress", current_round: 2 });
        await receiveDraftView(adapter, replacement.ws, currentView);
        receive(replacement.ws, "DraftMatchStart", {
          match_id: "r2-t0", round: 2, game_code: nextKey.game_code, full_key: nextKey,
          player_token: "next-match-draft-token", your_player: 1, opponent_name: "Next opponent", opponent_player: 0,
        });
        await drainArt();
        await expect(adapter.getSnapshot()).rejects.toMatchObject({ message: "No game state available" });
        const bootstrap = async () => {
          replacement.ws.dispatchSynthetic("message", draftFrame("Full", {
            type: "GameStarted",
            data: { state: matchState("next-match-start"), your_player: 1, full_key: nextKey },
          }));
          await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
            type: "gameStateUpdated", state: expect.objectContaining({ label: "next-match-start" }),
          })));
        };
        if (timing === "after bootstrap") await bootstrap();
        const currentSnapshot = timing === "after bootstrap" ? await adapter.getSnapshot() : null;
        events.length = 0;

        // Even the currently accepted B key cannot consume A's command. Prove
        // the frame reached the real runtime, rather than a transport fence.
        const decodedBefore = codec.engine.state_codec_decode.mock.calls.length;
        ws.dispatchSynthetic("message", draftFrame("Delta", {
          type: "StateUpdate", command_id: commandId,
          data: { state: matchState("wrong-owner-key"), events: [{ marker: "wrong-owner-key" }], full_key: nextKey },
        }));
        await vi.waitFor(() => expect(codec.engine.state_codec_decode.mock.calls.length).toBeGreaterThan(decodedBefore));
        expect(await observed()).toBe("never settled");
        expect(settled).not.toHaveBeenCalled();
        expect(leaseClose).not.toHaveBeenCalled();

        ws.dispatchSynthetic("message", draftFrame("Delta", {
          type: "StateUpdate", command_id: commandId,
          data: { state: matchState("old-match-completion"), events: [{ marker: "old-match-completion" }], full_key: FULL_KEY },
        }));
        expect(await observed()).toMatchObject({ resolvedWith: { events: [{ marker: "old-match-completion" }] } });
        expect(settled).toHaveBeenCalledOnce();
        const finalRetiredBaseline = codec.latestBaseline();
        expect(ws.close).toHaveBeenCalledOnce();
        expect(leaseClose).toHaveBeenCalledOnce();
        expect(originalBaseline.free).toHaveBeenCalledOnce();
        expect(finalRetiredBaseline.free).toHaveBeenCalledOnce();
        if (currentSnapshot) expect(await adapter.getSnapshot()).toEqual(currentSnapshot);
        else await expect(adapter.getSnapshot()).rejects.toMatchObject({ message: "No game state available" });
        expect(adapter.currentDraftView).toEqual(currentView);
        expect(adapter.currentPhase).toBe("match");
        expect(adapter.currentMatchId).toBe("r2-t0");
        expect(adapter.gameCode).toBe(nextKey.game_code);
        expect(adapter.playerId).toBe(1);
        expect(events).not.toContainEqual(expect.objectContaining({ type: "gameStateUpdated" }));
        if (!currentSnapshot) await bootstrap();

        const next = adapter.submitAction({ type: "PassPriority" }, 1);
        const nextObserved = trackRejection(next);
        const nextId = lastSubmissionCommandId(replacement.ws);
        replacement.ws.dispatchSynthetic("message", draftFrame("Full", {
          type: "StateUpdate", command_id: nextId,
          data: { state: matchState("wrong-old-key"), events: [], full_key: FULL_KEY },
        }));
        expect(await nextObserved()).toBe("never settled");
        replacement.ws.dispatchSynthetic("message", draftFrame("Full", {
          type: "StateUpdate", command_id: nextId,
          data: { state: matchState("next-match-completion"), events: [{ marker: "next-match-completion" }], full_key: nextKey },
        }));
        expect(await nextObserved()).toMatchObject({ resolvedWith: { events: [{ marker: "next-match-completion" }] } });
        const reattached = await replaceRuntimeSocket(adapter, provider, codec.provider, replacement.ws);
        expect(reattached.ws.send).toHaveBeenCalledWith(JSON.stringify({
          type: "ReconnectDraft", data: {
            draft_code: "ABCD12", player_token: "next-match-draft-token",
            request_id: sentRequestId(reattached.ws, "ReconnectDraft"),
          },
        }));
        expect(settled).toHaveBeenCalledOnce();
      } finally {
        adapter.dispose();
        codec.runtime.dispose();
      }
    },
  );

  it.each(["an unsolicited DraftStateUpdate", "a Joined result for its id"] as const)(
    "settles an accepted retained pick on its own Applied after %s, without replacing B's authority",
    async (type) => {
      const { adapter, ws, provider, codec, leaseClose } = await startRuntimeDraft();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        await enterCodecMatch(ws, events);
        const baseline = codec.latestBaseline();
        const card = cutoverCard("owned-retired-pick");
        const nextCard = cutoverCard("replacement-next-pick");
        await receiveDraftView(adapter, ws, createMockDraftView({
          current_pack: [card], required_pick_count: 1,
        }));
        const pick = adapter.submitPick([card.instance_id]);
        const settled = vi.fn();
        void pick.then(settled, settled);
        const replacementSession = await codec.provider();
        if (!replacementSession) throw new Error("The runtime did not open the next draft's codec lease");
        const replacementLeaseClose = vi.spyOn(replacementSession, "close");
        provider.mockResolvedValueOnce(replacementSession);
        const created = adapter.createDraft({
          displayName: "Alice", setCodes: ["MKM"], kind: "Premier", public: true,
          tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
        });
        await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(ws));
        const replacement = { ws: MockWebSocket.last!, leaseClose: replacementLeaseClose };
        replacement.ws.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(replacement.ws.send).toHaveBeenCalledWith(
          expect.stringContaining('"type":"CreateDraftWithSettings"')));
        replacement.ws.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
        answerCreated(replacement.ws, {
          draft_code: "NEXT12", player_token: "next-draft-token", seat_index: 1,
        });
        await created;
        const current = createMockDraftView({
          pick_number: 12, current_pack: [nextCard], required_pick_count: 1,
        });
        await receiveDraftView(adapter, replacement.ws, current);
        expect(ws.close).not.toHaveBeenCalled();
        expect(leaseClose).not.toHaveBeenCalled();
        expect(baseline.free).not.toHaveBeenCalled();
        events.length = 0;
        const selected = createMockDraftView({ status: "Deckbuilding", pool: [card] });
        // Neither frame is the pick's result: the retired socket's broadcast
        // returns at its filter, and a result of another kind owns nothing.
        if (type === "an unsolicited DraftStateUpdate") {
          receive(ws, "DraftStateUpdate", { view: selected });
        } else {
          acceptCommand(ws, "DraftAction", {
            type: "Joined",
            data: { draft_code: "ABCD12", player_token: "match-draft-token", seat_index: 0, view: selected },
          });
        }
        await drainArt();
        expect(settled).not.toHaveBeenCalled();
        answerApplied(ws, selected);
        await expect(pick).resolves.toEqual(selected);
        expect(settled).toHaveBeenCalledOnce();
        expect(ws.close).toHaveBeenCalledOnce();
        expect(leaseClose).toHaveBeenCalledOnce();
        expect(baseline.free).toHaveBeenCalledOnce();
        expect(adapter.currentDraftView).toEqual(current);
        expect(adapter.currentPhase).toBe("drafting");
        expect(events).not.toContainEqual(expect.objectContaining({ type: "draftViewUpdated" }));

        const successor = adapter.submitPick([nextCard.instance_id]);
        expect(JSON.parse(replacement.ws.send.mock.lastCall![0])).toMatchObject({
          type: "DraftAction",
          data: { draft_code: "NEXT12", action: { data: { seat: 1, card_instance_ids: [nextCard.instance_id] } } },
        });
        const next = createMockDraftView({ pool: [nextCard] });
        answerApplied(replacement.ws, next);
        await expect(successor).resolves.toEqual(next);
        const reattached = await replaceRuntimeSocket(adapter, provider, codec.provider, replacement.ws);
        expect(reattached.ws.send).toHaveBeenCalledWith(JSON.stringify({
          type: "ReconnectDraft", data: {
            draft_code: "NEXT12", player_token: "next-draft-token", request_id: sentRequestId(reattached.ws, "ReconnectDraft"),
          },
        }));
        adapter.dispose();
        expect(settled).toHaveBeenCalledOnce();
        expect(ws.close).toHaveBeenCalledOnce();
        expect(leaseClose).toHaveBeenCalledOnce();
      } finally {
        adapter.dispose();
        codec.runtime.dispose();
      }
    },
  );

  it.each(["DraftStateUpdate", "DraftCommandAccepted"] as const)(
    "drains a pre-cutover ordinary A %s after B bootstrap before A rejection without acknowledging or publishing it",
    async (type) => {
      const { adapter, ws, session, provider, transport, codec, leaseClose, createRequestId } = await startRuntimeDraft();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        await enterCodecMatch(ws, events);
        const card = cutoverCard("queued-old-selection");
        const other = cutoverCard("unrelated-same-name-instance");
        const before = createMockDraftView({ current_pack: [card], required_pick_count: 1 });
        await receiveDraftView(adapter, ws, before);
        const pick = adapter.submitPick([card.instance_id]);
        const observed = trackRejection(pick);
        const resolved = vi.fn();
        const rejected = vi.fn();
        void pick.then(resolved, rejected);
        const entered = heldArt<void>();
        const release = heldArt<void>();
        const decode = session.decode.bind(session);
        vi.spyOn(session, "decode").mockImplementationOnce(async (frame) => {
          entered.resolve();
          await release.promise;
          return decode(frame);
        });
        // Pause real StateCodecSocket delivery, then admit an ordinary broadcast
        // while A is still current. Neither the server nor the fixture closes A.
        ws.dispatchSynthetic("message", draftFrame("Full", { type: "Pong" }));
        await entered.promise;
        const delivered = new Promise<void>((resolve) => {
          const socket = transport as OpenPhaseSocketModule.PhaseSocketTransport;
          const listener = (event: MessageEvent<string>) => {
            if (JSON.parse(event.data).type !== type) return;
            socket.removeEventListener("message", listener);
            resolve();
          };
          socket.addEventListener("message", listener);
        });
        const ordinary = createMockDraftView({ status: "Deckbuilding", pick_number: 9, pool: [other] });
        if (type === "DraftStateUpdate") {
          receive(ws, type, { view: ordinary });
        } else {
          // A result no pending command owns: the create was answered long ago.
          receive(ws, type, {
            request_id: createRequestId,
            result: { type: "Joined", data: { draft_code: "RETIRED", player_token: "retired-token", seat_index: 7, view: ordinary } },
          });
        }
        const replacement = await replaceRuntimeSocket(adapter, provider, codec.provider, ws, false);
        const current = createMockDraftView({ ...before, pick_number: 2 });
        answerReconnected(replacement.ws, current);
        await replacement.reconnected;
        expect(await observed()).toBe("never settled");
        expect(ws.close).not.toHaveBeenCalled();
        events.length = 0;
        release.resolve();
        await delivered;
        expect(await observed()).toBe("never settled");
        expect(adapter.currentDraftView).toEqual(current);
        expect(adapter.currentPhase).toBe("drafting");
        expect(events).not.toContainEqual(expect.objectContaining({ type: "draftViewUpdated" }));
        expect(ws.close).not.toHaveBeenCalled();
        expect(leaseClose).not.toHaveBeenCalled();
        const baseline = codec.latestBaseline();
        expect(baseline.free).not.toHaveBeenCalled();
        const reason = "This socket's draft session identity is no longer current";
        answerRejected(ws, "DraftAction", reason);
        await expect(pick).rejects.toMatchObject({ code: "ACTION_REJECTED", message: reason });
        expect(resolved).not.toHaveBeenCalled();
        expect(rejected).toHaveBeenCalledOnce();
        expect(ws.close).toHaveBeenCalledOnce();
        expect(leaseClose).toHaveBeenCalledOnce();
        expect(baseline.free).toHaveBeenCalledOnce();

        const successor = adapter.submitPick([card.instance_id]);
        expect(JSON.parse(replacement.ws.send.mock.lastCall![0])).toMatchObject({
          data: { draft_code: "ABCD12", action: { data: { seat: 0 } } },
        });
        const selected = createMockDraftView({ pool: [card] });
        answerApplied(replacement.ws, selected);
        await expect(successor).resolves.toEqual(selected);
        const reattached = await replaceRuntimeSocket(adapter, provider, codec.provider, replacement.ws);
        expect(reattached.ws.send).toHaveBeenCalledWith(JSON.stringify({
          type: "ReconnectDraft", data: {
            draft_code: "ABCD12", player_token: "match-draft-token", request_id: sentRequestId(reattached.ws, "ReconnectDraft"),
          },
        }));
        adapter.dispose();
        expect(rejected).toHaveBeenCalledOnce();
        expect(ws.close).toHaveBeenCalledOnce();
        expect(leaseClose).toHaveBeenCalledOnce();
      } finally {
        adapter.dispose();
        codec.runtime.dispose();
      }
    },
  );

  it.each(["DraftStateUpdate", "unowned Joined result"] as const)(
    "does not acknowledge a current-source pick from an unrelated %s inventory or counter change",
    async (type) => {
      const { adapter, ws, codec, createRequestId } = await startRuntimeDraft();
      try {
        const card = cutoverCard("current-source-selection");
        const other = cutoverCard("current-source-other-instance");
        const offered = createMockDraftView({ current_pack: [card, other], required_pick_count: 1 });
        await receiveDraftView(adapter, ws, offered);
        const pick = adapter.submitPick([card.instance_id]);
        const observed = trackRejection(pick);
        const unrelated = createMockDraftView({ pick_number: 9, pool: [other] });
        if (type === "DraftStateUpdate") {
          receive(ws, type, { view: unrelated });
        } else {
          receive(ws, "DraftCommandAccepted", {
            request_id: createRequestId,
            result: { type: "Joined", data: { draft_code: "ABCD12", player_token: "tok123", seat_index: 0, view: unrelated } },
          });
        }
        expect(await observed()).toBe("never settled");
        // An unsolicited view is installed; an unowned result installs nothing.
        expect(adapter.currentDraftView).toEqual(type === "DraftStateUpdate" ? unrelated : offered);
        const selected = createMockDraftView({ pool: [other, card] });
        answerApplied(ws, selected);
        await expect(pick).resolves.toEqual(selected);
      } finally {
        adapter.dispose();
        codec.runtime.dispose();
      }
    },
  );

  it.each(["an unsolicited DraftStateUpdate", "a Joined result for its id"] as const)(
    "preserves a retired non-pick reply after %s without installing its authority",
    async (type) => {
      const { adapter, ws, provider, codec, leaseClose } = await startRuntimeDraft();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        const decision = adapter.submitSharedStackDecision(0, "Take");
        const replacement = await replaceRuntimeSocket(adapter, provider, codec.provider, ws, false);
        const current = createMockDraftView({ pick_number: 8 });
        answerReconnected(replacement.ws, current);
        await replacement.reconnected;
        // The decision is answered on its own socket, now retired.
        answerApplied(ws, current);
        await expect(decision).resolves.toEqual(current);
        // Keep a distinct non-pick pending on B while C becomes current, so this
        // assertion exercises B's permitted retired reply rather than late input.
        const pending = adapter.submitSharedStackDecision(1, "Take");
        const next = await replaceRuntimeSocket(adapter, provider, codec.provider, replacement.ws, false);
        events.length = 0;
        const reply = createMockDraftView({ status: "Deckbuilding", pick_number: 3 });
        const settledPending = vi.fn();
        void pending.then(settledPending, settledPending);
        if (type === "an unsolicited DraftStateUpdate") {
          receive(replacement.ws, "DraftStateUpdate", { view: reply });
        } else {
          acceptCommand(replacement.ws, "DraftAction", {
            type: "Joined", data: { draft_code: "RETIRED", player_token: "retired-token", seat_index: 7, view: reply },
          });
        }
        await drainArt();
        expect(settledPending).not.toHaveBeenCalled();
        answerApplied(replacement.ws, reply);
        await expect(pending).resolves.toEqual(reply);
        expect(adapter.currentDraftView).toEqual(current);
        expect(adapter.currentPhase).toBe("drafting");
        expect(events).not.toContainEqual(expect.objectContaining({ type: "draftViewUpdated" }));
        expect(replacement.ws.close).toHaveBeenCalledOnce();
        expect(replacement.leaseClose).toHaveBeenCalledOnce();
        answerReconnected(next.ws, current);
        await next.reconnected;
        expect(next.ws.send).toHaveBeenCalledWith(JSON.stringify({
          type: "ReconnectDraft", data: {
            draft_code: "ABCD12", player_token: "tok123", request_id: sentRequestId(next.ws, "ReconnectDraft"),
          },
        }));
        expect(leaseClose).toHaveBeenCalledOnce();
      } finally {
        adapter.dispose();
        codec.runtime.dispose();
      }
    },
  );

  it.each(["replacement snapshot first", "old rejection first"] as const)(
    "does not acknowledge a rejected old pick across cutover: %s",
    async (order) => {
      const { adapter, ws, provider, codec, leaseClose } = await startRuntimeDraft();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        await enterCodecMatch(ws, events);
        const baseline = codec.latestBaseline();
        const card = cutoverCard("cutover-rejected");
        const unchanged = createMockDraftView({ current_pack: [card], required_pick_count: 1 });
        await receiveDraftView(adapter, ws, unchanged);
        const pick = adapter.submitPick([card.instance_id]);
        const observed = trackRejection(pick);
        const resolved = vi.fn();
        const rejected = vi.fn();
        void pick.then(resolved, rejected);
        const replacement = await replaceRuntimeSocket(adapter, provider, codec.provider, ws, false);
        const reason = "This socket's draft session identity is no longer current";
        if (order === "replacement snapshot first") {
          answerReconnected(replacement.ws, unchanged);
          await replacement.reconnected;
          expect(await observed()).toBe("never settled");
          expect(ws.close).not.toHaveBeenCalled();
          expect(leaseClose).not.toHaveBeenCalled();
          expect(baseline.free).not.toHaveBeenCalled();
        }
        answerRejected(ws, "DraftAction", reason);
        await expect(pick).rejects.toMatchObject({ code: "ACTION_REJECTED", message: reason });
        if (order === "old rejection first") {
          answerReconnected(replacement.ws, unchanged);
          await replacement.reconnected;
        }
        expect(resolved).not.toHaveBeenCalled();
        expect(rejected).toHaveBeenCalledOnce();
        expect(ws.close).toHaveBeenCalledOnce();
        expect(leaseClose).toHaveBeenCalledOnce();
        expect(baseline.free).toHaveBeenCalledOnce();
        expect(adapter.currentDraftView).toEqual(unchanged);

        const successor = adapter.submitPick([card.instance_id]);
        const selected = createMockDraftView({ pool: [card] });
        answerApplied(replacement.ws, selected);
        await expect(successor).resolves.toEqual(selected);
        adapter.dispose();
        expect(rejected).toHaveBeenCalledOnce();
        expect(ws.close).toHaveBeenCalledOnce();
        expect(leaseClose).toHaveBeenCalledOnce();
        expect(replacement.leaseClose).toHaveBeenCalledOnce();
      } finally {
        adapter.dispose();
        codec.runtime.dispose();
      }
    },
  );

  it("acknowledges an accepted old pick by its own result, not the replacement bootstrap, before its delayed broadcast", async () => {
    const { adapter, ws, provider, codec, leaseClose } = await startRuntimeDraft();
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    try {
      await enterCodecMatch(ws, events);
      const baseline = codec.latestBaseline();
      const card = cutoverCard("cutover-accepted");
      await receiveDraftView(adapter, ws, createMockDraftView({
        current_pack: [card], required_pick_count: 1,
      }));
      const pick = adapter.submitPick([card.instance_id]);
      const settled = vi.fn();
      void pick.then(settled, settled);
      const replacement = await replaceRuntimeSocket(adapter, provider, codec.provider, ws, false);
      expect(ws.close).not.toHaveBeenCalled();
      // A mutates before B replaces its sender. B's bootstrap therefore already
      // contains the selection, yet it is not the pick's answer: only the
      // pick's own result on A is.
      const selected = createMockDraftView({ pool: [card] });
      answerReconnected(replacement.ws, selected);
      await replacement.reconnected;
      await drainArt();
      expect(settled).not.toHaveBeenCalled();
      answerApplied(ws, selected);
      await expect(pick).resolves.toEqual(selected);
      expect(settled).toHaveBeenCalledOnce();
      expect(ws.close).toHaveBeenCalledOnce();
      expect(leaseClose).toHaveBeenCalledOnce();
      expect(baseline.free).toHaveBeenCalledOnce();
      await receiveDraftView(adapter, replacement.ws, selected);
      expect(settled).toHaveBeenCalledOnce();
      expect(adapter.currentDraftView).toEqual(selected);
      const nextCard = cutoverCard("cutover-next");
      await receiveDraftView(adapter, replacement.ws, createMockDraftView({
        ...selected, current_pack: [nextCard], required_pick_count: 1,
      }));
      const successor = adapter.submitPick(["cutover-next"]);
      const next = createMockDraftView({ pool: [card, cutoverCard("cutover-next")] });
      answerApplied(replacement.ws, next);
      await expect(successor).resolves.toEqual(next);
      adapter.dispose();
      expect(leaseClose).toHaveBeenCalledOnce();
      expect(replacement.leaseClose).toHaveBeenCalledOnce();
    } finally {
      adapter.dispose();
      codec.runtime.dispose();
    }
  });

  it("does not complete an old pick from matching inventory after creating and reconnecting a different draft", async () => {
    const { adapter, ws, provider, codec, leaseClose } = await startRuntimeDraft();
    try {
      const card = cutoverCard("same-instance-id-in-another-draft");
      await receiveDraftView(adapter, ws, createMockDraftView({
        current_pack: [card], required_pick_count: 1,
      }));
      const pick = adapter.submitPick([card.instance_id]);
      const observed = trackRejection(pick);
      const newSession = await codec.provider();
      if (!newSession) throw new Error("The runtime did not open the new draft's codec lease");
      provider.mockResolvedValueOnce(newSession);
      const creating = adapter.createDraft({
        displayName: "Alice", setCodes: ["MKM"], kind: "Premier", public: true,
        tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
      });
      void creating.catch(() => undefined);
      await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(ws));
      const newDraft = MockWebSocket.last!;
      expect(newDraft).not.toBe(ws);
      newDraft.dispatchSynthetic("message", CODEC_SERVER_HELLO);
      await vi.waitFor(() => expect(newDraft.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"CreateDraftWithSettings"')));
      newDraft.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
      answerCreated(newDraft, {
        draft_code: "NEXT12", player_token: "new-draft-token", seat_index: 0,
      });
      await creating;
      const replacement = await replaceRuntimeSocket(adapter, provider, codec.provider, newDraft, false);
      answerReconnected(replacement.ws, createMockDraftView({ pool: [card] }));
      await replacement.reconnected;
      expect(await observed()).toBe("never settled");
      expect(ws.close).not.toHaveBeenCalled();
      expect(leaseClose).not.toHaveBeenCalled();
      answerRejected(ws, "DraftAction", "original draft pick rejected");
      await expect(pick).rejects.toMatchObject({ message: "original draft pick rejected" });
      expect(ws.close).toHaveBeenCalledOnce();
      expect(leaseClose).toHaveBeenCalledOnce();
    } finally {
      adapter.dispose();
      codec.runtime.dispose();
    }
  });

  it("isolates replacement rejection from the old pick and late old rejection/errors from its successor until the final preview releases A", async () => {
    const { adapter, ws, provider, codec, leaseClose } = await startRuntimeDraft();
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    try {
      await enterCodecMatch(ws, events);
      const baseline = codec.latestBaseline();
      const preview = adapter.previewManaPayment({ type: "PassPriority" }, 0);
      const previewObserved = trackRejection(preview);
      const previewFrame = ws.send.mock.calls
        .map(([raw]) => JSON.parse(raw as string) as { type: string; data: { request_id: number } })
        .find((frame) => frame.type === "PreviewManaPayment")!;
      const card = cutoverCard("source-scoped-pick");
      const before = createMockDraftView({ current_pack: [card], required_pick_count: 1 });
      await receiveDraftView(adapter, ws, before);
      const pick = adapter.submitPick([card.instance_id]);
      const observed = trackRejection(pick);
      const settled = vi.fn();
      void pick.then(settled, settled);
      // Synthetic: the helper adopts the replacement on a stand-in
      // DraftMatchStart, which the server sends only to a seat's installed socket.
      const replacement = await replaceRuntimeSocket(adapter, provider, codec.provider, ws, false);
      answerRejected(replacement.ws, "ReconnectDraft", "Invalid player token");
      await expect(replacement.reconnected).rejects.toMatchObject({ message: "Invalid player token" });
      expect(await observed()).toBe("never settled");
      // Synthetic: a refused reattach installs no sender, so the server routes
      // this socket no view; this one shows that a view there settles no pick.
      await receiveDraftView(adapter, replacement.ws, before);
      expect(await observed()).toBe("never settled");
      answerRejected(ws, "DraftAction", "old pick rejected");
      await expect(pick).rejects.toMatchObject({ message: "old pick rejected" });
      expect(settled).toHaveBeenCalledOnce();
      expect(ws.close).not.toHaveBeenCalled();
      expect(leaseClose).not.toHaveBeenCalled();
      expect(baseline.free).not.toHaveBeenCalled();

      const successor = adapter.submitPick([card.instance_id]);
      const successorObserved = trackRejection(successor);
      // The old pick's id again: it owns nothing now.
      answerRejected(ws, "DraftAction", "late old rejection");
      ws.onerror?.();
      expect(await successorObserved()).toBe("never settled");
      // Synthetic: this socket's reattach was refused, so it holds no seat and
      // the server refuses its pick; this answer shows the successor owns it.
      const selected = createMockDraftView({ pool: [card] });
      answerApplied(replacement.ws, selected);
      await expect(successor).resolves.toEqual(selected);
      receive(ws, "ManaPaymentPreview", {
        request_id: previewFrame.data.request_id, source_ids: [7],
      });
      await expect(preview).resolves.toEqual([7]);
      expect(await previewObserved()).toEqual({ resolvedWith: [7] });
      expect(settled).toHaveBeenCalledOnce();
      expect(ws.close).toHaveBeenCalledOnce();
      expect(leaseClose).toHaveBeenCalledOnce();
      expect(baseline.free).toHaveBeenCalledOnce();
      adapter.dispose();
      expect(leaseClose).toHaveBeenCalledOnce();
      expect(replacement.leaseClose).toHaveBeenCalledOnce();
    } finally {
      adapter.dispose();
      codec.runtime.dispose();
    }
  });

  it.each(["is answered", "is closed"] as const)(
    "settles a command claimed before reconnectDraft replaced the socket when the retired socket %s",
    async (how) => {
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);

      const claimed = trackRejection(adapter.submitAction({ type: "PassPriority" } as GameAction, 0));
      const claimedId = lastSubmissionCommandId(ws);
      const { replacement } = await replaceSocket(adapter, provider, ws);
      // Reach guard: the replacement is current, yet the claimed command is
      // still in flight, so a second submission is refused.
      await expect(adapter.submitAction({ type: "PassPriority" } as GameAction, 0)).rejects
        .toMatchObject({ code: "ACTION_NOT_SENT" });
      events.length = 0;

      if (how === "is answered") {
        ws.dispatchSynthetic("message", draftFrame("Delta", {
          type: "StateUpdate", command_id: claimedId,
          data: { state: matchState("retired-answer"), events: [{ marker: "retired-answer" }], full_key: FULL_KEY },
        }));
        await expect(claimed()).resolves.toMatchObject({
          resolvedWith: { events: [{ marker: "retired-answer" }] },
        });
        // The retired socket never replaces the replacement's state.
        expect(events).not.toContainEqual(expect.objectContaining({ type: "gameStateUpdated" }));
      } else {
        ws.dispatchSynthetic("close");
        await expect(claimed()).resolves.toMatchObject({
          code: "WS_CLOSED", message: "Connection closed during action", recoverable: true,
        });
      }
      expect(events).toContainEqual({ type: "actionPendingChanged", pending: false });

      // The slot is free again: the replacement can carry the next command.
      await enterCodecMatch(replacement, events);
      void adapter.submitAction({ type: "PassPriority" } as GameAction, 0).catch(() => undefined);
      await vi.waitFor(() => expect(submissionTypes(replacement)).toHaveLength(1));
      adapter.dispose();
    },
  );

  describe("snapshot paired with a retired socket's answer", () => {
    const passPriority = { type: "PassPriority" } as GameAction;
    const labelOf = async (adapter: ServerDraftAdapter) =>
      (await adapter.getSnapshot()).state as unknown as { label: string };

    it("caches the retired reply's state before the command resolves while the replacement has delivered none", async () => {
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);

      const claimed = adapter.submitAction(passPriority, 0);
      const observed = trackRejection(claimed);
      const claimedId = lastSubmissionCommandId(ws);
      await replaceSocket(adapter, provider, ws);
      // Reach guard: the replacement delivered no game state, so the only
      // snapshot is still the retired socket's earlier one.
      expect(await labelOf(adapter)).toMatchObject({ label: "accepted-update" });
      events.length = 0;

      ws.dispatchSynthetic("message", draftFrame("Delta", {
        type: "StateUpdate", command_id: claimedId,
        data: {
          state: matchState("retired-answer"), events: [{ marker: "retired-answer" }],
          legal_actions: [passPriority], full_key: FULL_KEY,
        },
      }));
      // The caller reads the snapshot in the same turn the command resolves.
      const result = await claimed;
      expect(result.events).toEqual([{ marker: "retired-answer" }]);
      expect(await labelOf(adapter)).toMatchObject({ label: "retired-answer" });
      expect((await adapter.getLegalActions()).actions).toEqual([passPriority]);
      // Caching A's answer preserves the caller's read, not B's authority to
      // submit. B must still accept its own GameStarted before new game work.
      await expect(adapter.submitAction(passPriority, 0)).rejects.toMatchObject({ code: "ACTION_NOT_SENT" });
      await expect(adapter.previewManaPayment(passPriority, 0)).rejects.toMatchObject({ code: "ACTION_NOT_SENT" });
      expect(await observed()).toMatchObject({ resolvedWith: { events: [{ marker: "retired-answer" }] } });
      // The retired socket still never delivers game state.
      expect(events).toContainEqual({ type: "actionPendingChanged", pending: false });
      expect(events).not.toContainEqual(expect.objectContaining({ type: "gameStateUpdated" }));
      adapter.dispose();
    });

    it("keeps the replacement's own state when the retired reply arrives after it", async () => {
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);

      const claimed = adapter.submitAction(passPriority, 0);
      const claimedId = lastSubmissionCommandId(ws);
      const { replacement } = await replaceSocket(adapter, provider, ws);
      await enterCodecMatch(replacement, events);
      replacement.dispatchSynthetic("message", draftFrame("Delta", {
        type: "StateUpdate",
        data: { state: matchState("replacement-own"), events: [], full_key: FULL_KEY },
      }));
      await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
        type: "gameStateUpdated", state: expect.objectContaining({ label: "replacement-own" }),
      })));
      // Reach guard: the replacement owns the snapshot before the retired reply.
      expect(await labelOf(adapter)).toMatchObject({ label: "replacement-own" });
      events.length = 0;

      ws.dispatchSynthetic("message", draftFrame("Delta", {
        type: "StateUpdate", command_id: claimedId,
        data: { state: matchState("retired-answer"), events: [{ marker: "retired-answer" }], full_key: FULL_KEY },
      }));
      const result = await claimed;
      // The command still resolves with the retired reply's events, positively
      // proving the frame was processed, yet the snapshot does not roll back.
      expect(result.events).toEqual([{ marker: "retired-answer" }]);
      expect(await labelOf(adapter)).toMatchObject({ label: "replacement-own" });
      expect(events).toContainEqual({ type: "actionPendingChanged", pending: false });
      expect(events).not.toContainEqual(expect.objectContaining({ type: "gameStateUpdated" }));
      adapter.dispose();
    });

    it.each([
      { retired: 6, stale: true },
      { retired: 8, stale: false },
    ])("answers the retired socket's command with its reply at $retired as stale=$stale when the replacement's board is at 8", async ({ retired, stale }) => {
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);

      const claimed = adapter.submitAction(passPriority, 0);
      const claimedId = lastSubmissionCommandId(ws);
      const { replacement } = await replaceSocket(adapter, provider, ws);
      await enterCodecMatch(replacement, events);
      replacement.dispatchSynthetic("message", draftFrame("Delta", {
        type: "StateUpdate",
        data: { state: matchState("replacement-own"), events: [], full_key: FULL_KEY, state_revision: 8 },
      }));
      await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
        type: "gameStateUpdated", state: expect.objectContaining({ label: "replacement-own" }),
      })));

      ws.dispatchSynthetic("message", draftFrame("Delta", {
        type: "StateUpdate", command_id: claimedId,
        data: { state: matchState("retired-answer"), events: [{ marker: "retired-answer" }], full_key: FULL_KEY, state_revision: retired },
      }));
      const result = await claimed;
      expect(result.events).toEqual([{ marker: "retired-answer" }]);
      // A reply older than the replacement's board is not applied and is not the command's pair.
      expect(result.delivery).toBe(stale ? "advanced" : undefined);
      expect(result.stale).toBe(stale ? true : undefined);
      expect(await labelOf(adapter)).toMatchObject({ label: "replacement-own" });
      adapter.dispose();
    });

    it("lets the replacement's later state supersede the retired reply's cached state", async () => {
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);

      const claimed = adapter.submitAction(passPriority, 0);
      const claimedId = lastSubmissionCommandId(ws);
      const { replacement } = await replaceSocket(adapter, provider, ws);
      ws.dispatchSynthetic("message", draftFrame("Delta", {
        type: "StateUpdate", command_id: claimedId,
        data: { state: matchState("retired-answer"), events: [{ marker: "retired-answer" }], full_key: FULL_KEY },
      }));
      await claimed;
      // Reach guard: the retired reply's state was cached.
      expect(await labelOf(adapter)).toMatchObject({ label: "retired-answer" });
      events.length = 0;

      await enterCodecMatch(replacement, events);
      expect(await labelOf(adapter)).toMatchObject({ label: "accepted-update" });
      replacement.dispatchSynthetic("message", draftFrame("Delta", {
        type: "StateUpdate",
        data: { state: matchState("replacement-newer"), events: [{ marker: "newer" }], full_key: FULL_KEY },
      }));
      await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
        type: "gameStateUpdated",
        state: expect.objectContaining({ label: "replacement-newer" }),
        events: [{ marker: "newer" }],
      })));
      expect(await labelOf(adapter)).toMatchObject({ label: "replacement-newer" });
      adapter.dispose();
    });
  });

  it.each([
    ["omits the Full-session key", undefined],
    ["carries another generation's key", { ...FULL_KEY, generation: FULL_KEY.generation + 1 }],
  ] as const)(
    "leaves a command claimed on the retired socket pending when its completion %s",
    async (_label, fullKey) => {
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);

      const claimed = trackRejection(adapter.submitAction({ type: "PassPriority" } as GameAction, 0));
      const claimedId = lastSubmissionCommandId(ws);
      await replaceSocket(adapter, provider, ws);
      events.length = 0;

      // Reach guard source: the frame is decoded and routed by the retired
      // wrapper (the decoder call count advances) before the identity fence.
      const decodedBefore = session.decode.mock.calls.length;
      ws.dispatchSynthetic("message", draftFrame("Delta", {
        type: "StateUpdate", command_id: claimedId,
        data: { state: matchState("wrong-match"), events: [{ marker: "wrong-match" }], full_key: fullKey },
      }));
      await vi.waitFor(() => expect(session.decode.mock.calls.length).toBeGreaterThan(decodedBefore));
      // Drain the receive queue, then nothing may have settled or been emitted.
      expect(await claimed()).toBe("never settled");
      expect(events).not.toContainEqual({ type: "actionPendingChanged", pending: false });
      expect(events).not.toContainEqual(expect.objectContaining({ type: "gameStateUpdated" }));

      // Positive control: a completion carrying the accepted key still settles
      // the same command, with its own payload and not the rejected frame's.
      ws.dispatchSynthetic("message", draftFrame("Delta", {
        type: "StateUpdate", command_id: claimedId,
        data: { state: matchState("right-match"), events: [{ marker: "right-match" }], full_key: FULL_KEY },
      }));
      await expect(claimed()).resolves.toMatchObject({
        resolvedWith: { events: [{ marker: "right-match" }] },
      });
      expect(events).toContainEqual({ type: "actionPendingChanged", pending: false });
      adapter.dispose();
    },
  );

  it("leaves a command claimed on the replacement pending when the retired socket closes", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    const { replacement } = await replaceSocket(adapter, provider, ws);
    await enterCodecMatch(replacement, events);
    events.length = 0;

    const pending = adapter.submitAction({ type: "PassPriority" } as GameAction, 0);
    const observed = trackRejection(pending);
    const commandId = lastSubmissionCommandId(replacement);
    ws.dispatchSynthetic("close");
    // Reach guard: the retired transport's close was processed.
    await vi.waitFor(() => expect(session.close).toHaveBeenCalledOnce());
    expect(events).not.toContainEqual({ type: "actionPendingChanged", pending: false });

    replacement.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate", command_id: commandId,
      data: { state: matchState("own"), events: [], full_key: FULL_KEY },
    }));
    await expect(observed()).resolves.toMatchObject({ resolvedWith: { events: [] } });
    adapter.dispose();
  });

  it("leaves a command claimed on the retired socket pending when the current socket's codec recovers", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);

    const claimed = trackRejection(adapter.submitAction({ type: "PassPriority" } as GameAction, 0));
    const claimedId = lastSubmissionCommandId(ws);
    const { replacement, replacementSession } = await replaceSocket(adapter, provider, ws);
    // Drop the retired socket's state events so the wait below observes the replacement's own GameStarted.
    events.length = 0;
    await enterCodecMatch(replacement, events);
    events.length = 0;

    // The replacement's codec stream rejects a frame: recovery of the CURRENT socket.
    replacementSession.decode.mockImplementationOnce(async () => ({ kind: "resyncRequired" }));
    replacement.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate",
      data: { state: matchState("corrupt"), events: [], full_key: FULL_KEY },
    }));
    await vi.waitFor(() => expect(replacement.send).toHaveBeenCalledWith('{"type":"ResyncState"}'));
    // Reach guard: the recovery gate is set, so the interruption ran.
    await vi.waitFor(() => expect(() => (adapter as unknown as { stateCodec: { assertNotRecovering(): void } }).stateCodec.assertNotRecovering())
      .toThrow());
    // The command belongs to the still-open retired socket: not rejected, not released.
    expect(await claimed()).toBe("never settled");
    expect(events).not.toContainEqual({ type: "actionPendingChanged", pending: false });

    // The retired socket's valid-key completion still settles it.
    ws.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate", command_id: claimedId,
      data: { state: matchState("retired-answer"), events: [{ marker: "retired-answer" }], full_key: FULL_KEY },
    }));
    await expect(claimed()).resolves.toMatchObject({
      resolvedWith: { events: [{ marker: "retired-answer" }] },
    });
    expect(events).toContainEqual({ type: "actionPendingChanged", pending: false });
    adapter.dispose();
  });

  it("still drops a command claimed on the current socket when that socket's codec recovers after a replacement", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    const { replacement, replacementSession } = await replaceSocket(adapter, provider, ws);
    // Drop the retired socket's state events so the wait below observes the replacement's own GameStarted.
    events.length = 0;
    await enterCodecMatch(replacement, events);
    events.length = 0;

    const claimed = trackRejection(adapter.submitAction({ type: "PassPriority" } as GameAction, 0));
    lastSubmissionCommandId(replacement);
    replacementSession.decode.mockImplementationOnce(async () => ({ kind: "resyncRequired" }));
    replacement.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate",
      data: { state: matchState("corrupt"), events: [], full_key: FULL_KEY },
    }));
    await vi.waitFor(() => expect(replacement.send).toHaveBeenCalledWith('{"type":"ResyncState"}'));
    await expect(claimed()).resolves.toMatchObject({
      code: "WS_CLOSED", recoverable: true,
    });
    expect(events).toContainEqual({ type: "actionPendingChanged", pending: false });
    adapter.dispose();
  });

  // A pending preview is owned by the socket it was sent on: a retired socket's
  // close can no longer be answered for its own previews, and must not touch the
  // replacement's.
  const PREVIEW_KINDS = {
    "mana-payment": {
      frameType: "PreviewManaPayment",
      closedMessage: "Connection closed during mana-payment preview",
      start: (adapter: ServerDraftAdapter, _tag: string) =>
        adapter.previewManaPayment({ type: "PassPriority" } as GameAction, 0),
      answer: (target: MockWebSocket, _tag: string) => {
        const calls = target.send.mock.calls
          .map(([raw]) => JSON.parse(raw as string) as { type?: string; data?: { request_id: number } })
          .filter((frame) => frame.type === "PreviewManaPayment");
        receive(target, "ManaPaymentPreview", {
          request_id: calls[calls.length - 1].data!.request_id,
          source_ids: [7],
        });
        return [7];
      },
    },
    interaction: {
      frameType: "PreviewInteraction",
      closedMessage: "Connection closed during interaction preview",
      start: (adapter: ServerDraftAdapter, tag: string) =>
        adapter.previewInteraction({
          requestId: tag as PreviewRequestId,
          interactionId: "interaction-1" as InteractionId,
          response: {
            type: "shortcut",
            data: { decision: { type: "fixed", data: { iterations: 6 } }, pins: [] },
          },
        } satisfies InteractionPreviewRequest, 0),
      answer: (target: MockWebSocket, tag: string) => {
        receive(target, "InteractionPreview", { preview: { requestId: tag } });
        return { requestId: tag };
      },
    },
  } as const;

  it.each(["supersession", "listener throw"] as const)(
    "settles unready game refusals and hello-owned draft work when candidate abandonment follows %s",
    async (abandonment) => {
      const { adapter, ws, provider, codec } = await startRuntimeDraft();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        await enterCodecMatch(ws, events);
        const candidateSession = await codec.provider();
        const replacementSession = await codec.provider();
        if (!candidateSession || !replacementSession) throw new Error("Missing candidate codec leases");
        const candidateLeaseClose = vi.spyOn(candidateSession, "close");
        const replacementLeaseClose = vi.spyOn(replacementSession, "close");
        provider.mockResolvedValueOnce(candidateSession).mockResolvedValueOnce(replacementSession);
        const initSettled = vi.fn();
        const candidateInit = adapter.reconnectDraft();
        void candidateInit.then(initSettled, initSettled);
        await drainArt();
        const candidate = MockWebSocket.last!;
        expect(candidate).not.toBe(ws);
        const actionSettled = vi.fn();
        const manaSettled = vi.fn();
        const interactionSettled = vi.fn();
        const draftSettled = vi.fn();
        let replacementInit: Promise<void> | null = null;
        const off = adapter.onEvent((event) => {
          if (event.type !== "serverHello") return;
          off();
          // Setup permits draft requests, not borrowing A's Full-game key.
          // The draft request still needs source-scoped abandonment cleanup.
          void adapter.submitAction({ type: "PassPriority" }, 0).then(actionSettled, actionSettled);
          void adapter.previewManaPayment({ type: "PassPriority" }, 0).then(manaSettled, manaSettled);
          void PREVIEW_KINDS.interaction.start(adapter, "abandoned-hello-preview")
            .then(interactionSettled, interactionSettled);
          void adapter.submitSharedStackDecision(0, "Take").then(draftSettled, draftSettled);
          if (abandonment === "supersession") {
            replacementInit = adapter.reconnectDraft();
            void replacementInit.catch(() => undefined);
          } else {
            throw new AdapterError("WS_CLOSED", "Hello consumer failed", true);
          }
        });
        candidate.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.send).toHaveBeenCalledWith(
          expect.stringContaining('"type":"ReconnectDraft"'),
        ));
        // The hello listeners run when the candidate's bootstrap adopts it.
        candidate.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
        answerReconnected(candidate, createMockDraftView());
        await drainArt();
        expect(initSettled).toHaveBeenCalledOnce();
        expect(initSettled).toHaveBeenCalledWith(expect.objectContaining({ code: "WS_CLOSED" }));
        for (const settled of [actionSettled, manaSettled, interactionSettled]) {
          expect.soft(settled).toHaveBeenCalledOnce();
          expect.soft(settled).toHaveBeenCalledWith(expect.objectContaining({ code: "ACTION_NOT_SENT" }));
        }
        expect(draftSettled).toHaveBeenCalledExactlyOnceWith(expect.objectContaining({ code: "WS_CLOSED" }));
        expect(candidate.close).toHaveBeenCalledOnce();
        expect(candidateLeaseClose).toHaveBeenCalledOnce();

        if (abandonment === "listener throw") {
          replacementInit = adapter.reconnectDraft();
          void replacementInit.catch(() => undefined);
        }
        if (!replacementInit) throw new Error("No replacement reconnect was started");
        await drainArt();
        const replacement = MockWebSocket.last!;
        expect(replacement).not.toBe(candidate);
        replacement.dispatchSynthetic("message", CODEC_SERVER_HELLO);
        await drainArt();
        replacement.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
        answerReconnected(replacement, createMockDraftView());
        await replacementInit;
        events.length = 0;
        await enterCodecMatch(replacement, events);
        const successor = adapter.submitAction({ type: "PassPriority" }, 0);
        const successorSettled = vi.fn();
        void successor.then(successorSettled, successorSettled);
        const successorPreview = PREVIEW_KINDS.interaction.start(adapter, "abandoned-hello-preview");
        const successorPreviewSettled = vi.fn();
        void successorPreview.then(successorPreviewSettled, successorPreviewSettled);
        expect(submissionTypes(replacement)).toEqual(["Action"]);

        receive(candidate, "ActionFailed", {
          message: "late abandoned failure",
        });
        receive(candidate, "InteractionPreviewFailed", {
          request_id: "abandoned-hello-preview", message: "late abandoned preview",
        });
        await drainArt();
        expect(successorSettled).not.toHaveBeenCalled();
        expect(successorPreviewSettled).not.toHaveBeenCalled();
        expect(replacement.close).not.toHaveBeenCalled();
        expect(replacementLeaseClose).not.toHaveBeenCalled();

        replacement.dispatchSynthetic("message", draftFrame("Delta", {
          type: "StateUpdate", command_id: lastSubmissionCommandId(replacement),
          data: { state: matchState("after-abandoned-hello"), events: [], full_key: FULL_KEY },
        }));
        receive(replacement, "InteractionPreview", { preview: { requestId: "abandoned-hello-preview" } });
        await expect(successor).resolves.toMatchObject({ events: [] });
        await expect(successorPreview).resolves.toMatchObject({ requestId: "abandoned-hello-preview" });
        adapter.dispose();
        expect(candidate.close).toHaveBeenCalledOnce();
        expect(candidateLeaseClose).toHaveBeenCalledOnce();
        expect(replacementLeaseClose).toHaveBeenCalledOnce();
      } finally {
        adapter.dispose();
        codec.runtime.dispose();
      }
    },
  );

  it.each(["mana-payment", "interaction"] as const)(
    "retains a retired attachment through its last %s preview, then frees its runtime baseline",
    async (lastKind) => {
      const { adapter, ws, provider, codec, leaseClose } = await startRuntimeDraft();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        await enterCodecMatch(ws, events);
        const baseline = codec.latestBaseline();
        const mana = PREVIEW_KINDS["mana-payment"].start(adapter, "retired-mana");
        const interaction = PREVIEW_KINDS.interaction.start(adapter, "retired-interaction");
        const manaSettled = vi.fn();
        const interactionSettled = vi.fn();
        void mana.then(manaSettled, manaSettled);
        void interaction.then(interactionSettled, interactionSettled);
        const replacement = await replaceRuntimeSocket(adapter, provider, codec.provider, ws);
        events.length = 0;
        await enterCodecMatch(replacement.ws, events);
        const currentSnapshot = await adapter.getSnapshot();
        const currentBaseline = codec.latestBaseline();
        const command = adapter.submitAction({ type: "PassPriority" }, 0);
        const commandSettled = vi.fn();
        void command.then(commandSettled, commandSettled);
        expect(manaSettled).not.toHaveBeenCalled();
        expect(interactionSettled).not.toHaveBeenCalled();
        expect(ws.close).not.toHaveBeenCalled();
        expect(leaseClose).not.toHaveBeenCalled();
        expect(baseline.free).not.toHaveBeenCalled();

        if (lastKind === "mana-payment") {
          PREVIEW_KINDS.interaction.answer(ws, "retired-interaction");
          await interaction;
        } else {
          PREVIEW_KINDS["mana-payment"].answer(ws, "retired-mana");
          await mana;
        }
        expect(ws.close).not.toHaveBeenCalled();
        expect(leaseClose).not.toHaveBeenCalled();
        expect(baseline.free).not.toHaveBeenCalled();
        expect(commandSettled).not.toHaveBeenCalled();

        PREVIEW_KINDS[lastKind].answer(ws, lastKind === "interaction" ? "retired-interaction" : "retired-mana");
        await expect(mana).resolves.toEqual([7]);
        await expect(interaction).resolves.toMatchObject({ requestId: "retired-interaction" });
        expect.soft(ws.close).toHaveBeenCalledOnce();
        expect.soft(leaseClose).toHaveBeenCalledOnce();
        expect.soft(baseline.free).toHaveBeenCalledOnce();
        expect(replacement.leaseClose).not.toHaveBeenCalled();
        expect(currentBaseline.free).not.toHaveBeenCalled();
        expect(commandSettled).not.toHaveBeenCalled();
        expect(await adapter.getSnapshot()).toEqual(currentSnapshot);

        PREVIEW_KINDS["mana-payment"].answer(ws, "retired-mana");
        PREVIEW_KINDS.interaction.answer(ws, "retired-interaction");
        await drainArt();
        expect(commandSettled).not.toHaveBeenCalled();
        replacement.ws.dispatchSynthetic("message", draftFrame("Delta", {
          type: "StateUpdate", command_id: lastSubmissionCommandId(replacement.ws),
          data: { state: matchState("current-after-previews"), events: [], full_key: FULL_KEY },
        }));
        await expect(command).resolves.toMatchObject({ events: [] });
        adapter.dispose();
        expect(ws.close).toHaveBeenCalledOnce();
        expect(leaseClose).toHaveBeenCalledOnce();
      } finally {
        adapter.dispose();
        codec.runtime.dispose();
      }
    },
  );

  it.each(["answers", "fails"] as const)(
    "keeps reused interaction-preview IDs source-owned when the retired socket %s",
    async (reply) => {
      const { adapter, ws, provider, codec, leaseClose } = await startRuntimeDraft();
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      try {
        await enterCodecMatch(ws, events);
        const baseline = codec.latestBaseline();
        const retired = PREVIEW_KINDS.interaction.start(adapter, "same-preview-id");
        const retiredSettled = vi.fn();
        void retired.then(retiredSettled, retiredSettled);
        const replacement = await replaceRuntimeSocket(adapter, provider, codec.provider, ws);
        events.length = 0;
        await enterCodecMatch(replacement.ws, events);
        const currentBaseline = codec.latestBaseline();
        const current = PREVIEW_KINDS.interaction.start(adapter, "same-preview-id");
        const currentSettled = vi.fn();
        void current.then(currentSettled, currentSettled);

        if (reply === "answers") {
          receive(ws, "InteractionPreview", { preview: { requestId: "same-preview-id", marker: "retired" } });
        } else {
          receive(ws, "InteractionPreviewFailed", { request_id: "same-preview-id", message: "retired preview failed" });
        }
        await drainArt();
        if (reply === "answers") {
          expect(retiredSettled).toHaveBeenCalledWith({ requestId: "same-preview-id", marker: "retired" });
        } else {
          expect(retiredSettled).toHaveBeenCalledWith(expect.objectContaining({
            code: "REQUEST_FAILED", message: "retired preview failed",
          }));
        }
        expect(currentSettled).not.toHaveBeenCalled();
        expect(ws.close).toHaveBeenCalledOnce();
        expect(leaseClose).toHaveBeenCalledOnce();
        expect(baseline.free).toHaveBeenCalledOnce();
        expect(replacement.leaseClose).not.toHaveBeenCalled();
        expect(currentBaseline.free).not.toHaveBeenCalled();

        receive(ws, "InteractionPreviewFailed", { request_id: "same-preview-id", message: "duplicate retired failure" });
        await drainArt();
        expect(currentSettled).not.toHaveBeenCalled();
        receive(replacement.ws, "InteractionPreview", {
          preview: { requestId: "same-preview-id", marker: "current" },
        });
        await expect(current).resolves.toMatchObject({ requestId: "same-preview-id", marker: "current" });
      } finally {
        adapter.dispose();
        codec.runtime.dispose();
      }
    },
  );

  it("disposes every current and retired runtime lease and settles all owned promises without a server close", async () => {
    const first = await startRuntimeDraft();
    const { adapter, ws, provider, codec } = first;
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    try {
      await enterCodecMatch(ws, events);
      const firstBaseline = codec.latestBaseline();
      const command = adapter.submitAction({ type: "PassPriority" }, 0);
      const mana = PREVIEW_KINDS["mana-payment"].start(adapter, "dispose-retired-mana");
      const second = await replaceRuntimeSocket(adapter, provider, codec.provider, ws);
      events.length = 0;
      await enterCodecMatch(second.ws, events);
      const secondBaseline = codec.latestBaseline();
      const interaction = PREVIEW_KINDS.interaction.start(adapter, "dispose-retired-interaction");
      const pick = adapter.submitPick(["dispose-retired-pick"]);
      // The third adoption leaves this pick waiting on its own socket until disposal.
      void pick.catch(() => undefined);
      const third = await replaceRuntimeSocket(adapter, provider, codec.provider, second.ws, false);
      events.length = 0;
      await enterCodecMatch(third.ws, events);
      const thirdBaseline = codec.latestBaseline();
      const currentPreview = PREVIEW_KINDS["mana-payment"].start(adapter, "dispose-current-mana");
      const outcomes = Promise.allSettled([command, mana, interaction, pick, third.reconnected, currentPreview]);
      for (const attachment of [first, second, third]) {
        expect(attachment.ws.close).not.toHaveBeenCalled();
        expect(attachment.leaseClose).not.toHaveBeenCalled();
      }
      for (const baseline of [firstBaseline, secondBaseline, thirdBaseline]) {
        expect(baseline.free).not.toHaveBeenCalled();
      }

      // Mock close deliberately emits no raw close event: disposal is the release authority.
      adapter.dispose();
      expect(await outcomes).toMatchObject([
        { status: "rejected", reason: { code: "WS_CLOSED", message: "Adapter disposed during action" } },
        { status: "rejected", reason: { code: "WS_CLOSED", message: "Adapter disposed during mana-payment preview" } },
        { status: "rejected", reason: { code: "WS_CLOSED", message: "Adapter disposed during interaction preview" } },
        { status: "rejected", reason: { code: "WS_CLOSED", message: "Adapter disposed during draft operation" } },
        { status: "rejected", reason: { code: "WS_CLOSED", message: "Adapter disposed before draft started" } },
        { status: "rejected", reason: { code: "WS_CLOSED", message: "Adapter disposed during mana-payment preview" } },
      ]);
      adapter.dispose();
      for (const attachment of [first, second, third]) {
        expect.soft(attachment.ws.close).toHaveBeenCalledOnce();
        expect.soft(attachment.leaseClose).toHaveBeenCalledOnce();
      }
      for (const baseline of [firstBaseline, secondBaseline, thirdBaseline]) {
        expect.soft(baseline.free).toHaveBeenCalledOnce();
      }
    } finally {
      adapter.dispose();
      codec.runtime.dispose();
    }
  });

  it.each(Object.keys(PREVIEW_KINDS) as (keyof typeof PREVIEW_KINDS)[])(
    "rejects the %s preview sent on the retired socket when that socket closes after reconnectDraft",
    async (kind) => {
      const spec = PREVIEW_KINDS[kind];
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);
      const retiredPreview = trackRejection(spec.start(adapter, "preview-retired"));
      // Reach guard: the preview really went out on the soon-to-be-retired socket.
      expect(ws.send.mock.calls.map(([raw]) => (JSON.parse(raw as string) as { type?: string }).type))
        .toContain(spec.frameType);

      await replaceSocket(adapter, provider, ws);
      // Adopting the replacement does not settle it; only the retired close does.
      await expect(retiredPreview()).resolves.toBe("never settled");

      ws.dispatchSynthetic("close");
      await expect(retiredPreview()).resolves.toMatchObject({
        code: "WS_CLOSED", message: spec.closedMessage, recoverable: true,
      });
      adapter.dispose();
    },
  );

  it.each(Object.keys(PREVIEW_KINDS) as (keyof typeof PREVIEW_KINDS)[])(
    "leaves the %s preview sent on the replacement pending when the retired socket closes",
    async (kind) => {
      const spec = PREVIEW_KINDS[kind];
      const session = draftCodecSession(decodeEnvelope);
      const { adapter, ws, provider } = await startCodecDraft(session.session);
      const events: unknown[] = [];
      adapter.onEvent((event) => events.push(event));
      await enterCodecMatch(ws, events);
      const retiredPreview = trackRejection(spec.start(adapter, "preview-retired"));
      const { replacement } = await replaceSocket(adapter, provider, ws);
      await enterCodecMatch(replacement, events);
      const ownPreview = trackRejection(spec.start(adapter, "preview-own"));
      expect(replacement.send.mock.calls.map(([raw]) => (JSON.parse(raw as string) as { type?: string }).type))
        .toContain(spec.frameType);

      ws.dispatchSynthetic("close");
      // Reach guard: the retired close was processed and rejected its own preview.
      await expect(retiredPreview()).resolves.toMatchObject({
        code: "WS_CLOSED", message: spec.closedMessage,
      });
      // The replacement's own preview is untouched, and still resolves.
      await expect(ownPreview()).resolves.toBe("never settled");
      const answer = spec.answer(replacement, "preview-own");
      await expect(ownPreview()).resolves.toMatchObject({ resolvedWith: answer });
      adapter.dispose();
    },
  );

  it("keeps the still-current socket on the recovery path while a replacement attachment starts", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws, provider } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);

    // The replacement attachment is still preparing; the old socket is current.
    let release!: (session: StateCodecSession | null) => void;
    provider.mockImplementationOnce(() => new Promise<StateCodecSession>((resolve) => {
      release = resolve as (session: StateCodecSession | null) => void;
    }));
    const reattached = adapter.reconnectDraft();
    void reattached.catch(() => undefined);
    await vi.waitFor(() => expect(release).toBeTypeOf("function"));

    const claimed = trackRejection(adapter.submitAction({ type: "PassPriority" } as GameAction, 0));
    session.decode.mockImplementationOnce(async () => ({ kind: "resyncRequired" }));
    ws.dispatchSynthetic("message", draftFrame("Delta", {
      type: "StateUpdate",
      data: { state: matchState("corrupt"), events: [], full_key: FULL_KEY },
    }));
    await vi.waitFor(() => expect(ws.send).toHaveBeenCalledWith('{"type":"ResyncState"}'));
    // Recovery path, not the pre-bootstrap fatal path.
    await expect(claimed()).resolves.toMatchObject({
      code: "WS_CLOSED", recoverable: true,
    });
    expect(ws.close).not.toHaveBeenCalled();
    expect(session.close).not.toHaveBeenCalled();
    await expect(adapter.submitAction({ type: "PassPriority" } as GameAction, 0)).rejects
      .toMatchObject({ code: "ACTION_NOT_SENT" });

    ws.dispatchSynthetic("message", draftFrame("Full", {
      type: "StateUpdate",
      data: { state: matchState("resync"), events: [], full_key: FULL_KEY },
    }));
    await vi.waitFor(() => expect(events).toContainEqual(expect.objectContaining({
      type: "gameStateUpdated", state: expect.objectContaining({ label: "resync" }),
    })));
    void adapter.submitAction({ type: "PassPriority" } as GameAction, 0).catch(() => undefined);
    await vi.waitFor(() => expect(submissionTypes(ws)).toHaveLength(2));
    adapter.dispose();
    release(null);
  });

  it("reports an adapter dispose, not a lost connection, to a pending action in codec mode", async () => {
    const session = draftCodecSession(decodeEnvelope);
    const { adapter, ws } = await startCodecDraft(session.session);
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    await enterCodecMatch(ws, events);
    const pending = trackRejection(adapter.submitAction({ type: "PassPriority" } as GameAction, 0));
    expect(submissionTypes(ws)).toHaveLength(1);

    adapter.dispose();
    await expect(pending()).resolves.toMatchObject({
      code: "WS_CLOSED", message: "Adapter disposed during action", recoverable: true,
    });
    expect(session.close).toHaveBeenCalledOnce();
    expect(ws.close).toHaveBeenCalled();
  });
});

describe("ServerDraftAdapter — production codec provider default", () => {
  afterEach(() => { artIO.openCodec = null; });

  it("advertises StateCodecV1 and decodes through the shared engine's session when no provider is injected", async () => {
    const codec = draftCodecSession(decodeEnvelope);
    const open = vi.fn(() => Promise.resolve(codec.session));
    artIO.openCodec = open;
    MockWebSocket.last = null;
    // No options at all: the adapter's default provider applies.
    const adapter = new ServerDraftAdapter("ws://localhost:9374/ws");
    const events: unknown[] = [];
    adapter.onEvent((event) => events.push(event));
    try {
      const createPromise = adapter.createDraft({
        displayName: "Alice",
        setCodes: ["MKM"],
        kind: "Premier",
        public: true,
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        podSize: 8,
      });
      // Observe teardown rejection immediately; awaiting the original still exposes init failures.
      void createPromise.catch(() => undefined);
      // Hold capability discovery until the default lease and its handshake observer are ready.
      await vi.waitFor(() => expect(open).toHaveBeenCalledOnce());
      await open.mock.results[0]!.value;
      await Promise.resolve();
      await vi.waitFor(() => expect(MockWebSocket.last).not.toBeNull());
      const ws = MockWebSocket.last!;
      ws.dispatchSynthetic("message", CODEC_SERVER_HELLO);
      await vi.waitFor(() => expect(ws.send).toHaveBeenCalledWith(
        expect.stringContaining('"type":"CreateDraftWithSettings"'),
      ));
      const hello = ws.send.mock.calls
        .map(([text]) => JSON.parse(text as string) as { type?: string; data?: { state_codecs?: unknown } })
        .find((frame) => frame.type === "ClientHello");
      expect(hello?.data?.state_codecs).toEqual(["StateCodecV1"]);

      ws.dispatchSynthetic("message", CODEC_SERVER_CONFIRMATION);
      answerCreated(ws, { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 });
      await createPromise;
      await enterCodecMatch(ws, events);
      // The Full frames reached the adapter only through the shared engine's session.
      expect(codec.decode).toHaveBeenCalledTimes(2);
      expect(events).toContainEqual(expect.objectContaining({
        type: "gameStateUpdated", state: expect.objectContaining({ label: "accepted-update" }),
      }));
    } finally {
      adapter.dispose();
    }
  });
});

describe("ServerDraftAdapter — native view admission and seat credential", () => {
  const settings = {
    displayName: "Alice",
    setCodes: ["MKM"],
    kind: "Premier" as const,
    public: true,
    tournamentFormat: "Swiss" as const,
    podPolicy: "Competitive" as const,
    podSize: 8,
  };
  const credentials = { draft_code: "NEXT12", player_token: "next-token", seat_index: 1 };
  const adapters: ServerDraftAdapter[] = [];

  function fresh(): ServerDraftAdapter {
    const adapter = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
    adapters.push(adapter);
    return adapter;
  }

  function frames(ws: MockWebSocket): { type: string; data?: Record<string, unknown> }[] {
    // Outbound frames are authored by the adapter, not external input.
    return ws.send.mock.calls.map(([raw]) => JSON.parse(raw as string) as { type: string; data?: Record<string, unknown> });
  }

  /** Opens the attachment's socket and waits until its setup frame is written; no answer yet. */
  async function openUntilSetup(setupType: string): Promise<MockWebSocket> {
    await vi.waitFor(() => expect(MockWebSocket.last).not.toBeNull());
    const ws = MockWebSocket.last!;
    ws.dispatchSynthetic("message", SERVER_HELLO);
    await vi.waitFor(() => expect(frames(ws).map(({ type }) => type)).toContain(setupType));
    return ws;
  }

  /** A created adapter holding seat 0 of ABCD12. */
  async function created(): Promise<{ adapter: ServerDraftAdapter; ws: MockWebSocket }> {
    MockWebSocket.last = null;
    const adapter = fresh();
    const creating = adapter.createDraft(settings);
    const ws = await openUntilSetup("CreateDraftWithSettings");
    answerCreated(ws, { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 });
    await creating;
    return { adapter, ws };
  }

  /** A view the shared classifier refuses, built on the legacy shape. */
  function refusedView(marker: Record<string, unknown>): DraftPlayerView {
    return { ...createMockDraftView({ status: "Lobby" }), ...marker } as unknown as DraftPlayerView;
  }

  beforeEach(() => {
    MockWebSocket.last = null;
  });

  afterEach(() => {
    for (const adapter of adapters.splice(0)) adapter.dispose();
    vi.restoreAllMocks();
  });

  it.each([
    ["flow", { flow: "FifoAsync" }, "fifo_flow"],
    ["status", { status: "Review" }, "review_status"],
    ["fifo", { fifo: {} }, "residual_fifo"],
  ] as const)("refuses a FIFO or Review join before any effect (%s)", async (_label, marker, code) => {
    const adapter = fresh();
    const log: string[] = [];
    adapter.onEvent((event) => log.push(event.type));

    // Reach: a legacy view in the same harness resolves the join.
    const legacy = createMockDraftView({ status: "Lobby" });
    const admitted = adapter.joinDraft("NEXT12", "Alice");
    const first = await openUntilSetup("JoinDraftWithPassword");
    answerJoined(first, legacy, credentials);
    await expect(admitted).resolves.toEqual(legacy);
    expect(adapter.currentDraftView).toEqual(legacy);

    MockWebSocket.last = null;
    log.length = 0;
    const joining = adapter.joinDraft("NEXT12", "Alice");
    const settled = joining.then(
      () => log.push("caller:resolved"),
      () => log.push("caller:rejected"),
    );
    const ws = await openUntilSetup("JoinDraftWithPassword");
    answerJoined(ws, refusedView(marker), credentials);
    await settled;

    const error = await joining.catch((reason: unknown) => reason);
    expect(error).toBeInstanceOf(Draft27IncompatibilityError);
    expect(error).toMatchObject({ code });
    expect(log).toEqual(["serverHello", "incompatible", "caller:rejected"]);
    expect(adapter.currentDraftView).toBeNull();
    expect(adapter.credential).toBeNull();
  });

  it("refuses a Review reconnect bootstrap and keeps the held view", async () => {
    const { adapter, ws: established } = await created();
    await receiveDraftView(adapter, established, createMockDraftView({ pick_number: 3 }));
    const log: string[] = [];
    adapter.onEvent((event) => log.push(event.type));

    MockWebSocket.last = null;
    const reconnecting = adapter.reconnectDraft();
    void reconnecting.catch(() => undefined);
    const ws = await openUntilSetup("ReconnectDraft");
    // Reach: the reattach was sent on the new socket.
    expect(ws).not.toBe(established);
    expect(frames(ws).filter(({ type }) => type === "ReconnectDraft")).toHaveLength(1);
    answerReconnected(ws, refusedView({ status: "Review" }));

    await expect(reconnecting).rejects.toMatchObject({ code: "review_status" });
    await expect(reconnecting).rejects.toBeInstanceOf(Draft27IncompatibilityError);
    expect(log).toEqual(["serverHello", "incompatible"]);
    expect(adapter.currentDraftView?.pick_number).toBe(3);
    expect(adapter.currentDraftView?.status).toBe("Drafting");
  });

  it("refuses a Review reconnect bootstrap and keeps the held view: a retired socket's pending action", async () => {
    const { adapter, ws: a } = await created();
    await receiveDraftView(adapter, a, createMockDraftView({ pick_number: 3 }));
    const held = adapter.currentDraftView;

    /** Sends a decision on the current socket, then replaces that socket by a reattach. */
    async function decisionOnRetired(current: MockWebSocket) {
      const decision = trackRejection(adapter.submitSharedStackDecision(0, "Take"));
      expect(frames(current).map(({ type }) => type)).toContain("DraftAction");
      MockWebSocket.last = null;
      void adapter.reconnectDraft().catch(() => undefined);
      const candidate = await openUntilSetup("ReconnectDraft");
      // A neutral bootstrap frame adopts the candidate without settling the decision.
      receive(candidate, "DraftMatchStart", {
        match_id: "stand-in", round: 1, game_code: "G", player_token: "t", your_player: 0, opponent_name: "x",
      });
      await drainArt();
      expect(await decision()).toBe("never settled");
      return { decision, candidate };
    }

    // Reach: the same result carrying a legacy view resolves the retired socket's action.
    const legacyLeg = await decisionOnRetired(a);
    const legacy = createMockDraftView({ pick_number: 4 });
    answerApplied(a, legacy);
    expect(await legacyLeg.decision()).toEqual({ resolvedWith: legacy });

    const refusedLeg = await decisionOnRetired(legacyLeg.candidate);
    const viewBefore = adapter.currentDraftView;
    answerApplied(legacyLeg.candidate, refusedView({ status: "Review" }));
    const refusal = await refusedLeg.decision();
    expect(refusal).toBeInstanceOf(Draft27IncompatibilityError);
    expect(refusal).toMatchObject({ code: "review_status" });
    expect(adapter.currentDraftView).toBe(viewBefore);
    expect(adapter.currentDraftView?.status).not.toBe("Review");
    expect(held?.pick_number).toBe(3);
  });

  it("reconnects a fresh adapter from a stored credential", async () => {
    const adapter = fresh();
    const reconnecting = adapter.reconnectDraft({ draftCode: "NAT001", playerToken: "tok-guest", seatIndex: 3 });
    const ws = await openUntilSetup("ReconnectDraft");
    const reattach = frames(ws).filter(({ type }) => type === "ReconnectDraft");
    // Reach: one reattach frame was sent.
    expect(reattach).toHaveLength(1);
    expect(reattach[0]!.data).toEqual({
      draft_code: "NAT001", player_token: "tok-guest", request_id: sentRequestId(ws, "ReconnectDraft"),
    });
    answerReconnected(ws, createMockDraftView());
    await expect(reconnecting).resolves.toBeUndefined();
    expect(adapter.credential).toEqual({ draftCode: "NAT001", playerToken: "tok-guest", seatIndex: 3 });

    // Hostile: an adapter holding another seat refuses the credential and opens nothing.
    const { adapter: holding } = await created();
    MockWebSocket.last = null;
    const opened = openedUrls.length;
    await expect(holding.reconnectDraft({ draftCode: "NAT001", playerToken: "tok-guest", seatIndex: 3 }))
      .rejects.toMatchObject({ code: "PHASE_ERROR" });
    expect(MockWebSocket.last).toBeNull();
    expect(openedUrls.length).toBe(opened);
    expect(holding.credential).toEqual({ draftCode: "ABCD12", playerToken: "tok123", seatIndex: 0 });
  });
});

describe("ServerDraftAdapter — workspace policy preparation fences attachment", () => {
  const settings = {
    displayName: "Alice",
    setCodes: ["MKM"],
    kind: "Premier" as const,
    public: true,
    tournamentFormat: "Swiss" as const,
    podPolicy: "Competitive" as const,
    podSize: 8,
  };
  let release!: () => void;
  let fail!: (error: Error) => void;
  let constructed: MockWebSocket[];
  let OriginalWebSocket: typeof MockWebSocket;

  beforeEach(() => {
    MockWebSocket.last = null;
    constructed = [];
    OriginalWebSocket = MockWebSocket;
    vi.stubGlobal("WebSocket", class extends MockWebSocket {
      constructor(url: string) {
        super(url);
        constructed.push(this);
      }
    });
    workspacePolicyGate.prepared = false;
    workspacePolicyGate.pending = new Promise<void>((resolve, reject) => {
      release = resolve;
      fail = reject;
    });
  });

  afterEach(() => {
    workspacePolicyGate.prepared = true;
    workspacePolicyGate.pending = null;
    vi.stubGlobal("WebSocket", OriginalWebSocket);
  });

  const allFrames = () => constructed.flatMap((socket) => writtenFrames(socket));

  it.each(["create", "join", "reconnect"] as const)(
    "opens nothing for a %s whose owner was superseded during preparation",
    async (kind) => {
      const adapter = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
      let current = true;
      const owner = () => current;
      const attempt = kind === "create"
        ? adapter.createDraft(settings, owner)
        : kind === "join"
          ? adapter.joinDraft("ABCD12", "Bob", undefined, owner)
          : adapter.reconnectDraft({ draftCode: "ABCD12", playerToken: "tok123", seatIndex: 0 }, owner);
      const outcome = attempt.then(() => "settled", (error: unknown) => error);
      for (let turn = 0; turn < 8; turn++) await Promise.resolve();
      expect(constructed).toHaveLength(0);
      current = false;
      release();
      const error = await outcome;
      expect(error).toBeInstanceOf(AdapterError);
      expect((error as AdapterError).message).toMatch(/superseded/);
      for (let turn = 0; turn < 8; turn++) await Promise.resolve();
      expect(constructed).toHaveLength(0);
      expect(allFrames()).toEqual([]);
      // A reconnect's credential is never written by the abandoned attempt.
      expect(adapter.credential).toBeNull();
      adapter.dispose();
    },
  );

  it("opens nothing when the adapter is disposed during preparation", async () => {
    const adapter = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
    const outcome = adapter.createDraft(settings).then(() => "settled", (error: unknown) => error);
    adapter.dispose();
    release();
    expect(await outcome).toBeInstanceOf(AdapterError);
    expect(constructed).toHaveLength(0);
  });

  it("lets only the newest overlapping attempt attach, and a fresh one succeeds once", async () => {
    const adapter = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
    const stale = adapter.createDraft(settings).then(() => "settled", (error: unknown) => error);
    const newest = adapter.createDraft(settings);
    release();
    expect(await stale).toBeInstanceOf(AdapterError);
    const ws = await completeHandshake(CORRELATED_HELLO);
    expect(constructed).toHaveLength(1);
    expect(writtenFrames(ws).filter((frame) => frame.type === "CreateDraftWithSettings")).toHaveLength(1);
    answerCreated(ws);
    await expect(newest).resolves.toBeUndefined();
    expect(adapter.credential).toMatchObject({ draftCode: "ABCD12", seatIndex: 0 });
    adapter.dispose();
  });

  it("surfaces a failed preparation and attaches on a retry", async () => {
    const adapter = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
    const failed = adapter.joinDraft("ABCD12", "Bob").then(() => "settled", (error: unknown) => error);
    fail(new Error("draft engine unavailable"));
    expect(await failed).toEqual(new Error("draft engine unavailable"));
    expect(constructed).toHaveLength(0);

    workspacePolicyGate.prepared = true;
    const joined = adapter.joinDraft("ABCD12", "Bob");
    const ws = await completeHandshake(CORRELATED_HELLO);
    expect(writtenFrames(ws).filter((frame) => frame.type === "JoinDraftWithPassword")).toHaveLength(1);
    answerJoined(ws, createMockDraftView());
    await expect(joined).resolves.toMatchObject({ status: expect.any(String) });
    adapter.dispose();
  });
});

describe("ServerDraftAdapter — the native FIFO route", () => {
  const SESSION = "native-session-1";
  const SEAT_3 = { draft_code: "NAT001", player_token: "tok-seat-3", seat_index: 3 };
  const adapters: ServerDraftAdapter[] = [];

  function fresh(): ServerDraftAdapter {
    const adapter = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
    adapters.push(adapter);
    return adapter;
  }

  function frames(ws: MockWebSocket): { type: string; data?: Record<string, unknown> }[] {
    return ws.send.mock.calls.map(([raw]) => JSON.parse(raw as string) as { type: string; data?: Record<string, unknown> });
  }

  function draftActions(ws: MockWebSocket): unknown[] {
    return frames(ws).filter(({ type }) => type === "DraftAction").map(({ data }) => data?.action);
  }

  async function openUntilSetup(setupType: string): Promise<MockWebSocket> {
    await vi.waitFor(() => expect(MockWebSocket.last).not.toBeNull());
    const ws = MockWebSocket.last!;
    ws.dispatchSynthetic("message", SERVER_HELLO);
    await vi.waitFor(() => expect(frames(ws).map(({ type }) => type)).toContain(setupType));
    return ws;
  }

  function prompt(generation: number, seat = 3, session = SESSION): FifoPromptId {
    return { session_id: session, seat, generation };
  }

  /** A complete FIFO player view for seat 3 of `SESSION`, as core publishes it. */
  function fifoView(options: {
    revision?: number;
    prompt?: FifoPromptId | null;
    session?: string;
    status?: DraftPlayerView["status"];
    pool?: DraftPlayerView["pool"];
  } = {}): DraftPlayerView {
    const session = options.session ?? SESSION;
    const fifo: FifoPlayerView = {
      state: { session_id: session, revision: options.revision ?? 1, paused: null, review_clock: null },
      progress: { completed_steps: 0, round_completed_steps: 0 },
      queue_count: 1,
      head: { pack_id: 4, opening_seat: 3, round: 1, original_size: 14 },
      prompt_id: options.prompt === undefined ? prompt(3, 3, session) : options.prompt,
      requirements: { picks: 1, burns: 0 },
      effects: null,
      clock: null,
    };
    return {
      ...createMockDraftView({
        kind: "CommanderDraft",
        status: options.status ?? "Drafting",
        pool: options.pool ?? [],
        current_pack: [cutoverCard("a"), cutoverCard("b"), cutoverCard("c")],
      }),
      flow: "FifoAsync",
      fifo,
    };
  }

  function revisionOf(view: DraftPlayerView | null): number | null {
    return view?.flow === "FifoAsync" ? view.fifo.state.revision : null;
  }

  /** Answers the latest draft action on `ws` as applied for `promptId`. */
  function answerAppliedFor(ws: MockWebSocket, promptId: FifoPromptId | null, view: DraftPlayerView): void {
    acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: promptId, view } });
  }

  /** An adapter holding seat 3, joined on a FIFO view at revision 1 and prompt g3. */
  async function joinedSeat3(): Promise<{ adapter: ServerDraftAdapter; ws: MockWebSocket }> {
    MockWebSocket.last = null;
    const adapter = fresh();
    const joining = adapter.joinDraft("NAT001", "Cara");
    const ws = await openUntilSetup("JoinDraftWithPassword");
    answerJoined(ws, fifoView(), SEAT_3);
    await joining;
    return { adapter, ws };
  }

  /** A legacy adapter holding seat 0 of ABCD12. */
  async function created(): Promise<{ adapter: ServerDraftAdapter; ws: MockWebSocket }> {
    MockWebSocket.last = null;
    const adapter = fresh();
    const creating = adapter.createDraft({
      displayName: "Alice", setCodes: ["MKM"], kind: "Premier", public: true,
      tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
    });
    const ws = await openUntilSetup("CreateDraftWithSettings");
    answerCreated(ws, { draft_code: "ABCD12", player_token: "tok123", seat_index: 0 });
    await creating;
    return { adapter, ws };
  }

  beforeEach(() => {
    MockWebSocket.last = null;
  });

  afterEach(() => {
    for (const adapter of adapters.splice(0)) adapter.dispose();
    vi.restoreAllMocks();
  });

  it("admits a complete FIFO view for its own seat and refuses one whose prompt names another seat", async () => {
    // Reach: a legacy join in the same harness resolves first.
    const legacyAdapter = fresh();
    const legacy = createMockDraftView({ status: "Lobby" });
    const legacyJoin = legacyAdapter.joinDraft("NAT001", "Cara");
    answerJoined(await openUntilSetup("JoinDraftWithPassword"), legacy, SEAT_3);
    await expect(legacyJoin).resolves.toEqual(legacy);

    MockWebSocket.last = null;
    const adapter = fresh();
    const view = fifoView();
    const joining = adapter.joinDraft("NAT001", "Cara");
    answerJoined(await openUntilSetup("JoinDraftWithPassword"), view, SEAT_3);
    await expect(joining).resolves.toEqual(view);
    expect(adapter.currentDraftView?.flow === "FifoAsync" && adapter.currentDraftView.fifo.prompt_id)
      .toEqual(prompt(3));

    // Hostile: a complete view whose prompt names seat 2, answered to a seat-3 join.
    MockWebSocket.last = null;
    const refused = fresh();
    const log: string[] = [];
    refused.onEvent((event) => log.push(event.type));
    const refusedJoin = refused.joinDraft("NAT001", "Cara");
    void refusedJoin.catch(() => undefined);
    answerJoined(await openUntilSetup("JoinDraftWithPassword"), fifoView({ prompt: prompt(3, 2) }), SEAT_3);
    await expect(refusedJoin).rejects.toMatchObject({ code: "fifo_flow" });
    expect(refused.credential).toBeNull();
    expect(refused.currentDraftView).toBeNull();
    expect(log).toEqual(["serverHello", "incompatible"]);
  });

  it("clones an admitted view once and a refused view never", async () => {
    const { adapter, ws } = await joinedSeat3();
    const emitted: DraftPlayerView[] = [];
    adapter.onEvent((event) => {
      if (event.type === "draftViewUpdated") emitted.push(event.view);
    });
    const clone = vi.spyOn(globalThis, "structuredClone");

    receive(ws, "DraftStateUpdate", { view: fifoView({ revision: 2 }) });
    // Reach: the admitted frame's event was emitted.
    expect(emitted).toHaveLength(1);
    expect(clone).toHaveBeenCalledTimes(1);
    expect(adapter.currentDraftView).toBe(emitted[0]);

    clone.mockClear();
    receive(ws, "DraftStateUpdate", { view: fifoView({ revision: 3, prompt: prompt(4, 2) }) });
    expect(clone).not.toHaveBeenCalled();
    expect(revisionOf(adapter.currentDraftView)).toBe(2);
  });

  it("displays a FIFO session's revisions in order, never an older one, another session's or a legacy view", async () => {
    const { adapter, ws } = await joinedSeat3();
    const revisions: (number | null)[] = [];
    adapter.onEvent((event) => {
      if (event.type === "draftViewUpdated") revisions.push(revisionOf(event.view));
    });

    receive(ws, "DraftStateUpdate", { view: fifoView({ revision: 5 }) });
    receive(ws, "DraftStateUpdate", { view: fifoView({ revision: 4 }) });
    expect(revisionOf(adapter.currentDraftView)).toBe(5);
    expect(revisions).toEqual([5]);
    receive(ws, "DraftStateUpdate", { view: fifoView({ revision: 6 }) });
    expect(revisionOf(adapter.currentDraftView)).toBe(6);
    expect(revisions).toEqual([5, 6]);

    // Hostile: a later revision of another session, and a legacy view.
    receive(ws, "DraftStateUpdate", { view: fifoView({ revision: 9, session: "native-session-2" }) });
    receive(ws, "DraftStateUpdate", { view: createMockDraftView({ pick_number: 9 }) });
    expect(revisionOf(adapter.currentDraftView)).toBe(6);
    expect(adapter.currentDraftView?.flow === "FifoAsync" && adapter.currentDraftView.fifo.state.session_id)
      .toBe(SESSION);
    expect(revisions).toEqual([5, 6]);
  });

  it("settles a selection with its own delayed result while the later pushed view stays displayed", async () => {
    const { adapter, ws } = await joinedSeat3();
    const revisions: (number | null)[] = [];
    adapter.onEvent((event) => {
      if (event.type === "draftViewUpdated") revisions.push(revisionOf(event.view));
    });
    const selecting = adapter.select({
      prompt_id: prompt(3), picked_card_instance_ids: ["a"], burned_card_instance_ids: [], effect_card_instance_ids: [],
    });
    // Reach: the Select frame was written, and the pushed revision 7 was emitted.
    expect(draftActions(ws)).toEqual([expect.objectContaining({ type: "Select" })]);
    receive(ws, "DraftStateUpdate", { view: fifoView({ revision: 7, prompt: prompt(4) }) });
    expect(revisions).toEqual([7]);

    answerAppliedFor(ws, prompt(3), fifoView({ revision: 6, prompt: prompt(4) }));
    expect(revisionOf(await selecting)).toBe(6);
    expect(revisionOf(adapter.currentDraftView)).toBe(7);
  });

  it("keeps a retired socket's delayed result off the display (the current-socket gate)", async () => {
    const { adapter, ws: retired } = await joinedSeat3();
    const selecting = trackRejection(adapter.select({
      prompt_id: prompt(3), picked_card_instance_ids: ["a"], burned_card_instance_ids: [], effect_card_instance_ids: [],
    }));
    expect(draftActions(retired)).toEqual([expect.objectContaining({ type: "Select" })]);
    MockWebSocket.last = null;
    const reconnecting = adapter.reconnectDraft();
    void reconnecting.catch(() => undefined);
    const current = await openUntilSetup("ReconnectDraft");
    answerReconnected(current, fifoView({ revision: 7, prompt: prompt(4) }));
    await reconnecting;
    expect(revisionOf(adapter.currentDraftView)).toBe(7);

    answerAppliedFor(retired, prompt(3), fifoView({ revision: 6, prompt: prompt(4) }));
    const outcome = await selecting();
    expect(outcome).toMatchObject({ resolvedWith: expect.objectContaining({ flow: "FifoAsync" }) });
    expect(revisionOf((outcome as { resolvedWith: DraftPlayerView }).resolvedWith)).toBe(6);
    expect(revisionOf(adapter.currentDraftView)).toBe(7);
  });

  it("displays legacy phases in core's order, the same round's Pairing after its results included", async () => {
    const { adapter, ws } = await created();
    const displayed = () => [adapter.currentDraftView?.status, adapter.currentDraftView?.current_round];

    receive(ws, "DraftStateUpdate", { view: createMockDraftView({ status: "RoundComplete", current_round: 1 }) });
    expect(displayed()).toEqual(["RoundComplete", 1]);
    // AdvanceRound opens Pairing in the same round.
    receive(ws, "DraftStateUpdate", { view: createMockDraftView({ status: "Pairing", current_round: 1 }) });
    expect(displayed()).toEqual(["Pairing", 1]);
    receive(ws, "DraftStateUpdate", { view: createMockDraftView({ status: "MatchInProgress", current_round: 2 }) });
    expect(displayed()).toEqual(["MatchInProgress", 2]);
    receive(ws, "DraftStateUpdate", { view: createMockDraftView({ status: "RoundComplete", current_round: 1 }) });
    expect(displayed()).toEqual(["MatchInProgress", 2]);

    // Hostile: a pause and a pick inside one round's Drafting, in either order.
    const paused = await created();
    for (const status of ["Drafting", "Paused", "Drafting"] as const) {
      receive(paused.ws, "DraftStateUpdate", { view: createMockDraftView({ status, current_round: 0 }) });
      expect(paused.adapter.currentDraftView?.status).toBe(status);
    }
  });

  it("sends a FIFO selection verbatim and settles it only on an Applied echoing its prompt", async () => {
    const { adapter, ws } = await joinedSeat3();
    const selection = {
      prompt_id: prompt(3),
      picked_card_instance_ids: ["a", "b", "c"],
      burned_card_instance_ids: [],
      effect_card_instance_ids: ["cogwork"],
    };
    const selecting = adapter.select(selection);
    const written = frames(ws).filter(({ type }) => type === "DraftAction");
    expect(written).toEqual([{
      type: "DraftAction",
      data: {
        draft_code: "NAT001",
        action: { type: "Select", data: { seat: 3, ...selection } },
        request_id: sentRequestId(ws, "DraftAction"),
      },
    }]);
    answerAppliedFor(ws, prompt(3), fifoView({ revision: 2, prompt: prompt(4) }));
    expect(revisionOf(await selecting)).toBe(2);

    // Hostile: an Applied echoing another prompt rejects and installs nothing.
    const before = adapter.currentDraftView;
    const echoed = trackRejection(adapter.select({ ...selection, prompt_id: prompt(4) }));
    answerAppliedFor(ws, prompt(5), fifoView({ revision: 3, prompt: prompt(5) }));
    expect(await echoed()).toMatchObject({ code: "ACTION_REJECTED" });
    expect(adapter.currentDraftView).toBe(before);

    // Hostile: a refusal rejects and changes nothing.
    const refused = trackRejection(adapter.select({ ...selection, prompt_id: prompt(4) }));
    answerRejected(ws, "DraftAction", "stale prompt");
    expect(await refused()).toMatchObject({ code: "ACTION_REJECTED" });
    expect(adapter.currentDraftView).toBe(before);
  });

  it("starts the pod with a data-less StartDraft", async () => {
    const { adapter, ws } = await created();
    // Reach: the adapter holds its seat's credential.
    expect(adapter.credential).toEqual({ draftCode: "ABCD12", playerToken: "tok123", seatIndex: 0 });
    const starting = adapter.startDraft();
    expect(draftActions(ws)).toEqual([{ type: "StartDraft" }]);
    answerApplied(ws, createMockDraftView({ status: "Drafting" }));
    await expect(starting).resolves.toMatchObject({ status: "Drafting" });
  });

  it("sends every card of a legacy pick step and of a draft-effect pick", async () => {
    const { adapter, ws } = await created();
    const picking = adapter.submitPick(["a", "b"]);
    answerApplied(ws, createMockDraftView({ pool: [cutoverCard("a"), cutoverCard("b")] }));
    await picking;
    const effect = adapter.submitPickWithDraftEffect("cog", ["c", "d"]);
    answerApplied(ws, createMockDraftView({ pool: [cutoverCard("a"), cutoverCard("b"), cutoverCard("c"), cutoverCard("d")] }));
    await effect;
    expect(draftActions(ws)).toEqual([
      { type: "Pick", data: { seat: 0, card_instance_ids: ["a", "b"] } },
      { type: "PickWithDraftEffect", data: { seat: 0, effect_card_instance_id: "cog", card_instance_ids: ["c", "d"] } },
    ]);

    // Sibling: an id already in the pool is refused before any frame.
    receive(ws, "DraftStateUpdate", { view: createMockDraftView({ pool: [cutoverCard("a")] }) });
    await expect(adapter.submitPick(["e", "a"])).rejects.toMatchObject({ code: "PHASE_ERROR" });
    expect(draftActions(ws)).toHaveLength(2);
  });

  it("announces the match identity and answers it once that match's GameStarted is accepted", async () => {
    const { adapter, ws } = await created();
    const starting: ServerDraftAdapterEvent[] = [];
    adapter.onEvent((event) => {
      if (event.type === "matchStarting") starting.push(event);
    });
    receive(ws, "DraftMatchStart", {
      match_id: "m1", round: 1, game_code: FULL_KEY.game_code, full_key: FULL_KEY,
      player_token: "match-token", your_player: 1, opponent_name: "Bo", opponent_player: 0,
    });
    expect(starting).toEqual([{
      type: "matchStarting", matchId: "m1", fullKey: FULL_KEY, yourPlayer: 1, opponentPlayer: 0,
      round: 1, opponentName: "Bo", gameCode: FULL_KEY.game_code,
    }]);
    expect(adapter.currentMatchIdentity).toBeNull();

    // Hostile: a GameStarted for another full key is not this match's.
    receive(ws, "GameStarted", {
      state: matchState("other"), your_player: 1, full_key: { ...FULL_KEY, generation: FULL_KEY.generation + 1 },
    });
    expect(adapter.currentMatchIdentity).toBeNull();

    receive(ws, "GameStarted", { state: matchState("m1"), your_player: 1, full_key: FULL_KEY });
    expect(adapter.currentMatchIdentity).toEqual({ matchId: "m1", fullKey: FULL_KEY, yourPlayer: 1 });
  });

  it("announces the opponent's player the server assigned, and refuses a match without a valid one", async () => {
    const MATCH_IDENTITY_REFUSED = "Server omitted a valid Full session identity for the draft match.";
    const matchStart = (opponent: Record<string, unknown>) => ({
      match_id: "m1", round: 1, game_code: FULL_KEY.game_code, full_key: FULL_KEY,
      player_token: "match-token", your_player: 0, opponent_name: "Bo", ...opponent,
    });
    for (const [label, opponent] of [
      ["missing", {}],
      ["negative", { opponent_player: -1 }],
      ["text", { opponent_player: "1" }],
      ["the seat's own player", { opponent_player: 0 }],
    ] as const) {
      const { adapter, ws } = await created();
      const events: ServerDraftAdapterEvent[] = [];
      adapter.onEvent((event) => events.push(event));
      receive(ws, "DraftMatchStart", matchStart(opponent));
      expect({ label, events }).toEqual({ label, events: [{ type: "error", message: MATCH_IDENTITY_REFUSED }] });
      expect(frames(ws).map(({ type }) => type)).not.toContain("ReconnectDraft");
      expect(adapter.currentPhase).not.toBe("match");
    }

    // Reach: the same frame with a valid opponent starts the match, keyed by the
    // wire's value, which no two-seat derivation from `your_player` gives.
    const { adapter, ws } = await created();
    const events: ServerDraftAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    receive(ws, "DraftMatchStart", matchStart({ opponent_player: 3 }));
    expect(events).toEqual([expect.objectContaining({ type: "matchStarting", yourPlayer: 0, opponentPlayer: 3 })]);
    expect(frames(ws).map(({ type }) => type)).toContain("ReconnectDraft");
    expect(adapter.currentPhase).toBe("match");
  });
});

describe("ServerDraftAdapter — a seat's saved draft commands", () => {
  const ENDPOINT = "ws://localhost:9374/ws";
  const CODE = "FIFO01";
  const TOKEN = "tok-seat-2";
  const CREDENTIAL = { draftCode: CODE, playerToken: TOKEN, seatIndex: 2 };
  const COMMAND_KEY = `phase-native-draft-command:${JSON.stringify([ENDPOINT, CODE, 2])}`;
  const SAVE_FAILED = "Could not save draft recovery details";
  const RECONNECTING = "The connection is being re-established; this action was not sent.";

  // Core's own views of one session, seat 2: Q holds the seat's prompt
  // (revision 2); W is the later review (revision 5, no prompt).
  const contract = JSON.parse(readFileSync(resolve(
    dirname(fileURLToPath(import.meta.url)),
    "../../../../fixtures/draft-contract/fifo_legacy_admission.json",
  ), "utf8")) as { queued_view: DraftPlayerView; review_view: DraftPlayerView };
  const Q = contract.queued_view;
  const W = contract.review_view;
  const Q_PROMPT = (Q as DraftPlayerView & { fifo: FifoPlayerView }).fifo.prompt_id!;
  const SEAT = { endpoint: ENDPOINT, draftCode: CODE, seatIndex: 2, playerToken: TOKEN };
  const adapters: ServerDraftAdapter[] = [];

  function fresh(): ServerDraftAdapter {
    const adapter = new ServerDraftAdapter(ENDPOINT, { stateCodecSessionProvider: null });
    adapters.push(adapter);
    return adapter;
  }

  function real(): typeof DraftPersistence {
    if (commandStore.real === null) throw new Error("The persistence module was not loaded");
    return commandStore.real;
  }

  function frames(ws: MockWebSocket): { type: string; data?: Record<string, unknown> }[] {
    return ws.send.mock.calls.map(([raw]) => JSON.parse(raw as string) as { type: string; data?: Record<string, unknown> });
  }

  /** The exact text of every draft action written on `ws`. */
  function actionTexts(ws: MockWebSocket): string[] {
    return ws.send.mock.calls
      .map(([raw]) => raw as string)
      .filter((raw) => (JSON.parse(raw) as { type?: string }).type === "DraftAction");
  }

  function reattachFrames(ws: MockWebSocket): Record<string, unknown>[] {
    return frames(ws).filter(({ type }) => type === "ReconnectDraft").map(({ data }) => data ?? {});
  }

  async function openUntilSetup(setupType: string): Promise<MockWebSocket> {
    await vi.waitFor(() => expect(MockWebSocket.last).not.toBeNull());
    const ws = MockWebSocket.last!;
    ws.dispatchSynthetic("message", SERVER_HELLO);
    await vi.waitFor(() => expect(frames(ws).map(({ type }) => type)).toContain(setupType));
    return ws;
  }

  /**
   * An adapter holding seat 2, joined on Q; `generation` is the stream its join
   * was granted, or none, and `readings` what the server published beside the view.
   */
  async function joined(
    generation: number | undefined,
    view: DraftPlayerView = Q,
    readings?: NativeDraftReadings,
  ): Promise<{ adapter: ServerDraftAdapter; ws: MockWebSocket }> {
    MockWebSocket.last = null;
    const adapter = fresh();
    const joining = adapter.joinDraft(CODE, "Cara");
    const ws = await openUntilSetup("JoinDraftWithPassword");
    acceptCommand(ws, "JoinDraftWithPassword", {
      type: "Joined",
      data: {
        draft_code: CODE, player_token: TOKEN, seat_index: 2, view,
        ...(readings !== undefined ? { readings } : {}),
        ...(generation !== undefined ? { stream_generation: generation } : {}),
      },
    });
    await joining;
    return { adapter, ws };
  }

  /** A selection on Q's prompt, which asks one pick. */
  function selectOnQ(adapter: ServerDraftAdapter): Promise<DraftPlayerView> {
    return adapter.select({
      prompt_id: Q_PROMPT, picked_card_instance_ids: ["s2-r0-a"], burned_card_instance_ids: [], effect_card_instance_ids: [],
    });
  }

  async function storedCommand(): Promise<PendingNativeDraftCommand | null> {
    const loaded = await real().loadPendingNativeDraftCommand(SEAT);
    return loaded.type === "present" ? loaded.record : null;
  }

  /** A selection saved and written on a seat granted `generation`, with no answer yet. */
  async function sentSelection(adapter: ServerDraftAdapter, ws: MockWebSocket) {
    const outcome = trackRejection(selectOnQ(adapter));
    await vi.waitFor(() => expect(actionTexts(ws)).toHaveLength(1));
    const record = (await storedCommand())!;
    expect(record.frame).toBe(actionTexts(ws)[0]);
    return { outcome, record };
  }

  /** Closes `ws` as the transport reports a lost connection. */
  function lose(ws: MockWebSocket): void {
    ws.readyState = MockWebSocket.CLOSED;
    ws.dispatchSynthetic("close");
  }

  /** A fresh adapter's reattach from the stored credential, its setup written and unanswered. */
  async function freshReattach() {
    MockWebSocket.last = null;
    const adapter = fresh();
    const views: DraftPlayerView[] = [];
    const events: ServerDraftAdapterEvent[] = [];
    adapter.onEvent((event) => {
      events.push(event);
      if (event.type === "draftViewUpdated") views.push(event.view);
    });
    const reconnecting = adapter.reconnectDraft(CREDENTIAL);
    void reconnecting.catch(() => undefined);
    const ws = await openUntilSetup("ReconnectDraft");
    return { adapter, ws, reconnecting, views, events };
  }

  function gate<T>() {
    let release!: (value: T) => void;
    const promise = new Promise<T>((resolve) => { release = resolve; });
    return { promise, release };
  }

  /** A saved frame of `action` under (`generation`, `requestId`). */
  function savedFrame(generation: number, requestId: number, action: unknown): string {
    return JSON.stringify({
      type: "DraftAction",
      data: { draft_code: CODE, action, request_id: requestId, stream_generation: generation },
    });
  }

  beforeEach(() => {
    MockWebSocket.last = null;
  });

  afterEach(() => {
    for (const adapter of adapters.splice(0)) adapter.dispose();
    vi.useRealTimers();
    vi.restoreAllMocks();
  });

  it("saves a granted seat's action before it writes it", async () => {
    const { adapter, ws } = await joined(3);
    const held = gate<void>();
    commandStore.save.mockImplementationOnce(async (input: DraftPersistence.NativeDraftCommand) => {
      await held.promise;
      return real().savePendingNativeDraftCommand(input);
    });
    const selecting = selectOnQ(adapter);
    await vi.waitFor(() => expect(commandStore.save).toHaveBeenCalledTimes(1));
    await drainArt();
    expect(actionTexts(ws)).toEqual([]);

    held.release();
    await vi.waitFor(() => expect(actionTexts(ws)).toHaveLength(1));
    const record = await storedCommand();
    expect(actionTexts(ws)[0]).toBe(record?.frame);
    const written = JSON.parse(actionTexts(ws)[0]!) as { data: Record<string, unknown> };
    expect(written.data.stream_generation).toBe(3);
    expect(written.data.request_id).toBe(record?.requestId);
    expect(record).toMatchObject({ generation: 3, playerToken: TOKEN });

    acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: Q_PROMPT, view: W } });
    await expect(selecting).resolves.toEqual(W);
  });

  it("sends nothing when the action cannot be saved", async () => {
    const { adapter, ws } = await joined(3);
    commandStore.save.mockRejectedValueOnce(new Error("storage unavailable"));
    await expect(selectOnQ(adapter)).rejects.toMatchObject({
      code: AdapterErrorCode.ACTION_NOT_SENT, message: SAVE_FAILED,
    });
    // Reach: the save was attempted.
    expect(commandStore.save).toHaveBeenCalledTimes(1);
    expect(actionTexts(ws)).toEqual([]);

    // Positive: the same seat's next selection, saved, is sent.
    const selecting = trackRejection(selectOnQ(adapter));
    await vi.waitFor(() => expect(actionTexts(ws)).toHaveLength(1));
    void selecting;
  });

  it("sends nothing when the store refuses the write", async () => {
    const { adapter, ws } = await joined(3);
    const put = IDBObjectStore.prototype.put;
    const refusing = vi.spyOn(IDBObjectStore.prototype, "put").mockImplementation(function (
      this: IDBObjectStore,
      value: unknown,
      key?: IDBValidKey,
    ) {
      if (key === COMMAND_KEY) throw new DOMException("refused", "UnknownError");
      return put.call(this, value, key);
    });
    await expect(selectOnQ(adapter)).rejects.toMatchObject({
      code: AdapterErrorCode.ACTION_NOT_SENT, message: SAVE_FAILED,
    });
    // Reach: the real save tried the record's key.
    expect(refusing).toHaveBeenCalledWith(expect.anything(), COMMAND_KEY);
    expect(actionTexts(ws)).toEqual([]);
    refusing.mockRestore();
    await expect(idbGet(COMMAND_KEY, getDraftStore())).resolves.toBeUndefined();
  });

  it.each([
    ["startDraft", (adapter: ServerDraftAdapter) => adapter.startDraft(), null],
    ["select", (adapter: ServerDraftAdapter) => selectOnQ(adapter), Q_PROMPT],
    ["submitPick", (adapter: ServerDraftAdapter) => adapter.submitPick(["s2-r0-a"]), null],
    [
      "submitPickWithDraftEffect",
      (adapter: ServerDraftAdapter) => adapter.submitPickWithDraftEffect("cogwork", ["s2-r0-a", "s2-r0-z"]),
      null,
    ],
    ["submitSharedStackDecision", (adapter: ServerDraftAdapter) => adapter.submitSharedStackDecision(0, "Take"), null],
    ["submitDeck", (adapter: ServerDraftAdapter) => adapter.submitDeck(["Plains"], []), null],
    ["replaceSeatWithBot", (adapter: ServerDraftAdapter) => adapter.replaceSeatWithBot(2), null],
    ["advanceRound", (adapter: ServerDraftAdapter) => adapter.advanceRound(), null],
    ["overrideMatchResult (a draw)", (adapter: ServerDraftAdapter) => adapter.overrideMatchResult("m1", null), null],
    ["overrideMatchResult (a winner)", (adapter: ServerDraftAdapter) => adapter.overrideMatchResult("m1", 3), null],
    ["requestPause", (adapter: ServerDraftAdapter) => adapter.requestPause(), null],
    ["requestResume", (adapter: ServerDraftAdapter) => adapter.requestResume(), null],
  ] as const)("saves and sends %s on a granted seat", async (_method, act, prompt) => {
    const { adapter, ws } = await joined(3);
    const acting = act(adapter);
    await vi.waitFor(() => expect(actionTexts(ws)).toHaveLength(1));
    expect(commandStore.save).toHaveBeenCalledTimes(1);
    const record = await storedCommand();
    expect(actionTexts(ws)).toEqual([record?.frame]);
    if (_method in HOST_COMMAND_ACTIONS) {
      expect((JSON.parse(record!.frame) as { data: { action: unknown } }).data.action)
        .toEqual(HOST_COMMAND_ACTIONS[_method as keyof typeof HOST_COMMAND_ACTIONS]);
    }
    if (_method === "submitPickWithDraftEffect") {
      expect((JSON.parse(record!.frame) as { data: { action: unknown } }).data.action).toEqual({
        type: "PickWithDraftEffect",
        data: { seat: 2, effect_card_instance_id: "cogwork", card_instance_ids: ["s2-r0-a", "s2-r0-z"] },
      });
    }
    acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: prompt, view: Q } });
    await expect(acting).resolves.toEqual(Q);
  });

  /** The host commands' actions, verbatim in draft-core's serde shapes. */
  const HOST_COMMAND_ACTIONS = {
    replaceSeatWithBot: { type: "ReplaceSeatWithBot", data: { seat: 2 } },
    advanceRound: { type: "AdvanceRound" },
    "overrideMatchResult (a draw)": { type: "ReportMatchResult", data: { match_id: "m1", winner_seat: null } },
    "overrideMatchResult (a winner)": { type: "ReportMatchResult", data: { match_id: "m1", winner_seat: 3 } },
    requestPause: { type: "Control", data: { control: { type: "Pause", reason: "PausedByHost" } } },
    requestResume: { type: "Control", data: { control: { type: "Resume" } } },
  } as const;

  /** A lobby view whose seat 1 is open, or a published bot. */
  function lobbyView(seat1Bot: boolean): DraftPlayerView {
    const seat = (index: number, name: string, isBot = false) => ({
      seat_index: index, display_name: name, is_bot: isBot, connected: name !== "", has_submitted_deck: false,
      pick_status: "NotDrafting" as const, active_pack_count: 0, drafted_card_count: 0, face_up_draft_cards: [],
    });
    return createMockDraftView({
      status: "Lobby",
      seats: [seat(0, "Host"), seat1Bot ? seat(1, "Seat 2", true) : seat(1, ""), seat(2, "Cara")],
    });
  }

  it("writes the native host's commands as draft actions", async () => {
    const { adapter, ws } = await joined(undefined, lobbyView(false));
    const commands: [string, () => Promise<DraftPlayerView>][] = [
      ["replaceSeatWithBot", () => adapter.replaceSeatWithBot(2)],
      ["advanceRound", () => adapter.advanceRound()],
      ["overrideMatchResult (a draw)", () => adapter.overrideMatchResult("m1", null)],
      ["overrideMatchResult (a winner)", () => adapter.overrideMatchResult("m1", 3)],
      ["requestPause", () => adapter.requestPause()],
      ["requestResume", () => adapter.requestResume()],
    ];
    for (const [index, [name, act]] of commands.entries()) {
      const acting = trackRejection(act());
      // A legacy seat writes it within the call, in these bytes, and saves nothing.
      const requestId = sentRequestId(ws as MockWebSocket, "DraftAction");
      expect(actionTexts(ws)[index]).toBe(JSON.stringify({
        type: "DraftAction",
        data: {
          draft_code: CODE,
          action: HOST_COMMAND_ACTIONS[name as keyof typeof HOST_COMMAND_ACTIONS],
          request_id: requestId,
        },
      }));
      // Another command's result settles nothing.
      acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: null, view: lobbyView(false) } }, requestId + 100);
      expect(await acting()).toBe("never settled");
      acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: null, view: lobbyView(false) } }, requestId);
      expect(await acting()).toEqual({ resolvedWith: expect.objectContaining({ status: "Lobby" }) });
    }
    expect(commandStore.save).not.toHaveBeenCalled();
  });

  it("a lobby publication settles no pending host command", async () => {
    const { adapter, ws } = await joined(undefined, lobbyView(false));
    const replacing = trackRejection(adapter.replaceSeatWithBot(1));
    expect(actionTexts(ws)).toHaveLength(1);
    // Reach: the publication is admitted and displayed.
    await receiveDraftView(adapter, ws as MockWebSocket, lobbyView(true));
    expect(adapter.currentDraftView?.seats[1]?.is_bot).toBe(true);
    expect(await replacing()).toBe("never settled");
    answerApplied(ws as MockWebSocket, lobbyView(true));
    expect(await replacing()).toEqual({ resolvedWith: expect.objectContaining({ status: "Lobby" }) });
  });

  it("translates the server's refusal of a replacement whose game is running", async () => {
    // The server's own text, read from its source: a rewording there fails here.
    const source = readFileSync(resolve(repoRoot(), "crates/server-core/src/draft_session.rs"), "utf8");
    const reason = /pub const REPLACE_WAITS_FOR_THE_SEATS_GAME: &str =\s*"([^"]*)";/.exec(source)?.[1];
    expect(reason).toBe(REPLACE_WAITS_FOR_THE_SEATS_GAME);

    const { adapter, ws } = await joined(undefined, lobbyView(false));
    const replacing = adapter.replaceSeatWithBot(2);
    // Reach: the frame was written.
    expect(actionTexts(ws)).toHaveLength(1);
    answerRejected(ws as MockWebSocket, "DraftAction", reason!);
    await expect(replacing).rejects.toMatchObject({
      code: AdapterErrorCode.ACTION_REJECTED, message: "Waiting for match results...",
    });

    // Another reason is shown as written.
    const advancing = adapter.advanceRound();
    answerRejected(ws as MockWebSocket, "DraftAction", "refused by core");
    await expect(advancing).rejects.toMatchObject({ code: AdapterErrorCode.ACTION_REJECTED, message: "refused by core" });
  });

  it("a legacy seat sends at once and stores nothing", async () => {
    const legacy = createMockDraftView({ pick_number: 1 });
    const { adapter, ws } = await joined(undefined, legacy);
    const picking = adapter.submitPick(["x"]);
    // Written within the call, in the base bytes.
    const requestId = sentRequestId(ws as MockWebSocket, "DraftAction");
    expect(actionTexts(ws)).toEqual([JSON.stringify({
      type: "DraftAction",
      data: { draft_code: CODE, action: { type: "Pick", data: { seat: 2, card_instance_ids: ["x"] } }, request_id: requestId },
    })]);
    expect(commandStore.save).not.toHaveBeenCalled();
    answerApplied(ws, createMockDraftView({ pick_number: 2 }));
    await picking;
    await expect(real().loadPendingNativeDraftCommand(SEAT)).resolves.toEqual({ type: "absent" });

    // During a match transition's reattach the legacy readiness check is unchanged.
    receive(ws, "DraftMatchStart", {
      match_id: "m1", round: 1, game_code: FULL_KEY.game_code, full_key: FULL_KEY,
      player_token: TOKEN, your_player: 0, opponent_name: "Bo", opponent_player: 1,
    });
    expect(reattachFrames(ws)).toHaveLength(1);
    const during = adapter.submitPick(["y"]);
    expect(actionTexts(ws)).toHaveLength(2);
    answerApplied(ws, createMockDraftView({ pick_number: 3 }));
    await during;

    // A legacy seat's own reattach reads no store and asks nothing.
    MockWebSocket.last = null;
    const reconnecting = adapter.reconnectDraft();
    void reconnecting.catch(() => undefined);
    const candidate = await openUntilSetup("ReconnectDraft");
    expect(commandStore.load).not.toHaveBeenCalled();
    expect(reattachFrames(candidate)).toHaveLength(1);
    expect(reattachFrames(candidate)[0]).not.toHaveProperty("pending_command");
  });

  it("leaves nothing to ask about once the action is answered", async () => {
    const { adapter, ws } = await joined(3);
    const { outcome } = await sentSelection(adapter, ws);
    acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: Q_PROMPT, view: W } });
    expect(await outcome()).toEqual({ resolvedWith: W });
    await vi.waitFor(async () => expect(await storedCommand()).toBeNull());

    const { ws: next } = await freshReattach();
    expect(reattachFrames(next)).toHaveLength(1);
    expect(reattachFrames(next)[0]).not.toHaveProperty("pending_command");
  });

  it("a fresh reattach asks about the unanswered command", async () => {
    const { adapter, ws } = await joined(3);
    const { outcome, record } = await sentSelection(adapter, ws);
    lose(ws);
    expect(await outcome()).toMatchObject({ code: "WS_CLOSED" });
    expect(await storedCommand()).toEqual(record);

    const { adapter: reattached, ws: next, reconnecting, views } = await freshReattach();
    expect(reattachFrames(next)).toEqual([{
      draft_code: CODE, player_token: TOKEN, request_id: sentRequestId(next, "ReconnectDraft"),
      pending_command: { stream_generation: 3, request_id: record.requestId },
    }]);
    acceptCommand(next, "ReconnectDraft", {
      type: "Reconnected",
      data: { view: W, stream_generation: 4, pending_command: { type: "Committed", data: { prompt_id: Q_PROMPT, view: Q } } },
    });
    await expect(reconnecting).resolves.toBeUndefined();
    expect(reattached.currentDraftView).toEqual(W);
    expect(views).toEqual([W]);
    // Reach: the outcome's prompt matched, so Committed cleared the record.
    await vi.waitFor(async () => expect(await storedCommand()).toBeNull());
  });

  it.each([
    ["NotCommitted", { type: "NotCommitted" }, "cleared"],
    ["ReceiptExpired", { type: "ReceiptExpired" }, "cleared"],
    ["no outcome", undefined, "kept"],
  ] as const)("answers a fresh reattach's question: %s", async (_label, answer, expected) => {
    const { adapter, ws } = await joined(3);
    const { outcome, record } = await sentSelection(adapter, ws);
    lose(ws);
    await outcome();

    const { adapter: reattached, ws: next, reconnecting, views } = await freshReattach();
    expect(reattachFrames(next)[0]).toHaveProperty("pending_command");
    acceptCommand(next, "ReconnectDraft", {
      type: "Reconnected",
      data: { view: Q, stream_generation: 4, ...(answer !== undefined ? { pending_command: answer } : {}) },
    });
    await expect(reconnecting).resolves.toBeUndefined();
    expect(reattached.currentDraftView).toEqual(Q);
    expect(views).toEqual([Q]);
    if (expected === "cleared") {
      await vi.waitFor(async () => expect(await storedCommand()).toBeNull());
    } else {
      await drainArt();
      await new Promise((settle) => setTimeout(settle, 20));
      expect(await storedCommand()).toEqual(record);
    }
  });

  it("checks a recovered result before it installs it", async () => {
    // Labelled hostile: the server answers a key with its own receipt's prompt,
    // and core sends seat 2 no view of another seat's prompt.
    for (const arm of ["another prompt", "a refused view"] as const) {
      const { adapter, ws } = await joined(3);
      const { outcome } = await sentSelection(adapter, ws);
      lose(ws);
      await outcome();

      const { adapter: reattached, ws: next, reconnecting, views, events } = await freshReattach();
      const recovered = arm === "another prompt"
        ? { prompt_id: null, view: W }
        : {
          prompt_id: Q_PROMPT,
          view: {
            ...Q,
            fifo: { ...(Q as DraftPlayerView & { fifo: FifoPlayerView }).fifo, prompt_id: { ...Q_PROMPT, seat: 3 } },
          } as DraftPlayerView,
        };
      acceptCommand(next, "ReconnectDraft", {
        type: "Reconnected",
        data: { view: Q, stream_generation: 4, pending_command: { type: "Committed", data: recovered } },
      });
      await expect(reconnecting).resolves.toBeUndefined();
      // Positive: the reattach's own view is installed in both arms.
      expect(reattached.currentDraftView).toEqual(Q);
      expect(views).toEqual([Q]);
      if (arm === "a refused view") {
        expect(events).toContainEqual({ type: "incompatible", failure: expect.objectContaining({ code: "fifo_flow" }) });
      } else {
        expect(events.map(({ type }) => type)).not.toContain("incompatible");
      }
      await vi.waitFor(async () => expect(await storedCommand()).toBeNull());
    }
  });

  it("resends the same bytes while the action's result is unsaved", async () => {
    const { adapter, ws } = await joined(3);
    const { outcome } = await sentSelection(adapter, ws);
    const text = actionTexts(ws)[0]!;
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    refuseCommand(ws, "DraftAction", { type: "ResultUnsaved" });
    await vi.advanceTimersByTimeAsync(999);
    expect(actionTexts(ws)).toEqual([text]);
    // The resend is the same command: a match transition's reattach does not hold it.
    receive(ws, "DraftMatchStart", {
      match_id: "m1", round: 1, game_code: FULL_KEY.game_code, full_key: FULL_KEY,
      player_token: TOKEN, your_player: 0, opponent_name: "Bo", opponent_player: 1,
    });
    expect(reattachFrames(ws)).toHaveLength(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(actionTexts(ws)).toEqual([text, text]);
    vi.useRealTimers();
    expect(await outcome()).toBe("never settled");

    acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: Q_PROMPT, view: W } });
    expect(await outcome()).toEqual({ resolvedWith: W });
    await vi.waitFor(async () => expect(await storedCommand()).toBeNull());
  });

  it("a resent legacy action's result never displaces a later view", async () => {
    const opening = createMockDraftView({ pick_number: 0 });
    const original = createMockDraftView({ pick_number: 1 });
    const later = createMockDraftView({ pick_number: 2 });
    const { adapter, ws } = await joined(3, opening);
    const views: DraftPlayerView[] = [];
    adapter.onEvent((event) => {
      if (event.type === "draftViewUpdated") views.push(event.view);
    });
    const outcome = trackRejection(adapter.submitPick(["x"]));
    await vi.waitFor(() => expect(actionTexts(ws)).toHaveLength(1));
    refuseCommand(ws, "DraftAction", { type: "ResultUnsaved" });
    // Another seat's operation released the held result: a later view arrives.
    receive(ws, "DraftStateUpdate", { view: later });
    await vi.waitFor(() => expect(adapter.currentDraftView).toEqual(later));

    acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: null, view: original } });
    // The command settles with its own result; the later view stays displayed.
    expect(await outcome()).toEqual({ resolvedWith: original });
    expect(adapter.currentDraftView).toEqual(later);
    expect(views).toEqual([later]);
    // Reach: the durable path ran, so the answer cleared the saved record.
    await vi.waitFor(async () => expect(await storedCommand()).toBeNull());
  });

  it("a resent legacy action's result shows when nothing newer arrived", async () => {
    const opening = createMockDraftView({ pick_number: 0 });
    const original = createMockDraftView({ pick_number: 1 });
    const { adapter, ws } = await joined(3, opening);
    const outcome = trackRejection(adapter.submitPick(["x"]));
    await vi.waitFor(() => expect(actionTexts(ws)).toHaveLength(1));
    refuseCommand(ws, "DraftAction", { type: "ResultUnsaved" });

    acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: null, view: original } });
    expect(await outcome()).toEqual({ resolvedWith: original });
    expect(adapter.currentDraftView).toEqual(original);
    await vi.waitFor(async () => expect(await storedCommand()).toBeNull());
  });

  it("stops resending when the socket closes", async () => {
    const { adapter, ws } = await joined(3);
    const { outcome, record } = await sentSelection(adapter, ws);
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    refuseCommand(ws, "DraftAction", { type: "ResultUnsaved" });
    lose(ws);
    await vi.advanceTimersByTimeAsync(20_000);
    expect(actionTexts(ws)).toHaveLength(1);
    vi.useRealTimers();
    expect(await outcome()).toMatchObject({ code: "WS_CLOSED" });
    expect(await storedCommand()).toEqual(record);
  });

  it("an unavailable store opens no socket for a fresh reattach", async () => {
    commandStore.load.mockResolvedValueOnce({ type: "readFailure", error: new Error("unavailable") });
    const opened = openedUrls.length;
    const adapter = fresh();
    await expect(adapter.reconnectDraft(CREDENTIAL)).rejects.toMatchObject({
      code: AdapterErrorCode.ACTION_NOT_SENT, message: SAVE_FAILED,
    });
    expect(commandStore.load).toHaveBeenCalledTimes(1);
    expect(openedUrls.length).toBe(opened);
    expect(MockWebSocket.last).toBeNull();

    // Positive: with the store readable and empty, a socket opens and nothing is asked.
    const { ws } = await freshReattach();
    expect(reattachFrames(ws)).toHaveLength(1);
    expect(reattachFrames(ws)[0]).not.toHaveProperty("pending_command");
  });

  it.each(["i: a match transition", "ii: a transition the unwritten reattach left", "iii: an incumbent swap"] as const)(
    "a reattach holds durable sends until its result (%s)",
    async (arm) => {
      const matchStart = (matchId: string) => ({
        match_id: matchId, round: 1, game_code: FULL_KEY.game_code, full_key: FULL_KEY,
        player_token: TOKEN, your_player: 0, opponent_name: "Bo", opponent_player: 1,
      });
      const { adapter, ws } = await joined(arm === "iii: an incumbent swap" ? 2 : 3);
      let answering = ws;
      let reconnecting: Promise<void> | null = null;
      if (arm === "i: a match transition") {
        receive(ws, "DraftMatchStart", matchStart("m1"));
      } else if (arm === "ii: a transition the unwritten reattach left") {
        MockWebSocket.last = null;
        reconnecting = adapter.reconnectDraft();
        void reconnecting.catch(() => undefined);
        const candidate = MockWebSocket.last!;
        let failWrite!: (error: Error) => void;
        candidate.sendReceipt = vi.fn(() => new Promise<void>((_, reject) => { failWrite = reject; }));
        candidate.dispatchSynthetic("message", SERVER_HELLO);
        await vi.waitFor(() => expect(candidate.sendReceipt).toHaveBeenCalledOnce());
        receive(ws, "DraftMatchStart", matchStart("m1"));
        failWrite(new Error("write failed"));
        await expect(reconnecting).rejects.toMatchObject({ message: "Failed to send setup frame" });
        // The incumbent attached the transition itself.
        expect(reattachFrames(ws)).toHaveLength(1);
      } else {
        receive(ws, "DraftMatchStart", matchStart("m1"));
        acceptCommand(ws, "ReconnectDraft", { type: "Reconnected", data: { view: Q, stream_generation: 3 } });
        MockWebSocket.last = null;
        reconnecting = adapter.reconnectDraft();
        void reconnecting.catch(() => undefined);
        const candidate = await openUntilSetup("ReconnectDraft");
        // The candidate is confirmed by the current match's transition: no
        // match reattach is sent, and the reattach's own result is still due.
        receive(candidate, "DraftMatchStart", matchStart("m1"));
        await drainArt();
        expect(reattachFrames(candidate)).toHaveLength(1);
        answering = candidate;
        // Hostile: a result carrying the reattach's id on the retired incumbent changes nothing.
        receive(ws, "DraftCommandAccepted", {
          request_id: sentRequestId(candidate, "ReconnectDraft"),
          result: { type: "Reconnected", data: { view: W, stream_generation: 9 } },
        });
      }
      const saves = commandStore.save.mock.calls.length;
      await expect(selectOnQ(adapter)).rejects.toMatchObject({
        code: AdapterErrorCode.ACTION_NOT_SENT, message: RECONNECTING,
      });
      expect(actionTexts(ws)).toEqual([]);
      expect(actionTexts(answering)).toEqual([]);
      expect(commandStore.save.mock.calls.length).toBe(saves);

      acceptCommand(answering, "ReconnectDraft", { type: "Reconnected", data: { view: Q, stream_generation: 4 } });
      if (reconnecting !== null && arm === "iii: an incumbent swap") await reconnecting;
      // Positive: the next selection is saved and sent under the new generation.
      const selecting = trackRejection(selectOnQ(adapter));
      await vi.waitFor(() => expect(actionTexts(answering)).toHaveLength(1));
      expect(commandStore.save.mock.calls.length).toBe(saves + 1);
      expect((JSON.parse(actionTexts(answering)[0]!) as { data: Record<string, unknown> }).data.stream_generation).toBe(4);
      expect(await storedCommand()).toMatchObject({ generation: 4 });
      void selecting;
    },
  );

  it("a displaced tab's save does not replace the current tab's record", async () => {
    const { adapter: first, ws: firstWs } = await joined(3);
    const { adapter: second, ws: secondWs } = await joined(4);
    const { record: current } = await sentSelection(second, secondWs);
    expect(current.generation).toBe(4);

    await expect(selectOnQ(first)).rejects.toMatchObject({
      code: AdapterErrorCode.ACTION_NOT_SENT, message: SAVE_FAILED,
    });
    // Reach: the displaced tab's save ran and was superseded.
    await expect(commandStore.save.mock.results.at(-1)!.value).resolves.toBe("superseded");
    expect(actionTexts(firstWs)).toEqual([]);
    expect(await storedCommand()).toEqual(current);

    const { ws: next } = await freshReattach();
    expect(reattachFrames(next)[0]).toMatchObject({
      pending_command: { stream_generation: 4, request_id: current.requestId },
    });
  });

  it("a displaced tab's save racing the current tab's does not replace its record", async () => {
    const { adapter: first, ws: firstWs } = await joined(3);
    const { adapter: second, ws: secondWs } = await joined(4);
    const held = gate<void>();
    const saveOnRelease = async (input: DraftPersistence.NativeDraftCommand) => {
      await held.promise;
      return real().savePendingNativeDraftCommand(input);
    };
    commandStore.save.mockImplementationOnce(saveOnRelease).mockImplementationOnce(saveOnRelease);
    const current = trackRejection(selectOnQ(second));
    const displaced = trackRejection(selectOnQ(first));
    // Both saves have begun before either completes: the current tab's first.
    await vi.waitFor(() => expect(commandStore.save).toHaveBeenCalledTimes(2));
    expect(commandStore.save.mock.calls.map(([input]) => (input as DraftPersistence.NativeDraftCommand).generation))
      .toEqual([4, 3]);
    held.release();
    const answers = await Promise.all(commandStore.save.mock.results.map(({ value }) => value as Promise<unknown>));

    const record = await storedCommand();
    expect(record).toMatchObject({ generation: 4, playerToken: TOKEN });
    await vi.waitFor(() => expect(actionTexts(secondWs)).toHaveLength(1));
    expect(actionTexts(secondWs)).toEqual([record?.frame]);
    expect(answers).toEqual(["saved", "superseded"]);
    expect(await displaced()).toMatchObject({ code: AdapterErrorCode.ACTION_NOT_SENT, message: SAVE_FAILED });
    expect(actionTexts(firstWs)).toEqual([]);
    void current;
  });

  it("a socket lost during the save writes nothing and keeps the record", async () => {
    const { adapter, ws } = await joined(3);
    const held = gate<void>();
    commandStore.save.mockImplementationOnce(async (input: DraftPersistence.NativeDraftCommand) => {
      await held.promise;
      return real().savePendingNativeDraftCommand(input);
    });
    const sends = ws.send.mock.calls.length;
    const outcome = trackRejection(selectOnQ(adapter));
    await vi.waitFor(() => expect(commandStore.save).toHaveBeenCalledTimes(1));
    lose(ws);
    held.release();
    expect(await outcome()).toMatchObject({ code: "WS_CLOSED" });
    await vi.waitFor(async () => expect(await storedCommand()).not.toBeNull());
    expect(ws.send.mock.calls.length).toBe(sends);
    const record = (await storedCommand())!;

    const { ws: next, reconnecting } = await freshReattach();
    expect(reattachFrames(next)[0]).toMatchObject({
      pending_command: { stream_generation: 3, request_id: record.requestId },
    });
    acceptCommand(next, "ReconnectDraft", {
      type: "Reconnected", data: { view: Q, stream_generation: 4, pending_command: { type: "NotCommitted" } },
    });
    await reconnecting;
    await vi.waitFor(async () => expect(await storedCommand()).toBeNull());
  });

  it("a reattach that begins during the save writes nothing", async () => {
    const { adapter, ws } = await joined(3);
    const held = gate<void>();
    commandStore.save.mockImplementationOnce(async (input: DraftPersistence.NativeDraftCommand) => {
      await held.promise;
      return real().savePendingNativeDraftCommand(input);
    });
    const outcome = trackRejection(selectOnQ(adapter));
    await vi.waitFor(() => expect(commandStore.save).toHaveBeenCalledTimes(1));
    receive(ws, "DraftMatchStart", {
      match_id: "m1", round: 1, game_code: FULL_KEY.game_code, full_key: FULL_KEY,
      player_token: TOKEN, your_player: 0, opponent_name: "Bo", opponent_player: 1,
    });
    expect(reattachFrames(ws)).toHaveLength(1);
    held.release();
    // The real save runs after the release; its answer precedes the outcome.
    await expect(commandStore.save.mock.results[0]!.value).resolves.toBe("saved");
    expect(await outcome()).toMatchObject({ code: AdapterErrorCode.ACTION_NOT_SENT, message: RECONNECTING });
    expect(actionTexts(ws)).toEqual([]);
    await vi.waitFor(async () => expect(await storedCommand()).not.toBeNull());
  });

  it("a generation granted during the save holds the action back and keeps it to ask about", async () => {
    const { adapter, ws } = await joined(3);
    const held = gate<void>();
    commandStore.save.mockImplementationOnce(async (input: DraftPersistence.NativeDraftCommand) => {
      await held.promise;
      return real().savePendingNativeDraftCommand(input);
    });
    const outcome = trackRejection(selectOnQ(adapter));
    await vi.waitFor(() => expect(commandStore.save).toHaveBeenCalledTimes(1));
    // The match transition's reattach is sent and answered before the save
    // ends: the seat now holds generation 4 and no reattach is outstanding.
    receive(ws, "DraftMatchStart", {
      match_id: "m1", round: 1, game_code: FULL_KEY.game_code, full_key: FULL_KEY,
      player_token: TOKEN, your_player: 0, opponent_name: "Bo", opponent_player: 1,
    });
    expect(reattachFrames(ws)).toHaveLength(1);
    acceptCommand(ws, "ReconnectDraft", { type: "Reconnected", data: { view: Q, stream_generation: 4 } });
    held.release();
    await expect(commandStore.save.mock.results[0]!.value).resolves.toBe("saved");
    expect(await outcome()).toMatchObject({ code: AdapterErrorCode.ACTION_NOT_SENT, message: RECONNECTING });
    expect(actionTexts(ws)).toEqual([]);
    const record = (await storedCommand())!;
    expect(record).toMatchObject({ generation: 3 });

    // The seat's next reattach asks about the action it saved and never sent.
    MockWebSocket.last = null;
    void adapter.reconnectDraft().catch(() => undefined);
    const candidate = await openUntilSetup("ReconnectDraft");
    expect(reattachFrames(candidate)[0]).toMatchObject({
      pending_command: { stream_generation: 3, request_id: record.requestId },
    });
  });

  it("a socket closing during the save writes nothing and announces nothing", async () => {
    const { adapter, ws } = await joined(3);
    const errors: string[] = [];
    adapter.onEvent((event) => {
      if (event.type === "error") errors.push(event.message);
    });
    const held = gate<void>();
    commandStore.save.mockImplementationOnce(async (input: DraftPersistence.NativeDraftCommand) => {
      await held.promise;
      return real().savePendingNativeDraftCommand(input);
    });
    const sends = ws.send.mock.calls.length;
    const outcome = trackRejection(selectOnQ(adapter));
    await vi.waitFor(() => expect(commandStore.save).toHaveBeenCalledTimes(1));
    // The transport has begun closing; its close event has not arrived.
    ws.readyState = MockWebSocket.CLOSING;
    held.release();
    await expect(commandStore.save.mock.results[0]!.value).resolves.toBe("saved");
    expect(await outcome()).toMatchObject({ code: "WS_CLOSED", message: "Failed to send draft action" });
    expect(ws.send.mock.calls.length).toBe(sends);
    // Settled before any write was tried, so no write failure is announced.
    expect(errors).toEqual([]);
    expect(await storedCommand()).toMatchObject({ generation: 3 });
  });

  it("an action started after the socket closed saves nothing over the sent one", async () => {
    const { adapter, ws } = await joined(3);
    const { outcome, record } = await sentSelection(adapter, ws);
    lose(ws);
    expect(await outcome()).toMatchObject({ code: "WS_CLOSED" });
    await expect(selectOnQ(adapter)).rejects.toMatchObject({ code: "WS_CLOSED", message: "Failed to send draft action" });
    expect(commandStore.save).toHaveBeenCalledTimes(1);
    expect(await storedCommand()).toEqual(record);
  });

  it("a fresh reattach with a malformed record asks nothing and replaces it", async () => {
    const stored = { endpoint: ENDPOINT, draftCode: CODE, seatIndex: 2, playerToken: TOKEN, generation: "three" };
    await idbSet(COMMAND_KEY, stored, getDraftStore());

    const { adapter, ws, reconnecting } = await freshReattach();
    expect(commandStore.load).toHaveBeenCalledTimes(1);
    expect(reattachFrames(ws)).toHaveLength(1);
    expect(reattachFrames(ws)[0]).not.toHaveProperty("pending_command");
    await expect(idbGet(COMMAND_KEY, getDraftStore())).resolves.toEqual(stored);
    acceptCommand(ws, "ReconnectDraft", { type: "Reconnected", data: { view: Q, stream_generation: 5 } });
    await reconnecting;

    const selecting = trackRejection(selectOnQ(adapter));
    await vi.waitFor(() => expect(actionTexts(ws)).toHaveLength(1));
    await expect(commandStore.save.mock.results[0]!.value).resolves.toBe("saved");
    const record = await storedCommand();
    expect(record).toMatchObject({ generation: 5 });
    expect(actionTexts(ws)).toEqual([record?.frame]);
    void selecting;
  });

  it.each([
    ["Committed", { type: "Committed", data: { prompt_id: null, view: Q } }],
    ["NotCommitted", { type: "NotCommitted" }],
    ["ReceiptExpired", { type: "ReceiptExpired" }],
  ] as const)("a fresh reattach asks about a command saved five hours earlier: %s", async (_label, answer) => {
    await real().savePendingNativeDraftCommand({
      ...SEAT, generation: 2, requestId: 9,
      frame: savedFrame(2, 9, { type: "Pick", data: { seat: 2, card_instance_ids: ["s2-r0-a"] } }),
    });
    const saved = await idbGet(COMMAND_KEY, getDraftStore()) as PendingNativeDraftCommand;
    const aged = { ...saved, timestamp: saved.timestamp - 5 * 60 * 60 * 1000 };
    await idbSet(COMMAND_KEY, aged, getDraftStore());
    // Reach: the aged record is stored at the seat's key before the reattach reads it.
    await expect(idbGet(COMMAND_KEY, getDraftStore())).resolves.toEqual(aged);

    const { adapter, ws, reconnecting } = await freshReattach();
    expect(commandStore.load).toHaveBeenCalledTimes(1);
    expect(reattachFrames(ws)).toEqual([{
      draft_code: CODE, player_token: TOKEN, request_id: sentRequestId(ws, "ReconnectDraft"),
      pending_command: { stream_generation: 2, request_id: 9 },
    }]);
    acceptCommand(ws, "ReconnectDraft", {
      type: "Reconnected", data: { view: Q, stream_generation: 5, pending_command: answer },
    });
    await reconnecting;
    await vi.waitFor(async () => expect(await storedCommand()).toBeNull());

    const selecting = trackRejection(selectOnQ(adapter));
    await vi.waitFor(() => expect(actionTexts(ws)).toHaveLength(1));
    const record = await storedCommand();
    expect(record).toMatchObject({ generation: 5 });
    expect(actionTexts(ws)).toEqual([record?.frame]);
    void selecting;
  });

  describe("the refusal of a match attachment", () => {
    const ENDED = "This match game has already ended";
    const EXPIRED = "Reconnect grace period expired";
    const MATCH_START = {
      match_id: "m1", round: 1, game_code: FULL_KEY.game_code, full_key: FULL_KEY,
      player_token: TOKEN, your_player: 0, opponent_name: "Bo", opponent_player: 1,
    };

    function recordEvents(adapter: ServerDraftAdapter): ServerDraftAdapterEvent[] {
      const events: ServerDraftAdapterEvent[] = [];
      adapter.onEvent((event) => events.push(event));
      return events;
    }

    /** The seat's next selection: saved and written under `generation` on `ws`, then applied. */
    async function nextSelectionUnder(adapter: ServerDraftAdapter, ws: MockWebSocket, generation: number): Promise<void> {
      const selecting = selectOnQ(adapter);
      await vi.waitFor(() => expect(actionTexts(ws)).toHaveLength(1));
      expect((JSON.parse(actionTexts(ws)[0]!) as { data: Record<string, unknown> }).data.stream_generation).toBe(generation);
      expect(await storedCommand()).toMatchObject({ generation });
      acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: Q_PROMPT, view: W } });
      await expect(selecting).resolves.toEqual(W);
    }

    it("surfaces the refusal after a match transition's reattach, which keeps its grant", async () => {
      const { adapter, ws } = await joined(3);
      const events = recordEvents(adapter);
      receive(ws, "DraftMatchStart", MATCH_START);
      // Reach: the transition wrote its reattach.
      expect(reattachFrames(ws)).toHaveLength(1);
      acceptCommand(ws, "ReconnectDraft", { type: "Reconnected", data: { view: Q, stream_generation: 4, server_now_ms: 1000 } });
      receive(ws, "RequestRejected", { reason: ENDED });
      expect(events.at(-1)).toEqual({ type: "error", message: ENDED });
      expect(events.map(({ type }) => type)).not.toContain("draftActionRejected");
      expect(adapter.currentMatchIdentity).toBeNull();
      await nextSelectionUnder(adapter, ws, 4);
    });

    it("surfaces a refusal no reattach awaits, and nothing from a retired socket", async () => {
      const { adapter, ws } = await joined(3);
      const events = recordEvents(adapter);
      receive(ws, "RequestRejected", { reason: ENDED });
      expect(events).toEqual([{ type: "error", message: ENDED }]);
      // A reason that is not text surfaces nothing.
      receive(ws, "RequestRejected", { reason: 7 });
      expect(events).toHaveLength(1);

      const { outcome } = await sentSelection(adapter, ws);
      MockWebSocket.last = null;
      const reconnecting = adapter.reconnectDraft();
      const candidate = await openUntilSetup("ReconnectDraft");
      acceptCommand(candidate, "ReconnectDraft", { type: "Reconnected", data: { view: Q, stream_generation: 4 } });
      await reconnecting;
      events.length = 0;
      receive(ws, "RequestRejected", { reason: ENDED });
      expect(events.filter(({ type }) => type === "error")).toEqual([]);
      // Reach: the retired socket still answers its own command.
      acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: Q_PROMPT, view: W } });
      expect(await outcome()).toEqual({ resolvedWith: W });
    });

    it.each(
      (["a reload", "a reconnect on the same adapter"] as const).flatMap((route) => [
        [route, "Committed", { type: "Committed", data: { prompt_id: Q_PROMPT, view: Q } }],
        [route, "NotCommitted", { type: "NotCommitted" }],
        [route, "ReceiptExpired", { type: "ReceiptExpired" }],
      ] as const),
    )("settles %s that asked about a command, then surfaces its refusal (%s)", async (route, _label, answer) => {
      const { adapter, ws } = await joined(3);
      const { outcome, record } = await sentSelection(adapter, ws);
      lose(ws);
      expect(await outcome()).toMatchObject({ code: "WS_CLOSED" });

      let reattached: ServerDraftAdapter;
      let next: MockWebSocket;
      let reconnecting: Promise<void>;
      let events: ServerDraftAdapterEvent[];
      if (route === "a reload") {
        ({ adapter: reattached, ws: next, reconnecting, events } = await freshReattach());
      } else {
        reattached = adapter;
        events = recordEvents(adapter);
        MockWebSocket.last = null;
        reconnecting = adapter.reconnectDraft();
        void reconnecting.catch(() => undefined);
        next = await openUntilSetup("ReconnectDraft");
      }
      // Reach: the reattach asked about the saved command.
      expect(reattachFrames(next)[0]).toMatchObject({ pending_command: { stream_generation: 3, request_id: record.requestId } });
      acceptCommand(next, "ReconnectDraft", {
        type: "Reconnected", data: { view: Q, stream_generation: 4, pending_command: answer },
      });
      receive(next, "RequestRejected", { reason: EXPIRED });
      await expect(reconnecting).resolves.toBeUndefined();
      expect(reattached.currentDraftView).toEqual(Q);
      const types = events.map(({ type }) => type);
      expect(types.lastIndexOf("draftViewUpdated")).toBeLessThan(types.lastIndexOf("error"));
      expect(events.at(-1)).toEqual({ type: "error", message: EXPIRED });
      await vi.waitFor(async () => expect(await storedCommand()).toBeNull());
      await nextSelectionUnder(reattached, next, 4);
    });

    it("surfaces the refusal of a transition deferred to an open reattach, after the reattach settles", async () => {
      const { adapter, ws } = await joined(3);
      const events = recordEvents(adapter);
      MockWebSocket.last = null;
      const reconnecting = adapter.reconnectDraft();
      const candidate = await openUntilSetup("ReconnectDraft");
      receive(ws, "DraftMatchStart", MATCH_START);
      // Reach: the incumbent wrote no reattach of its own; the server attaches the match on the candidate.
      expect(reattachFrames(ws)).toEqual([]);
      acceptCommand(candidate, "ReconnectDraft", { type: "Reconnected", data: { view: Q, stream_generation: 4 } });
      receive(candidate, "RequestRejected", { reason: ENDED });
      await expect(reconnecting).resolves.toBeUndefined();
      expect(events.at(-1)).toEqual({ type: "error", message: ENDED });
      // The incumbent is retired: its frames no longer reach the display.
      receive(ws, "DraftStateUpdate", { view: W });
      expect(adapter.currentDraftView).toEqual(Q);
      await nextSelectionUnder(adapter, candidate, 4);
    });
  });

  describe("a save that ends after another attachment", () => {
    function holdNextSave() {
      const held = gate<void>();
      commandStore.save.mockImplementationOnce(async (input: DraftPersistence.NativeDraftCommand) => {
        await held.promise;
        return real().savePendingNativeDraftCommand(input);
      });
      return held;
    }

    /** The next reattach `adapter` writes from memory, after its current socket is lost. */
    async function nextReattachFrame(adapter: ServerDraftAdapter, current: MockWebSocket) {
      lose(current);
      MockWebSocket.last = null;
      void adapter.reconnectDraft().catch(() => undefined);
      const candidate = await openUntilSetup("ReconnectDraft");
      return reattachFrames(candidate)[0];
    }

    it.each(["a create", "a join after the socket's close"] as const)(
      "leaves another seat's recovery question untouched (%s)",
      async (route) => {
        const { adapter, ws } = await joined(3);
        const held = holdNextSave();
        const outcome = trackRejection(selectOnQ(adapter));
        await vi.waitFor(() => expect(commandStore.save).toHaveBeenCalledTimes(1));

        MockWebSocket.last = null;
        let other: MockWebSocket;
        if (route === "a create") {
          const creating = adapter.createDraft({
            displayName: "Cara", setCodes: ["MKM"], kind: "Premier", public: true,
            tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
          });
          other = await openUntilSetup("CreateDraftWithSettings");
          acceptCommand(other, "CreateDraftWithSettings", {
            type: "Created", data: { draft_code: "OTHER1", player_token: "tok-other", seat_index: 0, stream_generation: 1 },
          });
          await creating;
        } else {
          lose(ws);
          const joining = adapter.joinDraft("OTHER1", "Cara");
          other = await openUntilSetup("JoinDraftWithPassword");
          acceptCommand(other, "JoinDraftWithPassword", {
            type: "Joined",
            data: {
              draft_code: "OTHER1", player_token: "tok-other", seat_index: 5,
              view: createMockDraftView({ status: "Lobby" }), stream_generation: 1,
            },
          });
          await joining;
        }
        held.release();
        // Reach: the late save completed, under the first seat's own key.
        await expect(commandStore.save.mock.results[0]!.value).resolves.toBe("saved");
        expect(await outcome()).toMatchObject({ code: "WS_CLOSED" });
        expect(await storedCommand()).toMatchObject({ generation: 3 });
        expect(adapter.credential).toMatchObject({ draftCode: "OTHER1" });

        expect(await nextReattachFrame(adapter, other)).not.toHaveProperty("pending_command");
      },
    );

    it("keeps the same seat's late save to ask about across a reconnect's newer grant", async () => {
      const { adapter, ws } = await joined(3);
      const held = holdNextSave();
      const outcome = trackRejection(selectOnQ(adapter));
      await vi.waitFor(() => expect(commandStore.save).toHaveBeenCalledTimes(1));
      lose(ws);
      MockWebSocket.last = null;
      const reconnecting = adapter.reconnectDraft();
      const candidate = await openUntilSetup("ReconnectDraft");
      // Reach: the save had not ended, so this reattach asked nothing.
      expect(reattachFrames(candidate)[0]).not.toHaveProperty("pending_command");
      acceptCommand(candidate, "ReconnectDraft", { type: "Reconnected", data: { view: Q, stream_generation: 4 } });
      await reconnecting;
      held.release();
      await expect(commandStore.save.mock.results[0]!.value).resolves.toBe("saved");
      expect(await outcome()).toMatchObject({ code: "WS_CLOSED" });
      const record = (await storedCommand())!;
      expect(record).toMatchObject({ generation: 3 });

      expect(await nextReattachFrame(adapter, candidate)).toMatchObject({
        pending_command: { stream_generation: 3, request_id: record.requestId },
      });
    });
  });

  it("a legacy seat's action answered ResultUnsaved is refused, not resent", async () => {
    // Labelled hostile: the server sends ResultUnsaved only to a held stream key.
    const { adapter, ws } = await joined(undefined, createMockDraftView({ pick_number: 1 }));
    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    const picking = adapter.submitPick(["x"]);
    const settled = picking.then(() => "resolved", (error: unknown) => error);
    // Reach: the legacy frame was the action's own.
    expect(actionTexts(ws)).toHaveLength(1);
    refuseCommand(ws, "DraftAction", { type: "ResultUnsaved" });
    await expect(settled).resolves.toMatchObject({ code: AdapterErrorCode.ACTION_NOT_SENT, message: SAVE_FAILED });
    await vi.advanceTimersByTimeAsync(1000);
    expect(actionTexts(ws)).toHaveLength(1);
  });

  it.each(["dispose", "join", "a second reattach"] as const)(
    "a reattach overtaken during its record read writes nothing (%s)",
    async (overtaker) => {
      const held = gate<void>();
      commandStore.load.mockImplementationOnce(async (seat: DraftPersistence.NativeDraftCommandSeat) => {
        await held.promise;
        return real().loadPendingNativeDraftCommand(seat);
      });
      const opened = openedUrls.length;
      const adapter = fresh();
      const outcome = trackRejection(adapter.reconnectDraft(CREDENTIAL));
      await vi.waitFor(() => expect(commandStore.load).toHaveBeenCalledTimes(1));
      expect(openedUrls.length).toBe(opened);

      let later: MockWebSocket | null = null;
      if (overtaker === "dispose") {
        adapter.dispose();
      } else if (overtaker === "join") {
        void adapter.joinDraft(CODE, "Cara").catch(() => undefined);
        later = await openUntilSetup("JoinDraftWithPassword");
      } else {
        void adapter.reconnectDraft(CREDENTIAL).catch(() => undefined);
        later = await openUntilSetup("ReconnectDraft");
        expect(commandStore.load).toHaveBeenCalledTimes(2);
      }
      held.release();
      await drainArt();
      await new Promise((settle) => setTimeout(settle, 20));

      if (overtaker === "dispose") {
        expect(await outcome()).toMatchObject({ code: "WS_CLOSED", message: "Adapter disposed before draft started" });
        expect(openedUrls.length).toBe(opened);
        expect(MockWebSocket.last).toBeNull();
      } else {
        expect(await outcome()).toMatchObject({
          code: "WS_CLOSED", message: "Draft attachment superseded by a new operation",
        });
        expect(openedUrls.length).toBe(opened + 1);
        expect(MockWebSocket.last).toBe(later);
        expect(reattachFrames(later!)).toHaveLength(overtaker === "join" ? 0 : 1);
      }
    },
  );

  it("a reattach with no interleaving dials only after its record read", async () => {
    const held = gate<void>();
    commandStore.load.mockImplementationOnce(async (seat: DraftPersistence.NativeDraftCommandSeat) => {
      await held.promise;
      return real().loadPendingNativeDraftCommand(seat);
    });
    const opened = openedUrls.length;
    const adapter = fresh();
    void adapter.reconnectDraft(CREDENTIAL).catch(() => undefined);
    await vi.waitFor(() => expect(commandStore.load).toHaveBeenCalledTimes(1));
    await drainArt();
    expect(openedUrls.length).toBe(opened);
    held.release();
    const ws = await openUntilSetup("ReconnectDraft");
    expect(openedUrls.length).toBe(opened + 1);
    expect(reattachFrames(ws)).toHaveLength(1);
  });

  it("an attached seat asks about its own unanswered command", async () => {
    const { adapter, ws } = await joined(3);
    const { outcome, record } = await sentSelection(adapter, ws);
    lose(ws);
    expect(await outcome()).toMatchObject({ code: "WS_CLOSED" });
    // Another tab's fresh reattach and send left the seat's record at generation 5.
    const other = {
      ...SEAT, generation: 5, requestId: 1,
      frame: savedFrame(5, 1, { type: "Pick", data: { seat: 2, card_instance_ids: ["s2-r0-a"] } }),
    };
    await expect(real().savePendingNativeDraftCommand(other)).resolves.toBe("saved");

    MockWebSocket.last = null;
    const reconnecting = adapter.reconnectDraft();
    // Dialled within the call: no store read precedes the socket.
    expect(MockWebSocket.last).not.toBeNull();
    const candidate = await openUntilSetup("ReconnectDraft");
    expect(reattachFrames(candidate)[0]).toMatchObject({
      pending_command: { stream_generation: 3, request_id: record.requestId },
    });
    expect(commandStore.load).not.toHaveBeenCalled();
    acceptCommand(candidate, "ReconnectDraft", {
      type: "Reconnected", data: { view: Q, stream_generation: 6, pending_command: { type: "NotCommitted" } },
    });
    await reconnecting;
    await drainArt();
    await new Promise((settle) => setTimeout(settle, 20));
    expect(await storedCommand()).toMatchObject({ generation: 5, requestId: 1 });

    // Positive: the answer cleared what it remembered, so the next reattach asks nothing.
    MockWebSocket.last = null;
    void adapter.reconnectDraft().catch(() => undefined);
    const again = await openUntilSetup("ReconnectDraft");
    expect(reattachFrames(again)[0]).not.toHaveProperty("pending_command");
  });

  it("a recovered result never displaces the reattach's own view", async () => {
    // Labelled: the shape a pod that is not FIFO answers once its seats hold
    // streams; its views carry no revision, and a pick inside one round's
    // drafting has an equal display key.
    const pick = { type: "Pick", data: { seat: 2, card_instance_ids: ["x"] } };
    await expect(real().savePendingNativeDraftCommand({
      ...SEAT, generation: 3, requestId: 7, frame: savedFrame(3, 7, pick),
    })).resolves.toBe("saved");
    const first = createMockDraftView({ pick_number: 1 });
    const second = createMockDraftView({ pick_number: 2 });

    const { adapter, ws, reconnecting, views } = await freshReattach();
    expect(reattachFrames(ws)[0]).toMatchObject({ pending_command: { stream_generation: 3, request_id: 7 } });
    acceptCommand(ws, "ReconnectDraft", {
      type: "Reconnected",
      data: { view: second, stream_generation: 4, pending_command: { type: "Committed", data: { prompt_id: null, view: first } } },
    });
    await reconnecting;
    expect(adapter.currentDraftView).toEqual(second);
    expect(views).toEqual([second]);
    // Reach: the outcome's prompt (none, as the pick answered) matched, so Committed cleared it.
    await vi.waitFor(async () => expect(await storedCommand()).toBeNull());
  });

  it.each(
    (["a create", "a join", "a reattach", "a match transition's reattach"] as const)
      .flatMap((arm) => [[arm, 0], [arm, "3"]] as const),
  )("an attachment result naming an invalid stream is refused (%s, %j)", async (arm, generation) => {
    const INVALID_STREAM = "The server named an invalid draft command stream";
    // An attachment that holds no seat yet starts from a fresh adapter, as
    // production builds one per create or join; a reattach starts from a seat granted 3.
    const seated = arm === "a reattach" || arm === "a match transition's reattach";
    const { adapter, ws } = seated ? await joined(3) : { adapter: fresh(), ws: null };
    const events: ServerDraftAdapterEvent[] = [];
    adapter.onEvent((event) => events.push(event));
    let settled: (() => Promise<unknown>) | null = null;
    let answering: MockWebSocket;
    let answer: () => void;
    if (arm === "a create") {
      MockWebSocket.last = null;
      settled = trackRejection(adapter.createDraft({
        displayName: "Cara", setCodes: ["MKM"], kind: "Premier", public: true,
        tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
      }));
      answering = await openUntilSetup("CreateDraftWithSettings");
      answer = () => acceptCommand(answering, "CreateDraftWithSettings", {
        type: "Created",
        data: { draft_code: CODE, player_token: TOKEN, seat_index: 2, stream_generation: generation },
      } as unknown as DraftCommandResult);
    } else if (arm === "a join") {
      MockWebSocket.last = null;
      settled = trackRejection(adapter.joinDraft(CODE, "Cara"));
      answering = await openUntilSetup("JoinDraftWithPassword");
      answer = () => acceptCommand(answering, "JoinDraftWithPassword", {
        type: "Joined",
        data: { draft_code: CODE, player_token: TOKEN, seat_index: 2, view: Q, stream_generation: generation },
      } as unknown as DraftCommandResult);
    } else if (arm === "a reattach") {
      MockWebSocket.last = null;
      settled = trackRejection(adapter.reconnectDraft());
      answering = await openUntilSetup("ReconnectDraft");
      answer = () => acceptCommand(answering, "ReconnectDraft", {
        type: "Reconnected", data: { view: W, stream_generation: generation },
      } as unknown as DraftCommandResult);
    } else {
      answering = ws!;
      receive(answering, "DraftMatchStart", {
        match_id: "m1", round: 1, game_code: FULL_KEY.game_code, full_key: FULL_KEY,
        player_token: TOKEN, your_player: 0, opponent_name: "Bo", opponent_player: 1,
      });
      expect(reattachFrames(answering)).toHaveLength(1);
      answer = () => acceptCommand(answering, "ReconnectDraft", {
        type: "Reconnected", data: { view: W, stream_generation: generation },
      } as unknown as DraftCommandResult);
    }
    events.length = 0;
    answer();
    if (settled !== null) {
      expect(await settled()).toMatchObject({ code: "ACTION_REJECTED", message: INVALID_STREAM });
    }
    await drainArt();
    // Nothing is displayed or announced. A reattach's socket is adopted on the
    // answer's arrival and names its server, as it does for any answer.
    expect(events.filter(({ type }) => type !== "serverHello")).toEqual([]);
    expect(adapter.currentDraftView).toEqual(seated ? Q : null);

    // The seat's stream is unchanged: the next selection takes the path it took before.
    if (!seated) {
      await expect(selectOnQ(adapter)).rejects.toMatchObject({ code: "PHASE_ERROR", message: "Not in a draft session" });
      expect(commandStore.save).not.toHaveBeenCalled();
      expect(actionTexts(answering)).toEqual([]);
      return;
    }
    const sockets = [...new Set([ws!, answering])];
    const selecting = trackRejection(selectOnQ(adapter));
    await vi.waitFor(() => expect(sockets.flatMap(actionTexts)).toHaveLength(1));
    expect(commandStore.save).toHaveBeenCalledTimes(1);
    const record = await storedCommand();
    expect(record).toMatchObject({ generation: 3 });
    expect(sockets.flatMap(actionTexts)).toEqual([record?.frame]);
    void selecting;
  });

  describe("the readings the server publishes beside a view", () => {
    /** Readings as the server publishes them: offers on the host's seat alone. */
    function readings(filled: number[], start: string, replace?: number[], override: string[] = []): NativeDraftReadings {
      return {
        start: { filled_seats: filled, start },
        ...(replace === undefined ? {} : { host_offers: { replace_seats: replace, override_matches: override } }),
      } as NativeDraftReadings;
    }

    const READ_A = readings([0, 1], "WaitsForSeats", [1]);
    const READ_B = readings([0, 1, 2], "Admitted", [1, 2]);
    const READ_E = readings([0, 1, 2, 3], "PastLobby", [3], ["m1"]);

    function update(ws: MockWebSocket, view: DraftPlayerView, published?: unknown): void {
      receive(ws, "DraftStateUpdate", { view, ...(published === undefined ? {} : { readings: published }) });
    }

    function announced(adapter: ServerDraftAdapter): { views: DraftPlayerView[]; events: ServerDraftAdapterEvent[] } {
      const views: DraftPlayerView[] = [];
      const events: ServerDraftAdapterEvent[] = [];
      adapter.onEvent((event) => {
        events.push(event);
        if (event.type === "draftViewUpdated") views.push(event.view);
      });
      return { views, events };
    }

    /** A legacy adapter holding seat 0 of `CODE`, created and answered. */
    async function createdSeat(): Promise<{ adapter: ServerDraftAdapter; ws: MockWebSocket }> {
      MockWebSocket.last = null;
      const adapter = fresh();
      const creating = adapter.createDraft({
        displayName: "Host", setCodes: ["MKM"], kind: "Premier", public: false,
        tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 4,
      });
      const ws = await openUntilSetup("CreateDraftWithSettings");
      answerCreated(ws, { draft_code: CODE, player_token: "tok-host", seat_index: 0 });
      await creating;
      return { adapter, ws };
    }

    it("admits an update's readings with its view", async () => {
      const { adapter, ws } = await joined(3);
      const { views } = announced(adapter);
      update(ws, W, READ_E);
      // Reach: the update was displayed and announced.
      expect(views).toHaveLength(1);
      expect(adapter.currentDraftView).toBe(views[0]);
      expect(nativeDraftReadingsOf(adapter.currentDraftView!)).toEqual(READ_E);
      expect(nativeDraftReadingsOf(views[0]!)).toEqual(READ_E);
    });

    it("admits a join's readings with its view", async () => {
      const guest = readings([0, 2], "WaitsForSeats");
      const { adapter } = await joined(3, Q, guest);
      // Reach: the join's seat is held.
      expect(adapter.credential?.seatIndex).toBe(2);
      expect(nativeDraftReadingsOf(adapter.currentDraftView!)).toEqual(guest);
      expect(nativeDraftReadingsOf(adapter.currentDraftView!)?.host_offers).toBeUndefined();
    });

    it("admits a reattach's readings with its view", async () => {
      const { adapter, ws, reconnecting, views } = await freshReattach();
      acceptCommand(ws, "ReconnectDraft", { type: "Reconnected", data: { view: W, stream_generation: 4, readings: READ_E } });
      // Reach: the reattach settled, granted.
      await expect(reconnecting).resolves.toBeUndefined();
      expect(views).toHaveLength(1);
      expect(nativeDraftReadingsOf(adapter.currentDraftView!)).toEqual(READ_E);
      expect(nativeDraftReadingsOf(views[0]!)).toEqual(READ_E);
    });

    it("admits an applied command's readings with its view", async () => {
      const { adapter, ws } = await joined(undefined, lobbyView(false));
      const replacing = adapter.replaceSeatWithBot(2);
      // Reach: the frame was written.
      expect(JSON.parse(actionTexts(ws)[0]!)).toMatchObject({ data: { action: { type: "ReplaceSeatWithBot", data: { seat: 2 } } } });
      acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: null, view: lobbyView(true), readings: READ_B } });
      const view = await replacing;
      expect(nativeDraftReadingsOf(view)).toEqual(READ_B);
      expect(adapter.currentDraftView).toBe(view);
    });

    it("shows the reattach's own readings over a recovered result's", async () => {
      const RQ = readings([0, 1], "PastLobby", [1]);
      const RW = readings([0, 1, 2], "PastLobby", [2]);
      for (const arm of ["realistic", "hostile"] as const) {
        const { adapter, ws } = await joined(3);
        const { outcome } = await sentSelection(adapter, ws);
        lose(ws);
        await outcome();

        const { adapter: reattached, ws: next, reconnecting } = await freshReattach();
        // Labelled hostile: the server never recovers a view newer than the reattach's own.
        const [recovered, own] = arm === "realistic" ? [[Q, RQ], [W, RW]] as const : [[W, RW], [Q, RQ]] as const;
        acceptCommand(next, "ReconnectDraft", {
          type: "Reconnected",
          data: {
            view: own[0], readings: own[1], stream_generation: 4,
            pending_command: { type: "Committed", data: { prompt_id: Q_PROMPT, view: recovered[0], readings: recovered[1] } },
          },
        });
        await expect(reconnecting).resolves.toBeUndefined();
        // Reach: the outcome's prompt matched, so Committed cleared the record.
        await vi.waitFor(async () => expect(await storedCommand()).toBeNull());
        expect(reattached.currentDraftView).toEqual(W);
        expect(nativeDraftReadingsOf(reattached.currentDraftView!)).toEqual(RW);
      }
    });

    it("shows an equal revision's newer readings, on either flow", async () => {
      const { adapter, ws } = await joined(3);
      const fifo = announced(adapter);
      update(ws, Q, READ_A);
      // Reach: the first frame was displayed.
      expect(nativeDraftReadingsOf(adapter.currentDraftView!)).toEqual(READ_A);
      update(ws, Q, READ_B);
      expect(fifo.views).toHaveLength(2);
      expect(nativeDraftReadingsOf(adapter.currentDraftView!)).toEqual(READ_B);

      const drafting = createMockDraftView({ pick_number: 1 });
      const { adapter: legacy, ws: legacyWs } = await joined(undefined, drafting);
      const shown = announced(legacy);
      update(legacyWs, drafting, READ_A);
      expect(nativeDraftReadingsOf(legacy.currentDraftView!)).toEqual(READ_A);
      update(legacyWs, drafting, READ_B);
      expect(shown.views).toHaveLength(2);
      expect(nativeDraftReadingsOf(legacy.currentDraftView!)).toEqual(READ_B);
    });

    it("never shows an older frame's readings with the displayed view", async () => {
      const { adapter, ws } = await joined(3);
      const { events } = announced(adapter);
      update(ws, W, READ_E);
      update(ws, Q, READ_A);
      // Reach: the older frame was admitted, not refused.
      expect(events.map(({ type }) => type)).not.toContain("incompatible");
      expect(adapter.currentDraftView).toEqual(W);
      expect(nativeDraftReadingsOf(adapter.currentDraftView!)).toEqual(READ_E);
    });

    it("shows no readings for a frame without them or with readings not in the server's shape", async () => {
      const { adapter, ws } = await joined(3);
      const { views } = announced(adapter);
      update(ws, W, READ_E);
      expect(nativeDraftReadingsOf(adapter.currentDraftView!)).toEqual(READ_E);
      const frames: [string, unknown][] = [
        ["none", undefined],
        ["an unknown start", { start: { filled_seats: [0], start: "Started" } }],
        ["a negative seat", { start: { filled_seats: [-1], start: "Admitted" } }],
      ];
      for (const [index, [_label, published]] of frames.entries()) {
        update(ws, W, published);
        // Reach: each frame was displayed.
        expect(views).toHaveLength(index + 2);
        expect(nativeDraftReadingsOf(adapter.currentDraftView!)).toBeNull();
      }
    });

    it("never displays a resent action's original readings over a later frame's", async () => {
      const { adapter, ws } = await joined(3);
      const { outcome } = await sentSelection(adapter, ws);
      refuseCommand(ws, "DraftAction", { type: "ResultUnsaved" });
      // Another seat's operation released the held result: a later frame arrives.
      update(ws, W, READ_E);
      expect(nativeDraftReadingsOf(adapter.currentDraftView!)).toEqual(READ_E);

      acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: Q_PROMPT, view: W, readings: READ_A } });
      expect(await outcome()).toEqual({ resolvedWith: W });
      expect(nativeDraftReadingsOf(adapter.currentDraftView!)).toEqual(READ_E);
      // Reach: the durable path ran, so the answer cleared the saved record.
      await vi.waitFor(async () => expect(await storedCommand()).toBeNull());

      // With nothing between, the original result's readings show.
      const { adapter: quiet, ws: quietWs } = await joined(3);
      const sent = await sentSelection(quiet, quietWs);
      refuseCommand(quietWs, "DraftAction", { type: "ResultUnsaved" });
      acceptCommand(quietWs, "DraftAction", { type: "Applied", data: { prompt_id: Q_PROMPT, view: W, readings: READ_A } });
      expect(await sent.outcome()).toEqual({ resolvedWith: W });
      expect(nativeDraftReadingsOf(quiet.currentDraftView!)).toEqual(READ_A);
    });

    it("keeps each view's readings with that view", async () => {
      const { adapter, ws } = await joined(3);
      const { views } = announced(adapter);
      update(ws, Q, READ_A);
      update(ws, Q, READ_B);
      // Reach: both views were announced.
      expect(views).toHaveLength(2);
      expect(nativeDraftReadingsOf(views[0]!)).toEqual(READ_A);
      expect(nativeDraftReadingsOf(views[1]!)).toEqual(READ_B);
    });

    it("admits exactly the server's pinned readings", async () => {
      const source = readFileSync(resolve(repoRoot(), "crates/server-core/src/protocol.rs"), "utf8");
      const literal = (name: string) => new RegExp(`let ${name} = r#"(.*)"#;`).exec(source)?.[1];
      const guestJson = literal("guest_json");
      const hostJson = literal("host_json");
      const pastLobby = /r#"("PastLobby")"#/.exec(source)?.[1];
      // Reach: each literal was found.
      expect(guestJson).toBeDefined();
      expect(hostJson).toBeDefined();
      expect(pastLobby).toBeDefined();
      const pinned = [
        JSON.parse(guestJson!) as unknown,
        JSON.parse(hostJson!) as unknown,
        { start: { filled_seats: [0, 1], start: JSON.parse(pastLobby!) as unknown } },
      ];

      const { adapter, ws } = await joined(3);
      for (const published of pinned) {
        update(ws, Q, published);
        expect(nativeDraftReadingsOf(adapter.currentDraftView!)).toEqual(published);
      }
    });

    it("admits the host's result and advance offers typed, and an earlier build's two-field offer as it was", async () => {
      const offers = {
        replace_seats: [1], override_matches: ["m1"],
        override_results: [{ match_id: "m1", winner_seats: [0, 1, null] }], advance_round: 3,
      };
      const full: NativeDraftReadings = { start: { filled_seats: [0, 1, 2], start: "PastLobby" }, host_offers: offers };
      const { adapter, ws } = await joined(3);
      update(ws, Q, full);
      expect(nativeDraftReadingsOf(adapter.currentDraftView!)).toEqual(full);
      const twoField = readings([0, 1, 2], "PastLobby", [1], ["m1"]);
      update(ws, Q, twoField);
      const earlier = nativeDraftReadingsOf(adapter.currentDraftView!);
      expect(earlier).toEqual(twoField);
      expect(earlier?.host_offers).not.toHaveProperty("override_results");
      expect(earlier?.host_offers).not.toHaveProperty("advance_round");

      for (const malformed of [
        { ...offers, override_results: [{ match_id: "m1", winner_seats: [-1] }] },
        { ...offers, override_results: [{ match_id: 1, winner_seats: [0] }] },
        { ...offers, advance_round: "3" },
      ]) {
        // Reach: a well-formed frame's readings are admitted just before.
        update(ws, Q, full);
        expect(nativeDraftReadingsOf(adapter.currentDraftView!)).toEqual(full);
        update(ws, Q, { ...full, host_offers: malformed });
        expect(nativeDraftReadingsOf(adapter.currentDraftView!)).toBeNull();
      }

      // An applied command's offers are admitted through the same door.
      const { adapter: host, ws: hostWs } = await joined(undefined, lobbyView(false));
      const replacing = host.replaceSeatWithBot(2);
      acceptCommand(hostWs, "DraftAction", { type: "Applied", data: { prompt_id: null, view: lobbyView(true), readings: full } });
      expect(nativeDraftReadingsOf(await replacing)).toEqual(full);
    });

    it("records each carrier's server clock reading with its view, and moves it only by the monotonic clock", async () => {
      vi.useFakeTimers({ toFake: ["Date", "performance"] });
      const elapsedRead = (view: DraftPlayerView, reading: number) => {
        // At receipt the estimate is the reading; it grows with the monotonic
        // clock and ignores a change of the wall clock.
        expect(nativeDraftServerNowMs(view, performance.now())).toBe(reading);
        vi.advanceTimersByTime(4000);
        expect(nativeDraftServerNowMs(view, performance.now())).toBe(reading + 4000);
        vi.setSystemTime(Date.now() - 30_000);
        expect(nativeDraftServerNowMs(view, performance.now())).toBe(reading + 4000);
      };

      // A join.
      MockWebSocket.last = null;
      const joiner = fresh();
      const joining = joiner.joinDraft(CODE, "Cara");
      const joinWs = await openUntilSetup("JoinDraftWithPassword");
      acceptCommand(joinWs, "JoinDraftWithPassword", {
        type: "Joined",
        data: { draft_code: CODE, player_token: TOKEN, seat_index: 2, view: Q, stream_generation: 3, server_now_ms: 10_000 },
      });
      await joining;
      elapsedRead(joiner.currentDraftView!, 10_000);

      // An update, and an applied command's own view.
      const { adapter, ws } = await joined(3);
      receive(ws, "DraftStateUpdate", { view: Q, server_now_ms: 20_000 });
      elapsedRead(adapter.currentDraftView!, 20_000);
      const { outcome } = await sentSelection(adapter, ws);
      acceptCommand(ws, "DraftAction", { type: "Applied", data: { prompt_id: Q_PROMPT, view: W, server_now_ms: 30_000 } });
      const applied = await outcome() as { resolvedWith: DraftPlayerView };
      elapsedRead(applied.resolvedWith, 30_000);

      // A reattach's own view, and the recovered result it carries.
      lose(ws);
      const { adapter: reattached, ws: next, reconnecting } = await freshReattach();
      acceptCommand(next, "ReconnectDraft", { type: "Reconnected", data: { view: W, stream_generation: 4, server_now_ms: 40_000 } });
      await reconnecting;
      elapsedRead(reattached.currentDraftView!, 40_000);
      const { adapter: asking, ws: askingWs } = await joined(5);
      const asked = await sentSelection(asking, askingWs);
      lose(askingWs);
      await asked.outcome();
      const { adapter: recovering, ws: recoveringWs, reconnecting: recovery } = await freshReattach();
      // Labelled: the server never recovers a view newer than the reattach's
      // own; this order displays the recovered result, so its reading is read.
      acceptCommand(recoveringWs, "ReconnectDraft", {
        type: "Reconnected",
        data: {
          view: Q, stream_generation: 6, server_now_ms: 50_000,
          pending_command: { type: "Committed", data: { prompt_id: Q_PROMPT, view: W } },
        },
      });
      await recovery;
      // Reach: the displayed view is the recovered result's clone.
      expect(recovering.currentDraftView).toEqual(W);
      elapsedRead(recovering.currentDraftView!, 50_000);

      // No reading, or one that is not a non-negative integer, records no clock.
      for (const reading of [undefined, "5", -1, 1.5]) {
        const before = recovering.currentDraftView;
        receive(recoveringWs, "DraftStateUpdate", { view: W, ...(reading === undefined ? {} : { server_now_ms: reading }) });
        const view = recovering.currentDraftView!;
        // Reach: the frame was displayed.
        expect(view).not.toBe(before);
        expect(view).toEqual(W);
        expect(nativeDraftServerNowMs(view, performance.now())).toBeNull();
      }
      // A view this route did not admit has none.
      expect(nativeDraftServerNowMs(createMockDraftView(), performance.now())).toBeNull();
      vi.useRealTimers();
    });

    it("ends a view's readings with the attachment that admitted it, and a later attachment's views read their own", async () => {
      const { adapter, ws } = await createdSeat();
      const { views, events } = announced(adapter);
      const lobby = lobbyView(false);
      update(ws, lobby, READ_A);
      update(ws, lobby);
      const [withReadings, without] = views;
      expect(nativeDraftReadingsOf(withReadings!)).toEqual(READ_A);
      expect(nativeDraftReadingsOf(without!)).toBeNull();
      expect(nativeDraftAttachmentEnded(withReadings!)).toBe(false);
      expect(nativeDraftAttachmentEnded(without!)).toBe(false);

      lose(ws);
      // Reach: the close ended the seat's attachment, and the last view stays displayed.
      expect(events.map(({ type }) => type)).toContain("disconnected");
      expect(adapter.currentDraftView).toBe(without);
      expect(nativeDraftReadingsOf(withReadings!)).toBeNull();
      expect(nativeDraftAttachmentEnded(withReadings!)).toBe(true);
      expect(nativeDraftAttachmentEnded(without!)).toBe(true);

      MockWebSocket.last = null;
      const reconnecting = adapter.reconnectDraft();
      const next = await openUntilSetup("ReconnectDraft");
      acceptCommand(next, "ReconnectDraft", { type: "Reconnected", data: { view: lobbyView(true), readings: READ_B } });
      await reconnecting;
      const reattached = adapter.currentDraftView!;
      expect(reattached).toBe(views.at(-1));
      expect(nativeDraftReadingsOf(reattached)).toEqual(READ_B);
      expect(nativeDraftAttachmentEnded(reattached)).toBe(false);
      expect(nativeDraftReadingsOf(withReadings!)).toBeNull();
      expect(nativeDraftAttachmentEnded(withReadings!)).toBe(true);
      expect(nativeDraftAttachmentEnded(without!)).toBe(true);
    });
  });
});

describe("ServerDraftAdapter — a native match's terminal delivery and concession", () => {
  const MATCH_TOKEN = "full-seat-token";
  const NEXT_KEY = { game_code: "GAME02", generation: 1 };
  /** The adapter's endpoint, and the records it retains its two matches' deliveries under there for this seat. */
  const ENDPOINT = "ws://localhost:9374/ws";
  const SEAT = { endpoint: ENDPOINT, playerToken: MATCH_TOKEN };
  const TERMINAL_RECORD_KEY = 'phase-full-terminal-recipient:["ws://localhost:9374/ws","full-seat-token","GAME01",7]';
  const NEXT_RECORD_KEY = 'phase-full-terminal-recipient:["ws://localhost:9374/ws","full-seat-token","GAME02",1]';
  let adapter: ServerDraftAdapter;
  let ws: MockWebSocket;
  let events: ServerDraftAdapterEvent[];

  beforeEach(async () => {
    await idbClear(createStore("phase-full-terminal", "phase-full-terminal"));
    MockWebSocket.last = null;
    adapter = new ServerDraftAdapter(ENDPOINT, { stateCodecSessionProvider: null });
    const creating = adapter.createDraft({
      displayName: "Alice", setCodes: ["MKM"], kind: "Premier", public: true,
      tournamentFormat: "Swiss", podPolicy: "Competitive", podSize: 8,
    });
    ws = await completeHandshake();
    answerCreated(ws);
    await creating;
    events = [];
    adapter.onEvent((event) => events.push(event));
  });

  afterEach(() => {
    adapter.dispose();
    vi.restoreAllMocks();
  });

  /** The server's announcement of match `matchId` under `key`, carrying the seat's draft credential. */
  function announce(key = FULL_KEY, matchId = "r1-t0"): void {
    receive(ws, "DraftMatchStart", {
      match_id: matchId, round: 1, game_code: key.game_code, full_key: key,
      player_token: "match-draft-token", your_player: 0, opponent_name: "Bob", opponent_player: 1,
    });
  }

  /** The announced match's `GameStarted`, carrying the seat's Full credential unless `fields` replaces it. */
  function start(key = FULL_KEY, fields: Record<string, unknown> = {}): void {
    receive(ws, "GameStarted", {
      state: matchState("started"), your_player: 0, full_key: key, player_token: MATCH_TOKEN, ...fields,
    });
  }

  function delivery(fields: Record<string, unknown> = {}): Record<string, unknown> {
    return {
      key: FULL_KEY, terminalRevision: 3, deliveryId: "del-1", credential: "cred-1",
      display: { winner: 1, reason: "Match conceded" }, ...fields,
    };
  }

  const ended = () => events.filter((event) => event.type === "gameOver");
  const acknowledged = () => events.filter((event) => event.type === "terminalAcknowledged");

  /** The terminal-only socket opened after `previous`, through its handshake, once `type` is written on it. */
  async function terminalRequest(previous: MockWebSocket, type: string): Promise<{ socket: MockWebSocket; request: WrittenFrame }> {
    await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(previous));
    const socket = MockWebSocket.last!;
    socket.dispatchSynthetic("message", SERVER_HELLO);
    await vi.waitFor(() => expect(writtenFrames(socket).map((frame) => frame.type)).toContain(type));
    return { socket, request: writtenFrames(socket).find((frame) => frame.type === type)! };
  }

  /** Answers the acknowledgement of `deliveryId` on `socket` with the server's release of `releasedId`. */
  async function answerAcknowledgement(socket: MockWebSocket, releasedId: string): Promise<void> {
    receive(socket, "TerminalDeliveryAcknowledged", { delivery_id: releasedId });
    // Reach: the request helper read the reply and closed its socket.
    await vi.waitFor(() => expect(socket.close).toHaveBeenCalled());
    await drainArt();
  }

  /** A private constant of the native server, read from its source; throws when the declaration is gone. */
  function serverConstant(name: string): string {
    const source = readFileSync(resolve(repoRoot(), "crates/phase-server/src/main.rs"), "utf8");
    const match = new RegExp(`const ${name}: &str =\\s*"([^"]*)";`).exec(source);
    if (!match) throw new Error(`${name} was not found in main.rs`);
    return match[1]!;
  }

  it("ends the accepted match once on its terminal delivery, then ignores its GameOver", async () => {
    announce();
    start();
    const finalView = gameStateFactory.gameOver(1).build();
    // Reach: the final view is one a delivery may carry.
    expect(isValidFinalView(finalView)).toBe(true);

    receive(ws, "TerminalResult", { delivery: delivery({ finalView }) });
    expect(ended()).toEqual([
      { type: "gameOver", winner: 1, reason: "Match conceded", fullKey: FULL_KEY, finalView },
    ]);
    expect(adapter.currentPhase).toBe("between_rounds");
    expect(adapter.currentMatchIdentity).toBeNull();
    expect(adapter.currentMatchCredential).toBeNull();

    receive(ws, "GameOver", { winner: 0, reason: "late" });
    expect(ended()).toHaveLength(1);
    const { socket } = await terminalRequest(ws, "AckTerminalDelivery");
    await answerAcknowledgement(socket, "del-1");
  });

  it("ends the accepted match once on its GameOver, then ignores its terminal delivery", async () => {
    const reads: IDBValidKey[] = [];
    const read = IDBObjectStore.prototype.get;
    vi.spyOn(IDBObjectStore.prototype, "get").mockImplementation(function (this: IDBObjectStore, key: IDBValidKey | IDBKeyRange) {
      if (key === TERMINAL_RECORD_KEY || key === NEXT_RECORD_KEY) reads.push(key);
      return read.call(this, key);
    });
    announce();
    start();
    receive(ws, "GameOver", { winner: 0, reason: "life total" });
    // Reach: the GameOver ended the match.
    expect(ended()).toEqual([{ type: "gameOver", winner: 0, reason: "life total", fullKey: FULL_KEY }]);

    receive(ws, "TerminalResult", { delivery: delivery() });
    expect(ended()).toHaveLength(1);
    // Dropped before any claim: its retention never starts, and no terminal socket opens.
    await drainArt();
    expect(reads).toEqual([]);
    expect(MockWebSocket.last).toBe(ws);

    // Positive control: the same drain records the retention read of the next match's admitted delivery.
    announce(NEXT_KEY, "r2-t0");
    start(NEXT_KEY);
    receive(ws, "TerminalResult", { delivery: delivery({ key: NEXT_KEY }) });
    expect(ended()).toHaveLength(2);
    await drainArt();
    expect(reads).toEqual([NEXT_RECORD_KEY]);
    const { socket } = await terminalRequest(ws, "AckTerminalDelivery");
    await answerAcknowledgement(socket, "del-1");
  });

  it.each([
    ["another lifetime's", false, () => delivery({ key: { ...FULL_KEY, generation: FULL_KEY.generation + 1 } })],
    ["a malformed", false, () => {
      const { credential: _dropped, ...rest } = delivery();
      return rest;
    }],
    ["an early", true, () => delivery()],
  ] as const)("ignores %s delivery before claiming the ending", async (_label, early, hostile) => {
    announce();
    if (!early) start();
    receive(ws, "TerminalResult", { delivery: hostile() });
    expect(ended()).toEqual([]);
    expect(adapter.currentPhase).toBe("match");
    if (early) start();
    // The live game still submits.
    const submitted = adapter.submitAction({ type: "PassPriority" }, 0);
    expect(submissionTypes(ws)).toEqual(["Action"]);
    receive(ws, "StateUpdate", { state: matchState("after"), events: [], full_key: FULL_KEY });
    await submitted;

    // Positive control: the exact delivery ends the game.
    receive(ws, "TerminalResult", { delivery: delivery() });
    expect(ended()).toHaveLength(1);
    const { socket } = await terminalRequest(ws, "AckTerminalDelivery");
    await answerAcknowledgement(socket, "del-1");
  });

  it.each([
    ["names it", "del-1", false, 1],
    ["names another delivery", "del-other", false, 0],
    ["arrives after dispose", "del-1", true, 0],
  ] as const)("retains a delivery before acknowledging it; a release that %s is reported accordingly", async (
    _label, releasedId, disposeFirst, reports,
  ) => {
    announce();
    start();
    receive(ws, "TerminalResult", { delivery: delivery() });
    await vi.waitFor(() => expect(MockWebSocket.last).not.toBe(ws));
    // The acknowledgement's socket opens only once the delivery is retained.
    await expect(loadFullTerminalDelivery(SEAT, FULL_KEY)).resolves.toMatchObject({ deliveryId: "del-1", credential: "cred-1" });
    // It is retained for this seat's Full token at this endpoint only.
    await expect(loadFullTerminalDelivery({ endpoint: ENDPOINT, playerToken: "another-seat-token" }, FULL_KEY)).resolves.toBeNull();
    await expect(loadFullTerminalDelivery({ endpoint: "ws://other.example/ws", playerToken: MATCH_TOKEN }, FULL_KEY)).resolves.toBeNull();
    const { socket, request } = await terminalRequest(ws, "AckTerminalDelivery");
    expect(request.data).toEqual({ delivery_id: "del-1", credential: "cred-1" });

    if (disposeFirst) adapter.dispose();
    await answerAcknowledgement(socket, releasedId);
    expect(acknowledged()).toEqual(reports === 1 ? [{ type: "terminalAcknowledged", fullKey: FULL_KEY }] : []);
  });

  it("acknowledges nothing it could not retain", async () => {
    await commitFullTerminalDelivery(SEAT, {
      key: FULL_KEY, terminalRevision: 2, deliveryId: "del-other", credential: "cred-other",
      display: { winner: 0, reason: "earlier" },
    });
    const reads: IDBRequest[] = [];
    const read = IDBObjectStore.prototype.get;
    vi.spyOn(IDBObjectStore.prototype, "get").mockImplementation(function (this: IDBObjectStore, key: IDBValidKey | IDBKeyRange) {
      const request = read.call(this, key);
      if (key === TERMINAL_RECORD_KEY) reads.push(request);
      return request;
    });
    announce();
    start();
    receive(ws, "TerminalResult", { delivery: delivery() });
    // Reach: the game ended, and its retention read the key's committed delivery.
    expect(ended()).toHaveLength(1);
    await vi.waitFor(() => expect(reads.map((request) => request.readyState)).toEqual(["done"]));
    await drainArt();
    expect(MockWebSocket.last).toBe(ws);
    expect(acknowledged()).toEqual([]);
  });

  it("retains and acknowledges its own delivery beside another seat's under the same key", async () => {
    const anotherSeat = { endpoint: ENDPOINT, playerToken: "another-seat-token" };
    const theirs = {
      key: FULL_KEY, terminalRevision: 3, deliveryId: "del-other", credential: "cred-other",
      display: { winner: 1, reason: "Match conceded" },
    };
    expect(await commitFullTerminalDelivery(anotherSeat, theirs)).toBe(true);
    announce();
    start();
    receive(ws, "TerminalResult", { delivery: delivery() });
    expect(ended()).toHaveLength(1);

    const { socket, request } = await terminalRequest(ws, "AckTerminalDelivery");
    expect(request.data).toEqual({ delivery_id: "del-1", credential: "cred-1" });
    expect(acknowledged()).toEqual([]);
    await answerAcknowledgement(socket, "del-1");
    expect(acknowledged()).toEqual([{ type: "terminalAcknowledged", fullKey: FULL_KEY }]);
    // The other seat's record stays, for that seat only.
    await expect(loadFullTerminalDelivery(anotherSeat, FULL_KEY)).resolves.toEqual(theirs);
    await expect(loadFullTerminalDelivery(SEAT, FULL_KEY)).resolves.toMatchObject({ deliveryId: "del-1" });
  });

  it("holds the attached match's Full credential only for that match", () => {
    announce();
    expect(adapter.currentMatchCredential).toBeNull();
    start(FULL_KEY, { state_revision: 5 });
    expect(adapter.currentMatchCredential).toEqual({ fullKey: FULL_KEY, fullToken: MATCH_TOKEN });
    // The seat's draft credential is still the one the announcement carried.
    expect(adapter.credential?.playerToken).toBe("match-draft-token");
    // A same-key bootstrap that regresses the applied revision still records its own credential.
    start(FULL_KEY, { state_revision: 3, player_token: "full-seat-token-2" });
    expect(adapter.currentMatchCredential).toEqual({ fullKey: FULL_KEY, fullToken: "full-seat-token-2" });
    // One that carries none holds none.
    start(FULL_KEY, { state_revision: 6, player_token: undefined });
    expect(adapter.currentMatchCredential).toBeNull();
    start(FULL_KEY, { state_revision: 7 });
    expect(adapter.currentMatchCredential).not.toBeNull();

    // A new match's announcement drops it until that match's own GameStarted.
    announce(NEXT_KEY, "r2-t0");
    expect(adapter.currentMatchCredential).toBeNull();
    start(NEXT_KEY);
    expect(adapter.currentMatchCredential).toEqual({ fullKey: NEXT_KEY, fullToken: MATCH_TOKEN });
    // The game's end drops it.
    receive(ws, "GameOver", { winner: 0, reason: "life total" });
    expect(adapter.currentMatchCredential).toBeNull();

    announce(FULL_KEY, "r3-t0");
    start();
    expect(adapter.currentMatchCredential).not.toBeNull();
    adapter.dispose();
    expect(adapter.currentMatchCredential).toBeNull();
  });

  it("announces a match transition's settled reattach after its view", () => {
    announce();
    const requestId = sentRequestId(ws, "ReconnectDraft");
    events.length = 0;
    answerReconnected(ws, createMockDraftView({ status: "MatchInProgress" }), requestId);
    // Reach: the reattach's view was announced.
    expect(events.map((event) => event.type)).toEqual(["draftViewUpdated", "reconnected"]);
  });

  it("announces a reconnect's settled reattach once, and a refused one not at all", async () => {
    const seat = () => {
      MockWebSocket.last = null;
      const reconnecting = new ServerDraftAdapter("ws://localhost:9374/ws", { stateCodecSessionProvider: null });
      const seen: string[] = [];
      reconnecting.onEvent((event) => seen.push(event.type));
      return { reconnecting, seen };
    };
    const settled = seat();
    try {
      const reattach = settled.reconnecting.reconnectDraft({ draftCode: "ABCD12", playerToken: "tok123", seatIndex: 0 });
      await vi.waitFor(() => expect(MockWebSocket.last).not.toBeNull());
      const socket = await completeHandshake();
      answerReconnected(socket, createMockDraftView());
      await reattach;
      expect(settled.seen.filter((type) => type === "draftViewUpdated" || type === "reconnected"))
        .toEqual(["draftViewUpdated", "reconnected"]);
    } finally {
      settled.reconnecting.dispose();
    }

    const refused = seat();
    try {
      const reattach = trackRejection(refused.reconnecting.reconnectDraft({ draftCode: "ABCD12", playerToken: "tok123", seatIndex: 0 }));
      await vi.waitFor(() => expect(MockWebSocket.last).not.toBeNull());
      const socket = await completeHandshake();
      answerRejected(socket, "ReconnectDraft", "Draft not found");
      // Reach: the refusal settled the reattach.
      expect(await reattach()).toMatchObject({ message: expect.stringContaining("Draft not found") });
      expect(refused.seen).not.toContain("reconnected");
    } finally {
      refused.reconnecting.dispose();
    }
  });

  it("concedes the attached match once per lifetime, and again after the server's refusal", () => {
    const conceded = () => writtenFrames(ws).filter((frame) => frame.type === "ConcedeMatch");
    expect(adapter.supportsMatchConcede).toBe(true);
    announce();
    // Not yet accepted: nothing is sent.
    adapter.sendMatchConcede();
    expect(conceded()).toEqual([]);

    start();
    adapter.sendMatchConcede();
    expect(ws.send).toHaveBeenLastCalledWith(JSON.stringify({ type: "ConcedeMatch" }));
    expect(conceded()).toHaveLength(1);
    // A second press for the same lifetime sends nothing.
    adapter.sendMatchConcede();
    expect(conceded()).toHaveLength(1);

    // The server refused the forfeit and the game goes on: the next press sends again.
    receive(ws, "Error", { message: serverConstant("DRAFT_MATCH_FORFEIT_UNREADABLE") });
    adapter.sendMatchConcede();
    expect(conceded()).toHaveLength(2);

    // A later match is conceded on its own.
    announce(NEXT_KEY, "r2-t0");
    start(NEXT_KEY);
    adapter.sendMatchConcede();
    expect(conceded()).toHaveLength(3);
  });

  it("concedes nothing on a closed socket", () => {
    const conceded = () => writtenFrames(ws).filter((frame) => frame.type === "ConcedeMatch");
    announce();
    start();
    ws.readyState = MockWebSocket.CLOSED;
    adapter.sendMatchConcede();
    expect(conceded()).toEqual([]);
    // Positive control: the same lifetime on the open socket is conceded.
    ws.readyState = MockWebSocket.OPEN;
    adapter.sendMatchConcede();
    expect(conceded()).toHaveLength(1);
  });
});
