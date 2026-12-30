import { EventEmitter } from "node:events";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

const idbState = vi.hoisted(() => {
  const store = new Map<string, unknown>();
  return {
    store,
    getHook: null as ((key: string, fallback: () => Promise<unknown>) => Promise<unknown>) | null,
    setHook: null as ((key: string, value: unknown, fallback: () => Promise<void>) => Promise<void>) | null,
    delHook: null as ((key: string, fallback: () => Promise<void>) => Promise<void>) | null,
    /** Runs as a compare-and-write transaction opens, after everything this context read before it. */
    transactionHook: null as (() => void) | null,
  };
});

vi.mock("idb-keyval", () => {
  const get = vi.fn(async (key: string) => {
    const fallback = async () => structuredClone(idbState.store.get(key));
    return idbState.getHook ? idbState.getHook(key, fallback) : fallback();
  });
  const set = vi.fn(async (key: string, value: unknown) => {
    const fallback = async () => {
      idbState.store.set(key, structuredClone(value));
    };
    return idbState.setHook ? idbState.setHook(key, value, fallback) : fallback();
  });
  const del = vi.fn(async (key: string) => {
    const fallback = async () => {
      idbState.store.delete(key);
    };
    return idbState.delHook ? idbState.delHook(key, fallback) : fallback();
  });
  const setMany = vi.fn(async (entries: Array<[string, unknown]>) => {
    for (const [key, value] of entries) {
      idbState.store.set(key, structuredClone(value));
    }
  });
  const fakeStore = (_mode: string, run: (store: unknown) => unknown) => {
    idbState.transactionHook?.();
    const writes: Array<Promise<unknown>> = [];
    const transaction = { get done() { return Promise.all(writes).then(() => undefined); } };
    const objectStore = {
      transaction,
      get(key: string) {
        const request: { result?: unknown; error?: unknown; onsuccess?: () => void; onerror?: () => void } = {};
        void get(key).then(
          (value) => { request.result = value; request.onsuccess?.(); },
          (error: unknown) => { request.error = error; request.onerror?.(); },
        );
        return request;
      },
      put(value: unknown, key: string) { writes.push(set(key, value)); },
      delete(key: string) { writes.push(del(key)); },
    };
    return run(objectStore);
  };
  return {
    createStore: vi.fn(() => fakeStore),
    get,
    set,
    del,
    setMany,
    promisifyRequest: (transaction: { done: Promise<void> }) => transaction.done,
  };
});


const wasmState = vi.hoisted(() => ({
  sessionJson: null as string | null,
  pickNumber: 1,
  importHook: null as ((json: string, difficulty: number, fallback: () => unknown) => unknown) | null,
  exportHook: null as ((fallback: () => string) => string) | null,
  checkRestorableHook: null as ((json: string) => { type: "Admitted" | "Incompatible" | "Unreadable" }) | null,
  /** The engine's published pick-clock classification for the pod's lobby. */
  pickClock: "Timed" as PickClockClassification,
  /** Fields a test lays over every player view the engine answers. */
  viewPatch: {} as Record<string, unknown>,
  /** Fields a test lays over the engine's procedure. */
  procedurePatch: {} as Record<string, unknown>,
}));

function makeView(
  overrides: Partial<{
    status: string;
    pick_number: number;
    pool: Array<{ instance_id: string; name: string; type_line: string }>;
    pairings: Array<{ match_id: string; round: number; seat_a: number; seat_b: number; status: string }>;
  }> = {},
) {
  return {
    status: overrides.status ?? "Drafting",
    kind: "Premier",
    pick_number: overrides.pick_number ?? wasmState.pickNumber,
    current_pack_number: 1,
    pack_count: 3,
    cards_per_pack: 15,
    pick_steps_per_pack: 15,
    pass_direction: "Left",
    current_pack: [{ instance_id: "card-1", name: "Opt", type_line: "Instant" }],
    pool: overrides.pool ?? [{ instance_id: "card-pool", name: "Opt", type_line: "Instant" }],
    pool_groups: {
      color_groups: [],
      type_groups: [],
      cmc_groups: [],
      rarity_groups: [],
      type_filter_options: [],
      color_filter_options: [],
      color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
      workspace_capabilities: { rarity_group_order: null },
      workspace_row_classification: { creature_instance_ids: [], noncreature_instance_ids: [] },
    },
    seats: [
      {
        seat_index: 0,
        display_name: "Host",
        is_bot: false,
        connected: true,
        has_submitted_deck: false,
        pick_status: "Pending",
        active_pack_count: 1,
        drafted_card_count: 0,
        face_up_draft_cards: [],
      },
      {
        seat_index: 1,
        display_name: "Guest",
        is_bot: false,
        connected: true,
        has_submitted_deck: false,
        pick_status: "Pending",
        active_pack_count: 1,
        drafted_card_count: 0,
        face_up_draft_cards: [],
      },
    ],
    pairings: overrides.pairings ?? [],
    standings: [],
    current_round: 1,
    next_pairing_round: 2,
    tournament_format: "Swiss",
    pod_policy: "Competitive",
    match_config: { match_type: "Bo1" },
    ...wasmState.viewPatch,
  };
}

function parseSessionView(json: string | null) {
  if (!json) return makeView();
  try {
    const parsed = JSON.parse(json) as {
      status?: string;
      pick_number?: number;
      pool?: Array<{ instance_id: string; name: string; type_line: string }>;
      pairings?: Array<{ match_id: string; round: number; seat_a: number; seat_b: number; status: string }>;
    };
    return makeView({
      status: parsed.status ?? "Drafting",
      pick_number: parsed.pick_number ?? 1,
      pool: parsed.pool,
      pairings: parsed.pairings,
    });
  } catch {
    return makeView();
  }
}

const wasmMock = vi.hoisted(() => ({
  default: vi.fn(async () => undefined),
  draft_procedure: vi.fn(() => ({
    pod_size: 2,
    human_seats: 2,
    min_pod_size: 2,
    max_pod_size: 8,
    allowed_pod_sizes: [2, 4, 8],
    packs_per_player: 3,
    cards_per_pick: 1,
    pick_selection_mode: "Direct",
    distribution: "PickAndPass",
    allowed_set_layouts: ["UniformByRound"],
    min_deck_size: 40,
    cube_min_deck_size: 40,
    commanders_required: 0,
    post_draft_play: "TournamentPairings",
    launch_capability: "None",
    match_config: { match_type: "Bo1" },
    ...wasmState.procedurePatch,
  })),
  draft_lobby_metadata: vi.fn(() => ({
    source: { type: "Set", data: { layout: { UniformByRound: { codes: ["TST"] } } } },
    pack_count: 3,
    pack_set_codes: ["TST", "TST", "TST"],
    pick_clock: wasmState.pickClock,
  })),
  check_restorable_draft_session: vi.fn((json: string) => {
    if (wasmState.checkRestorableHook) return wasmState.checkRestorableHook(json);
    return { type: "Admitted" };
  }),
  create_multiplayer_draft: vi.fn((_pool: string, _seats: string, _kind: number, _seed: number, code: string) => {
    wasmState.pickNumber = 1;
    wasmState.sessionJson = JSON.stringify({ status: "Drafting", code, pick_number: 1, tag: "created" });
    return { owner: 1, view: parseSessionView(wasmState.sessionJson) };
  }),
  import_multiplayer_session: vi.fn((json: string, difficulty: number) => {
    const fallback = () => {
      wasmState.sessionJson = json;
      const parsed = JSON.parse(json) as { pick_number?: number };
      wasmState.pickNumber = parsed.pick_number ?? 1;
      return parseSessionView(json);
    };
    return { owner: 1, view: wasmState.importHook ? wasmState.importHook(json, difficulty, fallback) : fallback() };
  }),
  // The legacy names read the same session, so a call routed to them reaches
  // the assertion that names the route instead of failing at the mock.
  import_draft_session: vi.fn((json: string, difficulty: number) =>
    wasmMock.import_multiplayer_session.getMockImplementation()!(json, difficulty).view),
  export_draft_session: vi.fn(() => wasmMock.export_multiplayer_session.getMockImplementation()!()),
  export_multiplayer_session: vi.fn(() => {
    const fallback = () => {
      if (!wasmState.sessionJson) throw new Error("No active draft session");
      return wasmState.sessionJson;
    };
    return wasmState.exportHook ? wasmState.exportHook(fallback) : fallback();
  }),
  get_view_for_seat: vi.fn(() => parseSessionView(wasmState.sessionJson)),
  submit_pick_for_seat: vi.fn((_seat: number, cardIdsJson: string) => {
    const parsed = wasmState.sessionJson ? JSON.parse(wasmState.sessionJson) as Record<string, unknown> : {};
    const nextPick = (typeof parsed.pick_number === "number" ? parsed.pick_number : 1) + 1;
    wasmState.pickNumber = nextPick;
    wasmState.sessionJson = JSON.stringify({
      ...parsed,
      status: "Drafting",
      pick_number: nextPick,
      lastPick: JSON.parse(cardIdsJson),
    });
    return parseSessionView(wasmState.sessionJson);
  }),
  all_picks_submitted: vi.fn(() => false),
  set_seat_connected: vi.fn(() => parseSessionView(wasmState.sessionJson)),
  suggest_lands_for_seat: vi.fn(() => ({ Island: 17 })),
  apply_draft_action: vi.fn((actionJson: string) => {
    const action = JSON.parse(actionJson) as { type: string; data?: { match_id?: string } };
    if (action.type === "ReportMatchResult" && wasmState.sessionJson) {
      const parsed = JSON.parse(wasmState.sessionJson) as {
        pairings?: Array<{ match_id: string; status: string }>;
      };
      if (parsed.pairings) {
        for (const p of parsed.pairings) {
          if (p.match_id === action.data?.match_id) p.status = "Complete";
        }
      }
      wasmState.sessionJson = JSON.stringify(parsed);
    }
  }),
  submit_deck_for_seat: vi.fn(() => {
    wasmState.sessionJson = JSON.stringify({ status: "Deckbuilding", pick_number: 45, tag: "deck accepted" });
    return parseSessionView(wasmState.sessionJson);
  }),
  load_card_database: vi.fn(() => 1),
  booster_pack_pool_for_game: vi.fn(() => null),
}));

vi.mock("@wasm/draft", () => wasmMock);

const roomState = vi.hoisted(() => ({
  nextRoomSeq: 0,
  destroyHook: null as ((roomCode: string) => void) | null,
  guestHandlers: new Map<string, (conn: { close: () => void }) => void>(),
  /** When set, `hostRoom` runs for real over this transport instead of the stand-in below. */
  transportFactory: null as unknown,
  results: new Map<string, { destroy: ReturnType<typeof vi.fn>; peerDestroy: ReturnType<typeof vi.fn> }>(),
}));

vi.mock("../../network/connection", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../network/connection")>();
  return {
    ...actual,
    hostRoom: vi.fn(async (
      signal?: AbortSignal,
      options?: { preferredRoomCode?: string; bufferGuestFirstFrame?: boolean },
    ) => {
      if (roomState.transportFactory) {
        return actual.hostRoom(signal, { ...options, transportFactory: roomState.transportFactory as never });
      }
      const seq = ++roomState.nextRoomSeq;
      const roomCode = options?.preferredRoomCode ?? `RM${String(seq).padStart(3, "0")}`;
      const peerDestroy = vi.fn();
      const destroy = vi.fn(() => {
        if (roomState.destroyHook) roomState.destroyHook(roomCode);
      });
      roomState.results.set(roomCode, { destroy, peerDestroy });
      return {
        peer: { id: actual.peerIdForRoom(roomCode), destroy: peerDestroy },
        peerId: actual.peerIdForRoom(roomCode),
        roomCode,
        onGuestConnected: (handler: (conn: { close: () => void }) => void) => {
          roomState.guestHandlers.set(roomCode, handler);
          return () => {
            if (roomState.guestHandlers.get(roomCode) === handler) {
              roomState.guestHandlers.delete(roomCode);
            }
          };
        },
        destroy,
      };
    }),
  };
});

import {
  DraftPodHostAdapter,
  type DraftPodHostConfig,
  type DraftPodHostInstallation,
  type DraftPodHostPublication,
} from "../draftPodHostAdapter";
import { drainDraftEngineOperations, withDraftEngineOperation, type PickClockClassification } from "../draft-adapter";
import {
  captureDraftHostLocator,
  prepareDraftHostLocator,
  prepareDraftHostSessionTransfer,
  releaseDraftHostSession,
  reserveDraftHostSession,
  saveOwnedDraftHostSession,
  type DraftHostLocatorPublication,
  type PersistedDraftHostSession,
} from "../../services/draftPersistence";
import { ACTIVE_DRAFT_POD_KEY } from "../../constants/storage";
import type { DraftPeerSession } from "../../network/draftPeerSession";
import { P2PDraftGuest, type DraftGuestEvent } from "../p2p-draft-guest";
import { P2PDraftHost } from "../p2p-draft-host";
import { FakeDraftDataConnection } from "../../network/__tests__/fakeDraftDataConnection";
import { decodeDraftWireMessage, encodeDraftWireMessage, DRAFT_PROTOCOL_VERSION } from "../../network/draftProtocol";

function deferred<T = void>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

function makeConfig(
  overrides: Partial<DraftPodHostConfig> = {},
): DraftPodHostConfig {
  return {
    poolInput: { type: "Set", data: { set_pool_json: "{}" } },
    kind: "Premier",
    podSize: 2,
    hostDisplayName: "Host",
    tournamentFormat: "Swiss",
    podPolicy: "Competitive",
    persistenceId: "pod-key-1",
    preferredRoomCode: "AAAAA",
    ...overrides,
  };
}

function makeSavedSession(
  overrides: Partial<PersistedDraftHostSession> = {},
): PersistedDraftHostSession {
  return {
    persistenceId: "pod-key-1",
    roomCode: "AAAAA",
    kind: "Premier",
    podSize: 2,
    hostDisplayName: "Host",
    tournamentFormat: "Swiss",
    podPolicy: "Competitive",
    seatTokens: { 1: "guest-tok-1" },
    seatNames: { 0: "Host", 1: "Guest" },
    kickedTokens: [],
    reconnectDeadlines: { 1: Date.now() + 60_000 },
    draftStarted: true,
    draftCode: "DRAFT-1",
    draftSessionJson: JSON.stringify({ status: "Drafting", pick_number: 1, tag: "saved" }),
    poolInput: { type: "Set", data: { set_pool_json: "{}" } },
    ...overrides,
  };
}

function makeLocatorMeta(id: string, roomCode: string) {
  return {
    id,
    roomCode,
    kind: "Premier" as const,
    podSize: 2,
    hostDisplayName: "Host",
    tournamentFormat: "Swiss" as const,
    podPolicy: "Competitive" as const,
    phase: "drafting" as const,
    pickCount: 1,
    updatedAt: 1_700_000_000_000,
  };
}

function makeInstallation(options: {
  predecessor?: DraftPodHostAdapter | null;
  persistenceId?: string;
  orderLog?: string[];
  isPreparingCurrent?: () => boolean;
  isPublishedCurrent?: (locator: DraftHostLocatorPublication | null) => boolean;
  onCommit?: (publication: DraftPodHostPublication) => void;
  onNotify?: () => void;
  onBeginCommit?: () => void;
  onBlock?: (error: unknown) => void;
  withLocator?: boolean;
} = {}): {
  installation: DraftPodHostInstallation;
  released: () => boolean;
  blocked: () => unknown;
  lastPublication: () => DraftPodHostPublication | null;
} {
  let released = false;
  let blockedError: unknown = null;
  let capturedLocator: string | null = null;
  let lastPub: DraftPodHostPublication | null = null;
  const order = options.orderLog;

  const installation: DraftPodHostInstallation = {
    predecessor: options.predecessor ?? null,
    isPreparingCurrent: () => options.isPreparingCurrent?.() ?? true,
    async enter() {
      order?.push("enter");
      capturedLocator = captureDraftHostLocator();
      return () => {
        released = true;
      };
    },
    prepare(publication) {
      lastPub = publication;
      order?.push("prepare");
      const locator = (options.withLocator ?? true)
        ? prepareDraftHostLocator(
          capturedLocator,
          makeLocatorMeta(options.persistenceId ?? "pod-key-1", publication.roomCode),
        )
        : null;
      return {
        locator,
        commit() {
          order?.push("commit");
          options.onCommit?.(publication);
          return () => {
            order?.push("notify");
            options.onNotify?.();
          };
        },
      };
    },
    isPublishedCurrent(locator) {
      if (locator) order?.push("publishLocator");
      return options.isPublishedCurrent?.(locator) ?? true;
    },
    beginCommit() {
      order?.push("beginCommit");
      options.onBeginCommit?.();
    },
    block(error) {
      blockedError = error;
      options.onBlock?.(error);
    },
  };

  return {
    installation,
    released: () => released,
    blocked: () => blockedError,
    lastPublication: () => lastPub,
  };
}

/** Two ends of one draft connection: what one sends the other receives, and a close ends both. */
function linkedDraftConnections(): [FakeDraftDataConnection, FakeDraftDataConnection] {
  class LinkedDraftConnection extends FakeDraftDataConnection {
    other?: LinkedDraftConnection;
    override send(bytes: Uint8Array): void {
      super.send(bytes);
      void this.other?.receiveRaw(bytes);
    }
    override close(): void {
      super.close();
      if (this.other?.open) this.other.close();
    }
  }
  const [left, right] = [new LinkedDraftConnection(), new LinkedDraftConnection()];
  left.other = right;
  right.other = left;
  return [left, right];
}

function internalHost(adapter: DraftPodHostAdapter): P2PDraftHost {
  const host = (adapter as unknown as { host: P2PDraftHost | null }).host;
  if (!host) throw new Error("Expected installed internal host");
  return host;
}

describe("DraftPodHostAdapter owned installation transaction", () => {
  beforeEach(async () => {
    await drainDraftEngineOperations();
    wasmState.importHook = null;
    wasmState.exportHook = null;
    wasmState.checkRestorableHook = null;
    wasmState.pickClock = "Timed";
    wasmState.viewPatch = {};
    wasmState.procedurePatch = {};
    wasmState.sessionJson = '{"status":"Lobby"}';
    await withDraftEngineOperation((lease) => {
      lease.beginInstallation().commit();
    });
    idbState.store.clear();
    idbState.getHook = null;
    idbState.setHook = null;
    idbState.delHook = null;
    idbState.transactionHook = null;
    wasmState.sessionJson = null;
    wasmState.pickNumber = 1;
    roomState.nextRoomSeq = 0;
    roomState.destroyHook = null;
    roomState.guestHandlers.clear();
    roomState.results.clear();
    roomState.transportFactory = null;
    localStorage.clear();
    vi.clearAllMocks();
  });

  afterEach(async () => {
    await drainDraftEngineOperations();
    vi.useRealTimers();
  });

  it("refuses invalid, terminal, and readFailure checkpoints without introducing a loader compatibility outcome", async () => {
    // Positive reach-guard: absent checkpoint on fresh host (no recovery) initializes lobby
    const fresh = new DraftPodHostAdapter();
    const freshInst = makeInstallation({ persistenceId: "absent-fresh" });
    await fresh.initialize(makeConfig({ persistenceId: "absent-fresh", preferredRoomCode: "FRSH2" }), freshInst.installation);
    expect(fresh.status).toBe("lobby");
    expect(freshInst.released()).toBe(true);
    await fresh.dispose({ preserveSession: true });

    // Recovery input when storage checkpoint is absent throws unavailable instead of creating an empty lobby
    const absentRecovery = new DraftPodHostAdapter();
    const absentInst = makeInstallation({ persistenceId: "absent-rec" });
    await expect(
      absentRecovery.initialize(
        makeConfig({
          persistenceId: "absent-rec",
          preferredRoomCode: "ABREC",
          recovery: { session: makeSavedSession({ persistenceId: "absent-rec", roomCode: "ABREC" }) },
        }),
        absentInst.installation,
      ),
    ).rejects.toThrow("Draft host recovery is unavailable");
    expect(absentInst.released()).toBe(true);

    // Invalid record in storage refuses before entering transaction
    idbState.store.set("phase-draft-host:bad-rec", { malformed: true });
    const badEntered = vi.fn();
    const badAdapter = new DraftPodHostAdapter();
    const badInst = makeInstallation({ persistenceId: "bad-rec" });
    const origBadEnter = badInst.installation.enter;
    badInst.installation.enter = async () => {
      badEntered();
      return origBadEnter();
    };
    await expect(
      badAdapter.initialize(makeConfig({ persistenceId: "bad-rec", preferredRoomCode: "BADRC" }), badInst.installation),
    ).rejects.toThrow("Draft host recovery is unavailable");
    expect(badEntered).not.toHaveBeenCalled();

    // Terminal record in storage refuses
    idbState.store.set(
      "phase-draft-host:term-rec",
      makeSavedSession({
        persistenceId: "term-rec",
        roomCode: "TERMR",
        draftSessionJson: JSON.stringify({ status: "Complete" }),
      }),
    );
    const termAdapter = new DraftPodHostAdapter();
    await expect(
      termAdapter.initialize(
        makeConfig({ persistenceId: "term-rec", preferredRoomCode: "TERMR" }),
        makeInstallation({ persistenceId: "term-rec" }).installation,
      ),
    ).rejects.toThrow("Draft host recovery is unavailable");

    // ReadFailure surfaces original error
    const readBoom = new Error("indexeddb read error");
    idbState.getHook = async () => {
      throw readBoom;
    };
    const readAdapter = new DraftPodHostAdapter();
    await expect(
      readAdapter.initialize(
        makeConfig({ persistenceId: "read-fail", preferredRoomCode: "READF" }),
        makeInstallation({ persistenceId: "read-fail" }).installation,
      ),
    ).rejects.toThrow("indexeddb read error");
    idbState.getHook = null;

    // Hostile fixture: incompatible FIFO JSON in storage is refused by engine preflight before enter()
    const liveA = new DraftPodHostAdapter();
    await liveA.initialize(
      makeConfig({ persistenceId: "live-a", preferredRoomCode: "AA222" }),
      makeInstallation({ persistenceId: "live-a" }).installation,
    );
    await liveA.startDraft();
    idbState.store.set(
      "phase-draft-host:fifo-incompat",
      makeSavedSession({
        persistenceId: "fifo-incompat",
        roomCode: "FF222",
        draftSessionJson: JSON.stringify({ status: "Drafting", flow: "FifoAsync" }),
      }),
    );
    wasmState.checkRestorableHook = () => ({ type: "Incompatible" });
    const enterCalled = vi.fn();
    const incompatInst = makeInstallation({ predecessor: liveA, persistenceId: "fifo-incompat" });
    const origEnter = incompatInst.installation.enter;
    incompatInst.installation.enter = async () => {
      enterCalled();
      return origEnter();
    };
    const incompatAdapter = new DraftPodHostAdapter();
    await expect(
      incompatAdapter.initialize(
        makeConfig({ persistenceId: "fifo-incompat", preferredRoomCode: "FF222" }),
        incompatInst.installation,
      ),
    ).rejects.toThrow();
    expect(enterCalled).not.toHaveBeenCalled();
    // Predecessor A remains untouched and live
    await expect(liveA.getHostView()).resolves.toMatchObject({ status: "Drafting" });
    wasmState.checkRestorableHook = null;
    await liveA.dispose({ preserveSession: true });
  });

  it("installs fresh, same-key recovered, and cross-key replacement hosts through one owned transaction", async () => {
    // 1. Fresh host installation
    const adapterA = new DraftPodHostAdapter();
    const instA = makeInstallation({ persistenceId: "pod-key-1" });
    await adapterA.initialize(makeConfig({ persistenceId: "pod-key-1", preferredRoomCode: "AAAAA" }), instA.installation);
    expect(adapterA.status).toBe("lobby");
    expect(instA.released()).toBe(true);
    await adapterA.startDraft();
    await adapterA.submitPick(["card-1"]);
    const hostA = internalHost(adapterA);
    const ownerA = hostA.installedStorageOwner!;
    expect(ownerA).not.toBeNull();
    // Advance engine state in memory without persisting directly to IDB so captureInstallation must flush it
    const flushedJson = JSON.stringify({ status: "Drafting", pick_number: 5, tag: "flushed-by-capture" });
    wasmState.sessionJson = flushedJson;
    wasmState.pickNumber = 5;

    // 2. Same-key recovery over live predecessor A with exact ordering & acceptedDeckOwner forwarding
    const order: string[] = [];
    const origQuiesce = hostA.quiesceInstallation.bind(hostA);
    vi.spyOn(hostA, "quiesceInstallation").mockImplementation(async () => {
      order.push("quiesce");
      return origQuiesce();
    });
    const origCapture = hostA.captureInstallation.bind(hostA);
    vi.spyOn(hostA, "captureInstallation").mockImplementation(async (lease) => {
      order.push("capture");
      await origCapture(lease);
      // Inject acceptedDeckOwners for seat 0 onto the flushed snapshot in storage to verify forwarding
      const stored = idbState.store.get("phase-draft-host:pod-key-1") as PersistedDraftHostSession;
      stored.acceptedDeckOwners = [
        {
          seat: 0,
          revision: 3,
          submissionId: "sub-0",
          mainDeck: ["Opt"],
          commanders: [],
          companion: null,
        },
      ];
      order.push("transfer");
    });

    const adapterB = new DraftPodHostAdapter();
    const bEvents: Array<{ type: string; acceptedDeckOwner?: unknown }> = [];
    adapterB.onEvent((event) => {
      if (event.type === "statusChanged" && event.status !== "connecting" && !order.includes("emit")) {
        order.push("emit");
      }
      if (event.type === "viewUpdated") {
        bEvents.push({ type: event.type, acceptedDeckOwner: event.acceptedDeckOwner });
      } else {
        bEvents.push({ type: event.type });
      }
    });

    const bufferedConn = new FakeDraftDataConnection();
    const joinBytes = await encodeDraftWireMessage({
      type: "draft_join", displayName: "Late guest", draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
    });
    // Production swallows what `notify()` throws, so the observations are
    // recorded where they are made and asserted after the installation settles.
    const observed: {
      heldListeners?: string[];
      notifyListeners?: string[];
      notifySent?: number;
    } = {};
    const instB = makeInstallation({
      predecessor: adapterA,
      persistenceId: "pod-key-1",
      orderLog: order,
      isPublishedCurrent() {
        // Queue a guest connection and its first frame while B is still provisional.
        roomState.guestHandlers.get("BBBBB")?.(bufferedConn);
        void bufferedConn.receiveRaw(joinBytes);
        observed.heldListeners = [...bufferedConn.listenerLog];
        return true;
      },
      onNotify() {
        // Notify runs after commit and before the host publishes.
        observed.notifyListeners = [...bufferedConn.listenerLog];
        observed.notifySent = bufferedConn.sentRaw.length;
      },
    });
    // Spy publishInstallation on P2PDraftHost prototype once to record "publishHost"
    const hostProto = Object.getPrototypeOf(hostA) as P2PDraftHost;
    const origPublish = hostProto.publishInstallation;
    const publishSpy = vi.spyOn(hostProto, "publishInstallation").mockImplementation(function (this: P2PDraftHost) {
      order.push("publishHost");
      return origPublish.call(this);
    });

    // Pass stale preflight session bytes in config.recovery to prove same-key recovery imports A's flushed post-capture bytes
    await adapterB.initialize(
      makeConfig({
        persistenceId: "pod-key-1",
        preferredRoomCode: "BBBBB",
        recovery: {
          session: makeSavedSession({
            persistenceId: "pod-key-1",
            roomCode: "AAAAA",
            draftSessionJson: JSON.stringify({ status: "Drafting", pick_number: 1, tag: "stale-preflight" }),
          }),
        },
      }),
      instB.installation,
    );
    publishSpy.mockRestore();

    expect(order).toEqual([
      "enter",
      "quiesce",
      "capture",
      "transfer",
      "prepare",
      "publishLocator",
      "beginCommit",
      "commit",
      "notify",
      "emit",
      "publishHost",
    ]);
    // Flushed post-capture bytes imported (pick_number 5, not stale pick_number 1)
    expect(wasmMock.import_multiplayer_session).toHaveBeenLastCalledWith(flushedJson, 2);
    // Predecessor A storage owner & engine binding retired synchronously at commit
    await expect(saveOwnedDraftHostSession(ownerA, makeSavedSession())).rejects.toThrow("Stale");
    await expect(adapterA.getHostView()).rejects.toThrow("Stale");
    // B published view with acceptedDeckOwner and flushed buffered connection after commit
    expect(bEvents.some((e) => e.type === "workspaceRestored")).toBe(true);
    expect(bEvents.find((e) => e.type === "viewUpdated")?.acceptedDeckOwner).toMatchObject({
      seat: 0,
      revision: 3,
      submissionId: "sub-0",
    });
    // Held with its frame (one data and one close listener) from arrival until
    // publication, with nothing sent in between ...
    expect(observed.heldListeners).toEqual(["on:data", "on:close"]);
    expect(observed.notifyListeners).toEqual(["on:data", "on:close"]);
    expect(observed.notifySent).toBe(0);
    // ... and answered after publication: the hold's listeners are released and
    // the session answers the held frame.
    expect(bufferedConn.listenerLog.slice(0, 4)).toEqual(["on:data", "on:close", "off:data", "off:close"]);
    await vi.waitFor(() => expect(bufferedConn.sentRaw.length).toBeGreaterThan(0));
    await expect(decodeDraftWireMessage(bufferedConn.sentRaw[0]!)).resolves.toMatchObject({ type: expect.any(String) });
    // Exact locator stored for B
    expect(JSON.parse(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)!)).toMatchObject({
      id: "pod-key-1",
      roomCode: "BBBBB",
    });
    // B processes a subsequent pick + owned save
    await adapterB.submitPick(["card-2"]);
    expect((idbState.store.get("phase-draft-host:pod-key-1") as PersistedDraftHostSession).draftSessionJson)
      .toContain('"pick_number":6');

    // Hostile fixture (c): retired transactional predecessor calling terminateDraft() rejects without deleting successor IDB
    await expect(hostA.terminateDraft()).rejects.toThrow("Persistent draft host lacks storage rights");
    expect(idbState.store.has("phase-draft-host:pod-key-1")).toBe(true);

    // Hostile fixture (c-2): retired standalone P2PDraftHost calling terminateDraft() also rejects without deleting IDB
    const standaloneHost = new P2PDraftHost(
      { id: "standalone-peer", destroy: vi.fn() } as never,
      vi.fn(() => vi.fn()),
      { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      "Premier",
      2,
      "Host",
      "Swiss",
      "Competitive",
      undefined,
      "standalone-key",
      "STND2",
    );
    await standaloneHost.initialize();
    standaloneHost.retireInstallation();
    await expect(standaloneHost.terminateDraft()).rejects.toThrow("Persistent draft host lacks storage rights");
    expect(idbState.store.has("phase-draft-host:standalone-key")).toBe(true);

    // 3. Cross-key replacement + hostile fixtures (a) throwing observers and (b) commit-time synchronous abort
    const abortController = new AbortController();
    const adapterD = new DraftPodHostAdapter();
    adapterD.onEvent((event) => {
      if (event.type === "statusChanged" && event.status !== "connecting") {
        throw new Error("listener exploded after commit");
      }
    });
    const instD = makeInstallation({
      predecessor: adapterB,
      persistenceId: "pod-key-cross",
      onCommit() {
        // Synchronously abort config.signal inside prepared.commit()
        abortController.abort();
      },
      onNotify() {
        throw new Error("notify exploded after commit");
      },
    });
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      await adapterD.initialize(
        makeConfig({
          persistenceId: "pod-key-cross",
          preferredRoomCode: "CRSS2",
          signal: abortController.signal,
        }),
        instD.installation,
      );
    } finally {
      warn.mockRestore();
    }
    expect(adapterD.status).toBe("lobby");
    expect(roomState.results.get("CRSS2")?.destroy).not.toHaveBeenCalled();
    await expect(adapterD.getHostView()).resolves.toMatchObject({ status: "Lobby" });
    await expect(adapterB.getHostView()).rejects.toThrow("Stale");

    // Hostile fixture (d): failed terminateDraft() followed by dispose({ preserveSession: true }) and retry
    // still clears IDB via terminalOwner and releases the storage lane
    idbState.delHook = async () => {
      throw new Error("temporary idb delete failure");
    };
    await expect(adapterD.dispose({ preserveSession: false })).rejects.toThrow("temporary idb delete failure");
    await expect(adapterD.dispose({ preserveSession: true })).resolves.toBeUndefined();
    expect(idbState.store.has("phase-draft-host:pod-key-cross")).toBe(true);

    idbState.delHook = null;
    await expect(adapterD.dispose({ preserveSession: false })).resolves.toBeUndefined();
    expect(idbState.store.has("phase-draft-host:pod-key-cross")).toBe(false);

    // Lane was released cleanly: a fresh transfer expecting installed === null succeeds
    const probeRes = reserveDraftHostSession("pod-key-cross");
    const probeTransfer = await prepareDraftHostSessionTransfer(probeRes, null);
    await probeTransfer.rollback();
    releaseDraftHostSession(probeRes);

    await adapterB.dispose({ preserveSession: true });
  });

  /**
   * A host reloads mid-draft and its guest returns within grace. The reconnect
   * lifts the recovered pause, and that is what restarts the pick clock, so the
   * whole path is the production one: `DraftPodHostAdapter` prepares, activates
   * and publishes the host; the grace is the record's own saved deadline; and
   * the guest arrives through the room as an encoded frame.
   *
   * Policy and classification are crossed because the classification alone
   * decides. The guest must be ACKNOWLEDGED before either clock outcome counts:
   * a rejected guest leaves the pod paused, which also shows no clock.
   *
   * REVERT-FAILING: refuse the `installed` lifecycle in the timer continuation
   * of `reconcileEffectivePause` and both `Timed` rows red.
   */
  it.each([
    { pickClock: "Timed", podPolicy: "Competitive" },
    { pickClock: "Timed", podPolicy: "Casual" },
    { pickClock: "Untimed", podPolicy: "Competitive" },
    { pickClock: "Untimed", podPolicy: "Casual" },
  ] as const)(
    "restarts a recovered pod's pick clock from the published classification when its guest reconnects ($pickClock, $podPolicy)",
    async ({ pickClock, podPolicy }) => {
      const pile = (index: number, refusal: "PileNotActive" | null) => ({
        index,
        total: 1,
        revealed: [],
        legality: [
          { decision: "Take", refusal },
          { decision: "Decline", refusal },
        ],
      });
      const distribution = { SharedStackPiles: { pile_count: 3 } };
      wasmState.pickClock = pickClock;
      wasmState.procedurePatch = { distribution };
      wasmState.viewPatch = {
        kind: "Winston",
        pod_policy: podPolicy,
        launch_capability: "None",
        commanders_required: 0,
        addable_cards: [],
        draft_effects: [],
        distribution,
        current_pack: null,
        shared_stack: {
          main_stack_remaining: 11,
          total_cards: 20,
          active_seat: 1,
          active_pile: 0,
          piles: [pile(0, null), pile(1, "PileNotActive"), pile(2, "PileNotActive")],
          decisions: 5,
          history: [],
          forced_draw: null,
        },
      };
      // Only the pick clock's own interval and the wall clock are controlled;
      // the wire codec and the installation keep real scheduling.
      vi.useFakeTimers({ toFake: ["setInterval", "clearInterval", "Date"] });

      // Not the default grace window, so a freshly granted one is distinguishable.
      const savedDeadline = Date.now() + 45_000;
      const session = makeSavedSession({
        kind: "Winston",
        podPolicy,
        reconnectDeadlines: { 1: savedDeadline },
      });
      idbState.store.set("phase-draft-host:pod-key-1", session);

      const adapter = new DraftPodHostAdapter();
      const hostTicks: number[] = [];
      adapter.onEvent((event) => {
        if (event.type === "timerTick") hostTicks.push(event.remainingMs);
      });
      const inst = makeInstallation({ persistenceId: "pod-key-1" });
      await adapter.initialize(
        makeConfig({ kind: "Winston", podPolicy, recovery: { session } }),
        inst.installation,
      );
      const host = internalHost(adapter);
      const runtime = host as unknown as {
        lifecycle: string;
        paused: boolean;
        disconnectedSeats: Map<number, { deadlineAt: number }>;
        mutationQueue: Promise<void>;
        detachedContinuations: Set<Promise<void>>;
      };
      // The installed host is paused on the grace it read from the record.
      expect(runtime.lifecycle).toBe("installed");
      expect(runtime.disconnectedSeats.get(1)?.deadlineAt).toBe(savedDeadline);
      expect(runtime.paused).toBe(true);
      expect(host.activeTimerContext).toBeNull();

      const guest = new FakeDraftDataConnection();
      roomState.guestHandlers.get("AAAAA")!(guest);
      await guest.receiveRaw(await encodeDraftWireMessage({
        type: "draft_reconnect",
        draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
        draftToken: "guest-tok-1",
      }));
      const received = () => Promise.all(guest.sentRaw.map((raw) => decodeDraftWireMessage(raw)));
      await vi.waitFor(() => expect(guest.sentRaw.length).toBeGreaterThan(0));
      expect((await received())[0]).toMatchObject({ type: "draft_reconnect_ack", seatIndex: 1 });

      // The reconnect, then the timer continuation it may have started, settle
      // before either outcome is read, so "no clock" is not merely "not yet".
      await vi.waitFor(() => expect(runtime.paused).toBe(false));
      await runtime.mutationQueue;
      await Promise.all([...runtime.detachedContinuations]);
      const armed = pickClock === "Timed";
      expect(host.activeTimerContext).toBe(armed ? "pick" : null);

      // And the clock runs: both the host and the guest see it count down.
      vi.advanceTimersByTime(3_000);
      expect(hostTicks).toHaveLength(armed ? 3 : 0);
      if (armed) {
        await vi.waitFor(async () => {
          expect(await received()).toContainEqual({
            type: "draft_timer_sync",
            remainingMs: hostTicks.at(-1),
          });
        });
        expect(hostTicks.at(-1)).toBeLessThan(hostTicks[0]!);
      }

      await adapter.dispose({ preserveSession: true });
      if (!armed) {
        expect((await received()).some((message) => message.type === "draft_timer_sync")).toBe(false);
      }
    },
  );

  it("answers a join that reached the room before the host subscribed, through the room's own pending path", async () => {
    const signaling = Object.assign(new EventEmitter(), {
      id: "", destroyed: false, disconnected: false,
      destroy: vi.fn(() => { signaling.destroyed = true; signaling.emit("close"); }),
    });
    roomState.transportFactory = {
      create(id: string) {
        signaling.id = id;
        queueMicrotask(() => signaling.emit("open"));
        return signaling;
      },
    };
    const realFetch = globalThis.fetch;
    globalThis.fetch = vi.fn(async () => { throw new Error("offline"); }) as typeof fetch;
    const preparing = deferred();
    const gate = deferred();
    try {
      let held = false;
      idbState.getHook = async (key, fallback) => {
        // The host registers no handler until after its first reads of the saved
        // record, so a connection that arrives while that read is held reaches
        // the room before any handler exists.
        if (key === "phase-draft-host:pod-key-1" && !held) {
          held = true;
          preparing.resolve();
          await gate.promise;
        }
        return fallback();
      };
      const conn = new FakeDraftDataConnection();
      const joinBytes = await encodeDraftWireMessage({
        type: "draft_join", displayName: "Early guest", draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      });
      const inst = makeInstallation({ persistenceId: "pod-key-1" });
      const adapter = new DraftPodHostAdapter();
      const initializing = adapter.initialize(
        makeConfig({ persistenceId: "pod-key-1", preferredRoomCode: "PREPB" }),
        inst.installation,
      );
      await preparing.promise;

      // The room is registered and the host has not subscribed: the connection
      // and its frame sit in the room's own pending path.
      signaling.emit("connection", conn);
      conn.simulateOpen();
      await conn.receiveRaw(joinBytes);
      expect(conn.sentRaw).toHaveLength(0);
      expect(conn.open).toBe(true);

      gate.resolve();
      await initializing;
      await vi.waitFor(() => expect(conn.sentRaw.length).toBeGreaterThan(0));
      await expect(decodeDraftWireMessage(conn.sentRaw[0]!)).resolves.toMatchObject({ type: "draft_welcome" });
      await adapter.dispose();
    } finally {
      gate.resolve();
      globalThis.fetch = realFetch;
    }
  });

  it("compensates and restores the quiesced predecessor on pre-entry, transfer-read, mid-restore, write, locator, supersession, and abort failures without deadlocking", async () => {
    const installLiveA = async (key: string, roomCode: string) => {
      const adapterA = new DraftPodHostAdapter();
      await adapterA.initialize(
        makeConfig({ persistenceId: key, preferredRoomCode: roomCode }),
        makeInstallation({ persistenceId: key }).installation,
      );
      await adapterA.startDraft();
      const priorLocator = captureDraftHostLocator()!;
      const priorIdb = structuredClone(idbState.store.get(`phase-draft-host:${key}`)) as PersistedDraftHostSession;
      const priorEngine = wasmState.sessionJson!;
      return { adapterA, priorLocator, priorIdb, priorEngine };
    };

    const assertARestored = async (
      adapterA: DraftPodHostAdapter,
      key: string,
      priorLocator: string,
      priorEngine: string,
      expectedPickBeforeNewPick: number,
    ) => {
      expect(captureDraftHostLocator()).toBe(priorLocator);
      expect(wasmState.sessionJson).toBe(priorEngine);
      expect((idbState.store.get(`phase-draft-host:${key}`) as PersistedDraftHostSession).draftSessionJson)
        .toBe(priorEngine);
      await adapterA.submitPick(["card-after-resume"]);
      expect(wasmState.pickNumber).toBe(expectedPickBeforeNewPick + 1);
      expect((idbState.store.get(`phase-draft-host:${key}`) as PersistedDraftHostSession).draftSessionJson)
        .toContain(`"pick_number":${expectedPickBeforeNewPick + 1}`);
      await withDraftEngineOperation((lease) => {
        expect(lease.currentOwner()).not.toBeNull();
      });
    };

    // (a) Pre-engine-entry captureInstallation failure resumes A with original owners
    {
      const { adapterA, priorLocator, priorEngine } = await installLiveA("comp-a", "CMPA2");
      const hostA = internalHost(adapterA);
      const captureSpy = vi.spyOn(hostA, "captureInstallation").mockRejectedValueOnce(new Error("capture failed"));
      const instB = makeInstallation({ predecessor: adapterA, persistenceId: "comp-a" });
      await expect(
        new DraftPodHostAdapter().initialize(
          makeConfig({ persistenceId: "comp-a", preferredRoomCode: "CMPA3" }),
          instB.installation,
        ),
      ).rejects.toThrow("capture failed");
      captureSpy.mockRestore();
      expect(instB.released()).toBe(true);
      await assertARestored(adapterA, "comp-a", priorLocator, priorEngine, 1);
      await adapterA.dispose({ preserveSession: true });
    }

    // (b) Same-key prepareDraftHostSessionTransfer checkpoint-read failure preserves A's live priorOwner
    {
      const { adapterA, priorLocator, priorEngine } = await installLiveA("comp-b", "CMPB2");
      let getCount = 0;
      idbState.getHook = async (_key, fallback) => {
        getCount++;
        // First get is pre-entry loadDraftHostSession; second get is transfer checkpoint read
        if (getCount === 2) throw new Error("checkpoint read failed");
        return fallback();
      };
      const instB = makeInstallation({ predecessor: adapterA, persistenceId: "comp-b" });
      await expect(
        new DraftPodHostAdapter().initialize(
          makeConfig({ persistenceId: "comp-b", preferredRoomCode: "CMPB3" }),
          instB.installation,
        ),
      ).rejects.toThrow("checkpoint read failed");
      idbState.getHook = null;
      expect(instB.released()).toBe(true);
      await assertARestored(adapterA, "comp-b", priorLocator, priorEngine, 1);
      await adapterA.dispose({ preserveSession: true });
    }

    // (c) Mid-restore workspace reconciliation + settlement outbox persistence followed by a throw
    // rejects without deadlocking draftEngineOperationTail, closes buffered connections, rolls back IDB, and restores A
    {
      const { adapterA, priorLocator, priorEngine } = await installLiveA("comp-c", "CMPC2");
      const hostA = internalHost(adapterA);
      // Plant stale workspace + settlement outbox on the checkpoint that B will restore, then fail on the final persist
      const origCapture = hostA.captureInstallation.bind(hostA);
      vi.spyOn(hostA, "captureInstallation").mockImplementationOnce(async (lease) => {
        await origCapture(lease);
        const stored = idbState.store.get("phase-draft-host:comp-c") as PersistedDraftHostSession;
        stored.perSeatWorkspaceSnapshots = {
          0: {
            schemaVersion: 1,
            placements: { staleCard: { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
        };
        const matchBinding = {
          podId: "pod-1",
          matchId: "m-1",
          round: 1,
          sessionKey: "sk-1",
          lease: "lease-1",
          nonce: "nonce-1",
          revision: 1,
          matchAuthoritySeat: 0,
        };
        stored.matchBindings = [matchBinding];
        stored.settlementOutbox = [
          {
            receiptId: "rcpt-1",
            binding: matchBinding,
            winnerSeat: 0,
          },
        ];
        stored.draftSessionJson = JSON.stringify({
          status: "Drafting",
          pick_number: 1,
          tag: "created",
          pool: [{ instance_id: "fresh-card", name: "Opt", type_line: "Instant" }],
          pairings: [{ match_id: "m-1", round: 1, seat_a: 0, seat_b: 1, status: "InProgress" }],
        });
      });

      let writesDuringB = 0;
      idbState.setHook = async (_key, _value, fallback) => {
        // The capture write is #1; the staged restore writes land together as
        // the one promotion write, #2. A rejected transaction applies nothing,
        // so the failing write throws before it lands.
        writesDuringB++;
        if (writesDuringB === 2) {
          throw new Error("final restore persist failed");
        }
        await fallback();
      };

      const instB = makeInstallation({ predecessor: adapterA, persistenceId: "comp-c" });
      await expect(
        new DraftPodHostAdapter().initialize(
          makeConfig({ persistenceId: "comp-c", preferredRoomCode: "CMPC3" }),
          instB.installation,
        ),
      ).rejects.toThrow("final restore persist failed");
      idbState.setHook = null;
      expect(writesDuringB).toBe(2);
      // The failed promotion left the captured checkpoint untouched.
      expect((idbState.store.get("phase-draft-host:comp-c") as PersistedDraftHostSession).draftSessionJson)
        .toContain('"tag":"created"');
      expect(instB.released()).toBe(true);
      expect(captureDraftHostLocator()).toBe(priorLocator);
      expect(wasmState.sessionJson).toBe(priorEngine);
      // Buffered connection arriving on a failing installation after subscribeGuests() is closed on cleanup
      const bufferedConn = new FakeDraftDataConnection();
      const instCBuffered = makeInstallation({
        predecessor: adapterA,
        persistenceId: "comp-c",
        isPublishedCurrent() {
          roomState.guestHandlers.get("CMPC4")?.(bufferedConn);
          return false;
        },
      });
      await expect(
        new DraftPodHostAdapter().initialize(
          makeConfig({ persistenceId: "comp-c", preferredRoomCode: "CMPC4" }),
          instCBuffered.installation,
        ),
      ).rejects.toThrow("Draft host installation publication superseded");
      expect(bufferedConn.open).toBe(false);
      expect(bufferedConn.listenerLog).toContain("off:data");
      // Engine tail is not deadlocked and A still runs picks & owned saves
      await adapterA.submitPick(["card-after-mid-restore"]);
      expect(wasmState.pickNumber).toBe(2);
      await adapterA.dispose({ preserveSession: true });
    }

    // (d) importSession / transfer.save failure restores IDB + engine + A
    {
      const { adapterA, priorLocator, priorEngine } = await installLiveA("comp-d", "CMPD2");
      const instB = makeInstallation({ predecessor: adapterA, persistenceId: "comp-d" });
      let importCalls = 0;
      wasmState.importHook = (_json, _diff, fallback) => {
        importCalls++;
        if (importCalls === 1) {
          wasmState.sessionJson = '{"mutated":"before-throw"}';
          throw new Error("import failed mid-restore");
        }
        return fallback();
      };
      await expect(
        new DraftPodHostAdapter().initialize(
          makeConfig({ persistenceId: "comp-d", preferredRoomCode: "CMPD3" }),
          instB.installation,
        ),
      ).rejects.toThrow("import failed mid-restore");
      wasmState.importHook = null;
      expect(importCalls).toBe(2);
      await assertARestored(adapterA, "comp-d", priorLocator, priorEngine, 1);
      await adapterA.dispose({ preserveSession: true });
    }

    // (e) isPublishedCurrent === false AND publishDraftHostLocator write-then-throw restore locator + IDB + engine + A
    //     and pre-publish abort leaves localStorage untouched
    {
      const { adapterA, priorLocator, priorEngine } = await installLiveA("comp-e", "CMPE2");
      // Supersession after locator write
      const instSup = makeInstallation({
        predecessor: adapterA,
        persistenceId: "comp-e",
        isPublishedCurrent: () => false,
      });
      await expect(
        new DraftPodHostAdapter().initialize(
          makeConfig({ persistenceId: "comp-e", preferredRoomCode: "CMPE3" }),
          instSup.installation,
        ),
      ).rejects.toThrow("Draft host installation publication superseded");
      await assertARestored(adapterA, "comp-e", priorLocator, priorEngine, 1);

      // Write-then-throw on publishDraftHostLocator
      const priorAfterPick = wasmState.sessionJson!;
      const origSetItem = localStorage.setItem.bind(localStorage);
      const writeThrow = vi.spyOn(localStorage, "setItem").mockImplementationOnce((key: string, value: string) => {
        origSetItem(key, value);
        throw new Error("locator quota after write");
      });
      const instThrow = makeInstallation({ predecessor: adapterA, persistenceId: "comp-e" });
      await expect(
        new DraftPodHostAdapter().initialize(
          makeConfig({ persistenceId: "comp-e", preferredRoomCode: "CMPE4" }),
          instThrow.installation,
        ),
      ).rejects.toThrow("locator quota after write");
      writeThrow.mockRestore();
      await assertARestored(adapterA, "comp-e", priorLocator, priorAfterPick, 2);

      // Pre-publish abort leaves localStorage untouched
      const priorBeforeAbort = wasmState.sessionJson!;
      const setItemCalls = vi.spyOn(localStorage, "setItem");
      let abortBeforePublish = false;
      const instAbort = makeInstallation({
        predecessor: adapterA,
        persistenceId: "comp-e",
        isPreparingCurrent: () => !abortBeforePublish,
      });
      const origPrepare = instAbort.installation.prepare;
      instAbort.installation.prepare = (pub) => {
        abortBeforePublish = true;
        return origPrepare(pub);
      };
      await expect(
        new DraftPodHostAdapter().initialize(
          makeConfig({ persistenceId: "comp-e", preferredRoomCode: "CMPE5" }),
          instAbort.installation,
        ),
      ).rejects.toThrow("Draft pod host initialization aborted");
      expect(setItemCalls).not.toHaveBeenCalled();
      setItemCalls.mockRestore();
      await assertARestored(adapterA, "comp-e", priorLocator, priorBeforeAbort, 3);
      await adapterA.dispose({ preserveSession: true });
    }

    // (f) config.signal abort during A's held capture write closes B, drains pendingHostDisposal, and restores A
    // (g) pendingHostResult.destroy() throwing during disposePending still completes compensation
    // (i) draft_suggest_lands arriving on A during quiesce before B fails does not wedge seat after A resumes
    {
      const { adapterA, priorLocator, priorEngine } = await installLiveA("comp-fg", "CMPF2");
      const hostA = internalHost(adapterA) as unknown as {
        guestSessions: Map<number, DraftPeerSession>;
        perSeatWorkspaceSnapshots: Map<number, unknown>;
        handleGuestSessionMessage: (seat: number, msg: unknown, session: DraftPeerSession) => void;
      };
      const guestSession = {
        send: vi.fn(async () => {}),
        close: vi.fn(),
      } as unknown as DraftPeerSession;
      hostA.guestSessions.set(1, guestSession);
      hostA.perSeatWorkspaceSnapshots.set(1, {
        schemaVersion: 1,
        placements: { "card-pool": { zone: "deck", row: 0, column: 0, order: 0 } },
        virtualBasics: [],
      });

      const saveEntered = deferred();
      const saveGate = deferred();
      let setCount = 0;
      idbState.setHook = async (_key, _value, fallback) => {
        setCount++;
        // #1 is A's captureInstallation, held while B is still before its decision
        if (setCount === 1) {
          saveEntered.resolve();
          await saveGate.promise;
        }
        await fallback();
      };
      roomState.destroyHook = (roomCode) => {
        if (roomCode === "CMPF3") {
          throw new Error("peer destroy threw during cleanup");
        }
      };

      const abortController = new AbortController();
      const instB = makeInstallation({ predecessor: adapterA, persistenceId: "comp-fg" });
      const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
      try {
        const initB = new DraftPodHostAdapter().initialize(
          makeConfig({
            persistenceId: "comp-fg",
            preferredRoomCode: "CMPF3",
            signal: abortController.signal,
          }),
          instB.installation,
        );
        await saveEntered.promise;
        // Send draft_suggest_lands to quiesced A while B is held
        hostA.handleGuestSessionMessage(
          1,
          { type: "draft_suggest_lands", requestId: "req-during-quiesce" },
          guestSession,
        );
        abortController.abort();
        saveGate.resolve();
        await expect(initB).rejects.toThrow(/Draft host is closed|Draft pod host initialization aborted/);
      } finally {
        warn.mockRestore();
      }
      idbState.setHook = null;
      roomState.destroyHook = null;

      await assertARestored(adapterA, "comp-fg", priorLocator, priorEngine, 1);
      // Seat 1 is NOT wedged after A resumes: switch engine to Deckbuilding so draft_suggest_lands resolves
      wasmState.sessionJson = JSON.stringify({ status: "Deckbuilding", pick_number: 2 });
      hostA.handleGuestSessionMessage(
        1,
        { type: "draft_suggest_lands", requestId: "req-after-resume" },
        guestSession,
      );
      await vi.waitFor(() => {
        expect(guestSession.send).toHaveBeenCalledWith(
          expect.objectContaining({ type: "draft_suggest_lands_result", requestId: "req-after-resume" }),
        );
      });
      await adapterA.dispose({ preserveSession: true });
    }

    // (h) Predecessor disposed mid-attempt does NOT resume disposed A and releases same-key storageOwner
    {
      const { adapterA } = await installLiveA("comp-h", "CMPH2");
      let setCount = 0;
      idbState.setHook = async (_key, _value, fallback) => {
        setCount++;
        if (setCount === 2) {
          await adapterA.dispose({ preserveSession: true });
          throw new Error("b write failed after predecessor disposed");
        }
        await fallback();
      };
      const instB = makeInstallation({ predecessor: adapterA, persistenceId: "comp-h" });
      await expect(
        new DraftPodHostAdapter().initialize(
          makeConfig({ persistenceId: "comp-h", preferredRoomCode: "CMPH3" }),
          instB.installation,
        ),
      ).rejects.toThrow("b write failed after predecessor disposed");
      idbState.setHook = null;
      // Same-key storage lane was released (not leaked), so a new transfer expecting null succeeds
      const probe = reserveDraftHostSession("comp-h");
      const probeTransfer = await prepareDraftHostSessionTransfer(probe, null);
      await probeTransfer.rollback();
      releaseDraftHostSession(probe);
    }
  });

  it("blocks storage, engine, predecessor, and installation authority when any compensation step fails", async () => {
    const runBlockedScenario = async (
      fault: "locatorRestore" | "engineRestore",
      sameKey: boolean,
    ) => {
      vi.resetModules();
      idbState.store.clear();
      idbState.getHook = null;
      idbState.setHook = null;
      idbState.delHook = null;
      wasmState.sessionJson = null;
      wasmState.pickNumber = 1;
      wasmState.importHook = null;
      wasmState.exportHook = null;
      localStorage.clear();

      const hostMod = await import("../draftPodHostAdapter");
      const adapterMod = await import("../draft-adapter");
      const persistMod = await import("../../services/draftPersistence");

      const keyA = `blk-a-${fault}`;
      const keyB = sameKey ? keyA : `blk-b-${fault}`;

      const adapterA = new hostMod.DraftPodHostAdapter();
      const makeInst = (
        predecessor: typeof adapterA | null,
        key: string,
        isPublishedCurrent: () => boolean,
        onBlock?: (err: unknown) => void,
      ): DraftPodHostInstallation => {
        let cap: string | null = null;
        return {
          predecessor,
          isPreparingCurrent: () => true,
          async enter() {
            cap = persistMod.captureDraftHostLocator();
            return () => {};
          },
          prepare(publication: DraftPodHostPublication) {
            return {
              locator: persistMod.prepareDraftHostLocator(cap, makeLocatorMeta(key, publication.roomCode)),
              commit() {
                return () => {};
              },
            };
          },
          isPublishedCurrent,
          beginCommit: () => {},
          block: onBlock ?? (() => {}),
        };
      };

      const instA = makeInst(null, keyA, () => true);
      await adapterA.initialize(
        makeConfig({ persistenceId: keyA, preferredRoomCode: "BKAA2" }),
        instA,
      );
      await adapterA.startDraft();
      const priorOwner = (adapterA as unknown as { host: P2PDraftHost }).host.installedStorageOwner!;

      let inCompensation = false;
      let noopLocatorRestore: ReturnType<typeof vi.spyOn> | null = null;
      if (fault === "locatorRestore") {
        const origSetItem = localStorage.setItem.bind(localStorage);
        noopLocatorRestore = vi.spyOn(localStorage, "setItem").mockImplementation((k: string, v: string) => {
          if (inCompensation) return;
          origSetItem(k, v);
        });
      } else if (fault === "engineRestore") {
        wasmState.importHook = (_json, _diff, fallback) => {
          if (inCompensation) throw new Error("engine restore failed");
          return fallback();
        };
      }

      const blockSpy = vi.fn();
      const instB = makeInst(
        adapterA,
        keyB,
        () => {
          inCompensation = true;
          return false;
        },
        blockSpy,
      );

      const adapterB = new hostMod.DraftPodHostAdapter();
      await expect(
        adapterB.initialize(
          makeConfig({
            persistenceId: keyB,
            preferredRoomCode: "BKBB2",
          }),
          instB,
        ),
      ).rejects.toThrow("Draft host installation compensation failed");

      noopLocatorRestore?.mockRestore();
      idbState.setHook = null;
      idbState.delHook = null;
      wasmState.importHook = null;

      expect(blockSpy).toHaveBeenCalledOnce();
      await expect(adapterA.getHostView()).rejects.toThrow();
      if (sameKey) {
        await expect(
          persistMod.saveOwnedDraftHostSession(priorOwner, makeSavedSession({ persistenceId: keyA })),
        ).rejects.toThrow("Blocked");
      } else {
        await expect(
          persistMod.saveOwnedDraftHostSession(priorOwner, makeSavedSession({ persistenceId: keyA })),
        ).rejects.toThrow("Stale");
        const targetRes = persistMod.reserveDraftHostSession(keyB);
        await expect(
          persistMod.prepareDraftHostSessionTransfer(targetRes, null),
        ).rejects.toThrow("Blocked");
        persistMod.releaseDraftHostSession(targetRes);
      }
      await expect(
        adapterMod.withDraftEngineOperation((lease) => lease.currentOwner()),
      ).rejects.toThrow("Draft engine authority blocked");
    };

    await runBlockedScenario("locatorRestore", true);
    await runBlockedScenario("engineRestore", true);
    await runBlockedScenario("locatorRestore", false);
  });

  describe("the host locator and the server backup around the commit", () => {
    const BACKUP_URL = "https://backup.example";

    /** A lock manager that grants the first `grants` requests and refuses the rest. */
    function installLockManager(grants: number): { requests: () => number } {
      let requests = 0;
      Object.defineProperty(globalThis.navigator, "locks", {
        configurable: true,
        value: {
          request: vi.fn(async (_name: string, _options: unknown, callback: (lock: unknown) => unknown) => {
            requests += 1;
            if (requests > grants) throw new DOMException("refused", "NotAllowedError");
            return callback({ name: _name });
          }),
          query: async () => ({ held: [], pending: [] }),
        },
      });
      return { requests: () => requests };
    }

    afterEach(() => {
      Reflect.deleteProperty(globalThis.navigator, "locks");
      vi.unstubAllGlobals();
    });

    async function installLiveHost(key: string, roomCode: string) {
      const adapter = new DraftPodHostAdapter();
      await adapter.initialize(
        makeConfig({ persistenceId: key, preferredRoomCode: roomCode }),
        makeInstallation({ persistenceId: key }).installation,
      );
      await adapter.startDraft();
      return adapter;
    }

    it("leaves the predecessor resumed and the installation unblocked when the locator publication is refused", async () => {
      const predecessor = await installLiveHost("loc-refused", "QRFA2");
      const priorLocator = captureDraftHostLocator();
      expect(priorLocator).not.toBeNull();

      const locks = installLockManager(0);
      const order: string[] = [];
      const refused = makeInstallation({ predecessor, persistenceId: "loc-refused", orderLog: order });
      const failure = await new DraftPodHostAdapter()
        .initialize(makeConfig({ persistenceId: "loc-refused", preferredRoomCode: "QRFB2" }), refused.installation)
        .then(() => null, (error: unknown) => error);
      expect(failure).toBeInstanceOf(Error);
      expect((failure as Error).message).toBe("Draft host locator unavailable: lock-refused");
      // Reach: the one request was the publication's; nothing was written, so nothing was restored.
      expect(locks.requests()).toBe(1);
      expect(captureDraftHostLocator()).toBe(priorLocator);
      expect(refused.blocked()).toBeNull();
      expect(order).toEqual(["enter", "prepare"]);
      await predecessor.submitPick(["card-after-refusal"]);
      await predecessor.dispose({ preserveSession: true });

      // Positive control: a granting lock manager installs the same host.
      Reflect.deleteProperty(globalThis.navigator, "locks");
      installLockManager(Number.POSITIVE_INFINITY);
      const control = new DraftPodHostAdapter();
      await control.initialize(
        makeConfig({ persistenceId: "loc-control", preferredRoomCode: "QRFC2" }),
        makeInstallation({ persistenceId: "loc-control" }).installation,
      );
      expect(control.status).toBe("lobby");
      await control.dispose({ preserveSession: true });
    });

    it("blocks the installation when a published locator cannot be restored", async () => {
      // Blocking the engine authority is process-wide state, so this runs in its own module graph.
      vi.resetModules();
      idbState.store.clear();
      idbState.getHook = null;
      idbState.setHook = null;
      idbState.delHook = null;
      wasmState.sessionJson = null;
      wasmState.pickNumber = 1;
      localStorage.clear();
      const hostMod = await import("../draftPodHostAdapter");
      const persistMod = await import("../../services/draftPersistence");

      let captured: string | null = null;
      let blocked: unknown = null;
      const installation: DraftPodHostInstallation = {
        predecessor: null,
        isPreparingCurrent: () => true,
        async enter() {
          captured = persistMod.captureDraftHostLocator();
          return () => {};
        },
        prepare(publication: DraftPodHostPublication) {
          return {
            locator: persistMod.prepareDraftHostLocator(captured, makeLocatorMeta("loc-restore", publication.roomCode)),
            commit() {
              return () => {};
            },
          };
        },
        isPublishedCurrent: () => true,
        beginCommit: () => {},
        block(error) {
          blocked = error;
        },
      };

      let promotionWrites = 0;
      // The publication's step and the promotion's step are granted; the restore's is refused.
      const locks = installLockManager(2);
      idbState.setHook = async (key, _value, fallback) => {
        if (key.startsWith("phase-draft-host:")) {
          promotionWrites += 1;
          throw new Error("promotion write failed");
        }
        await fallback();
      };
      const failure = await new hostMod.DraftPodHostAdapter()
        .initialize(makeConfig({ persistenceId: "loc-restore", preferredRoomCode: "QRSA2" }), installation)
        .then(() => null, (error: unknown) => error);
      idbState.setHook = null;
      expect(failure).toBeInstanceOf(Error);
      const expected = "Draft host installation compensation failed: Draft host locator unavailable: lock-refused";
      expect((failure as Error).message).toBe(expected);
      expect(blocked).toBeInstanceOf(Error);
      expect((blocked as Error).message).toBe(expected);
      // Reach: the publication landed, the promotion's write failed, and the refused restore left it in place.
      expect(promotionWrites).toBe(1);
      expect(locks.requests()).toBe(3);
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).not.toBeNull();
    });

    describe("a final settlement replayed while the installation is provisional", () => {
      const binding = {
        podId: "pod-1",
        matchId: "m-1",
        round: 1,
        sessionKey: "sk-1",
        lease: "lease-1",
        nonce: "nonce-1",
        revision: 1,
        matchAuthoritySeat: 0,
      };

      function replayConfig(key: string, roomCode: string): DraftPodHostConfig {
        const session = makeSavedSession({
          persistenceId: key,
          roomCode,
          matchBindings: [binding],
          settlementOutbox: [{ receiptId: "rcpt-1", binding, winnerSeat: 0 }],
          draftSessionJson: JSON.stringify({
            status: "Drafting",
            pick_number: 1,
            tag: "saved",
            pairings: [{ match_id: "m-1", round: 1, seat_a: 0, seat_b: 1, status: "InProgress" }],
          }),
        });
        idbState.store.set(`phase-draft-host:${key}`, session);
        return makeConfig({
          persistenceId: key,
          preferredRoomCode: roomCode,
          backupEndpoint: BACKUP_URL,
          recovery: { session },
        });
      }

      /** The replayed result completes the draft, as a final settlement does. */
      function completeOnReport(): void {
        wasmMock.apply_draft_action.mockImplementationOnce(() => {
          wasmState.sessionJson = JSON.stringify({
            status: "Complete",
            pick_number: 1,
            pairings: [{ match_id: "m-1", round: 1, seat_a: 0, seat_b: 1, status: "Complete" }],
          });
        });
      }

      function recordDeletes(order: string[], hang = false): { deletes: () => number } {
        let deletes = 0;
        vi.stubGlobal("fetch", vi.fn((_url: string, init?: { method?: string }) => {
          if (init?.method !== "DELETE") return Promise.resolve({ ok: true });
          deletes += 1;
          order.push("DELETE");
          return hang ? new Promise(() => {}) : Promise.resolve({ ok: true });
        }));
        return { deletes: () => deletes };
      }

      it("issues no backup deletion when the publication is superseded", async () => {
        const order: string[] = [];
        const recorder = recordDeletes(order);
        completeOnReport();
        const installation = makeInstallation({ persistenceId: "bk-sup", orderLog: order, isPublishedCurrent: () => false });
        await expect(
          new DraftPodHostAdapter().initialize(replayConfig("bk-sup", "BKSA2"), installation.installation),
        ).rejects.toThrow("Draft host installation publication superseded");
        // Reach: the replay ran (the engine saw the report) before the installation was refused.
        expect(wasmMock.apply_draft_action).toHaveBeenCalledWith(expect.stringContaining("ReportMatchResult"));
        expect(order).toEqual(["enter", "prepare", "publishLocator"]);
        expect(recorder.deletes()).toBe(0);
      });

      it("issues no backup deletion when the promotion fails", async () => {
        const order: string[] = [];
        const recorder = recordDeletes(order);
        completeOnReport();
        idbState.setHook = async (key, _value, fallback) => {
          if (key.startsWith("phase-draft-host:")) throw new Error("promotion write failed");
          await fallback();
        };
        const installation = makeInstallation({ persistenceId: "bk-promo", orderLog: order });
        await expect(
          new DraftPodHostAdapter().initialize(replayConfig("bk-promo", "BKPA2"), installation.installation),
        ).rejects.toThrow("promotion write failed");
        idbState.setHook = null;
        expect(wasmMock.apply_draft_action).toHaveBeenCalledWith(expect.stringContaining("ReportMatchResult"));
        expect(order).toEqual(["enter", "prepare", "publishLocator", "beginCommit"]);
        expect(recorder.deletes()).toBe(0);
      });

      it("deletes the backup once, after the commit", async () => {
        const order: string[] = [];
        const recorder = recordDeletes(order);
        completeOnReport();
        const installation = makeInstallation({ persistenceId: "bk-commit", orderLog: order });
        const adapter = new DraftPodHostAdapter();
        await adapter.initialize(replayConfig("bk-commit", "BKCA2"), installation.installation);
        await vi.waitFor(() => expect(recorder.deletes()).toBe(1));
        expect(order).toEqual(["enter", "prepare", "publishLocator", "beginCommit", "commit", "notify", "DELETE"]);
        await adapter.dispose({ preserveSession: true });
        expect(recorder.deletes()).toBe(1);
      });

      it("does not let a backup deletion that never settles stall later host mutations", async () => {
        const order: string[] = [];
        const recorder = recordDeletes(order, true);
        completeOnReport();
        const installation = makeInstallation({ persistenceId: "bk-hung", orderLog: order });
        const adapter = new DraftPodHostAdapter();
        await adapter.initialize(replayConfig("bk-hung", "BKHA2"), installation.installation);
        await vi.waitFor(() => expect(recorder.deletes()).toBe(1));
        const host = internalHost(adapter) as unknown as {
          enqueueAuthoritativeMutation: <T>(mutation: () => Promise<T>) => Promise<T>;
        };
        const later = await Promise.race([
          host.enqueueAuthoritativeMutation(async () => "ran"),
          new Promise<string>((resolve) => setTimeout(() => resolve("BLOCKED"), 200)),
        ]);
        expect(later).toBe("ran");
        expect(recorder.deletes()).toBe(1);
        await adapter.dispose({ preserveSession: true });
      });
    });
  });

  describe("the point of no return", () => {
    const hostKey = (id: string) => `phase-draft-host:${id}`;
    const tick = () => new Promise<void>((resolve) => setTimeout(resolve, 0));

    /** Holds the promotion's write on `id` until the gate opens; records that it was reached. */
    function holdPromotionWrite(id: string) {
      const entered = deferred();
      const gate = deferred();
      idbState.setHook = async (key, _value, fallback) => {
        if (key === hostKey(id)) {
          entered.resolve();
          await gate.promise;
        }
        await fallback();
      };
      return { entered, gate };
    }

    it("calls the mark before the record is written and in order, and installs without a transfer in the same order", async () => {
      const order: string[] = [];
      let recordAtMark: boolean | null = null;
      const adapter = new DraftPodHostAdapter();
      const inst = makeInstallation({
        persistenceId: "mark-order",
        orderLog: order,
        onBeginCommit: () => {
          recordAtMark = idbState.store.has(hostKey("mark-order"));
        },
      });
      await adapter.initialize(makeConfig({ persistenceId: "mark-order", preferredRoomCode: "MRKA2" }), inst.installation);
      expect(order).toEqual(["enter", "prepare", "publishLocator", "beginCommit", "commit", "notify"]);
      expect(recordAtMark).toBe(false);
      expect(idbState.store.get(hostKey("mark-order"))).toMatchObject({ generation: 1 });
      await adapter.dispose({ preserveSession: true });

      const noRecordOrder: string[] = [];
      const bare = new DraftPodHostAdapter();
      const bareInst = makeInstallation({ orderLog: noRecordOrder, withLocator: false });
      await bare.initialize(makeConfig({ persistenceId: undefined, preferredRoomCode: "MRKB2" }), bareInst.installation);
      expect(noRecordOrder).toEqual(["enter", "prepare", "beginCommit", "commit", "notify"]);
      expect(bare.status).toBe("lobby");
      await bare.dispose({ preserveSession: true });
    });

    it.each(["abort", "dispose"] as const)(
      "keeps the host being installed when a %s arrives after the decision and before the commit",
      async (trigger) => {
        const id = `gap-${trigger}`;
        const code = trigger === "abort" ? "GAPA2" : "GAPD2";
        const { entered, gate } = holdPromotionWrite(id);
        const order: string[] = [];
        const controller = new AbortController();
        const adapter = new DraftPodHostAdapter();
        const inst = makeInstallation({ persistenceId: id, orderLog: order });
        const init = adapter.initialize(
          makeConfig({ persistenceId: id, preferredRoomCode: code, signal: controller.signal }),
          inst.installation,
        );
        await entered.promise;
        expect(order).toEqual(["enter", "prepare", "publishLocator", "beginCommit"]);

        let disposing: Promise<void> | null = null;
        if (trigger === "abort") controller.abort();
        else disposing = adapter.dispose({ preserveSession: true });
        await tick();
        // Nothing tears the provisional host down once the decision was made.
        expect(roomState.results.get(code)?.destroy).not.toHaveBeenCalled();
        expect(roomState.results.get(code)?.destroy).not.toHaveBeenCalled();

        gate.resolve();
        await init;
        expect(order).toEqual(["enter", "prepare", "publishLocator", "beginCommit", "commit", "notify"]);
        expect(idbState.store.get(hostKey(id))).toMatchObject({ generation: 1 });
        expect(adapter.status).toBe("lobby");
        if (disposing) {
          // A dispose that arrived in the gap ends the committed host afterwards.
          await disposing;
          expect(roomState.results.get(code)?.destroy).toHaveBeenCalledTimes(1);
        } else {
          expect(roomState.results.get(code)?.destroy).not.toHaveBeenCalled();
          await adapter.dispose({ preserveSession: true });
        }
      },
    );

    it.each(["supersession", "abort", "dispose"] as const)(
      "declines a %s that arrives before the decision and leaves the stored record byte-identical",
      async (trigger) => {
        const id = `decline-${trigger}`;
        const code = `DEC${trigger.slice(0, 1).toUpperCase()}2`;
        const first = new DraftPodHostAdapter();
        await first.initialize(
          makeConfig({ persistenceId: id, preferredRoomCode: `FRS${trigger.slice(0, 1).toUpperCase()}2` }),
          makeInstallation({ persistenceId: id }).installation,
        );
        await first.dispose({ preserveSession: true });
        const checkpoint = structuredClone(idbState.store.get(hostKey(id)));
        expect(checkpoint).toMatchObject({ generation: 1 });

        const readEntered = deferred();
        const readGate = deferred();
        let armed = false;
        let superseded = false;
        let hostWrites = 0;
        idbState.getHook = async (key, fallback) => {
          if (armed && key === hostKey(id)) {
            armed = false;
            readEntered.resolve();
            await readGate.promise;
          }
          return fallback();
        };
        idbState.setHook = async (key, _value, fallback) => {
          if (key === hostKey(id)) hostWrites++;
          await fallback();
        };

        const controller = new AbortController();
        const order: string[] = [];
        const inst = makeInstallation({
          persistenceId: id,
          orderLog: order,
          isPublishedCurrent: () => !superseded,
        });
        const origPrepare = inst.installation.prepare;
        inst.installation.prepare = (publication) => {
          armed = true;
          return origPrepare(publication);
        };
        const adapter = new DraftPodHostAdapter();
        const init = adapter.initialize(
          makeConfig({ persistenceId: id, preferredRoomCode: code, signal: controller.signal }),
          inst.installation,
        );
        const settled = init.then(() => null, (error: unknown) => error);
        await readEntered.promise;
        if (trigger === "supersession") superseded = true;
        else if (trigger === "abort") controller.abort();
        let disposing: Promise<void> | null = null;
        if (trigger === "dispose") disposing = adapter.dispose({ preserveSession: true });
        readGate.resolve();

        const failure = await settled;
        await disposing;
        expect(failure).toBeInstanceOf(Error);
        expect(order).not.toContain("beginCommit");
        expect(order).not.toContain("commit");
        expect(idbState.store.get(hostKey(id))).toEqual(checkpoint);
        expect(hostWrites).toBe(0);
        expect(roomState.results.get(code)?.destroy).toHaveBeenCalled();
        expect(inst.released()).toBe(true);

        // Reach: the same flow with nothing arriving lands the staged write.
        idbState.getHook = null;
        idbState.setHook = null;
        const reach = new DraftPodHostAdapter();
        await reach.initialize(
          makeConfig({ persistenceId: id, preferredRoomCode: `RCH${trigger.slice(0, 1).toUpperCase()}2` }),
          makeInstallation({ persistenceId: id }).installation,
        );
        expect(idbState.store.get(hostKey(id))).not.toEqual(checkpoint);
        await reach.dispose({ preserveSession: true });
      },
    );

    it("compensates when the promotion write fails after the mark and leaves the record untouched", async () => {
      const id = "promotion-fails";
      idbState.setHook = async (key, _value, fallback) => {
        if (key === hostKey(id)) throw new Error("promotion write failed");
        await fallback();
      };
      const order: string[] = [];
      const adapter = new DraftPodHostAdapter();
      const inst = makeInstallation({ persistenceId: id, orderLog: order });
      await expect(
        adapter.initialize(makeConfig({ persistenceId: id, preferredRoomCode: "PRFA2" }), inst.installation),
      ).rejects.toThrow("promotion write failed");
      expect(order).toEqual(["enter", "prepare", "publishLocator", "beginCommit"]);
      expect(roomState.results.get("PRFA2")?.destroy).toHaveBeenCalledTimes(1);
      expect(adapter.status).toBe("error");
      expect(inst.released()).toBe(true);
      expect(inst.blocked()).toBeNull();
      expect(idbState.store.has(hostKey(id))).toBe(false);
      expect(captureDraftHostLocator()).toBeNull();

      // The lane is usable afterwards.
      idbState.setHook = null;
      const retry = new DraftPodHostAdapter();
      await retry.initialize(
        makeConfig({ persistenceId: id, preferredRoomCode: "PRFB2" }),
        makeInstallation({ persistenceId: id }).installation,
      );
      expect(idbState.store.get(hostKey(id))).toMatchObject({ generation: 1 });
      await retry.dispose({ preserveSession: true });
    });
  });

  /** Another draft takes the tab's engine, as a resumed Quick draft does. */
  const takeEngine = () => withDraftEngineOperation((lease) => {
    lease.importSession(JSON.stringify({ status: "Drafting", pick_number: 1, tag: "other" }), 2);
  });
  const storedPod = (key: string) =>
    idbState.store.get(`phase-draft-host:${key}`) as PersistedDraftHostSession | undefined;
  const openPod = async (key: string, roomCode: string) => {
    const adapter = new DraftPodHostAdapter();
    await adapter.initialize(
      makeConfig({ persistenceId: key, preferredRoomCode: roomCode }),
      makeInstallation({ persistenceId: key }).installation,
    );
    return adapter;
  };
  const failHostWrites = (key: string) => {
    idbState.setHook = async (target, _value, fallback) => {
      if (target === `phase-draft-host:${key}`) throw new Error("disk full");
      await fallback();
    };
  };

  describe("a lobby holds no engine session", () => {
    it("keeps the lobby when another draft takes the engine after a start that could not be saved", async () => {
      const pod = await openPod("start-unsaved", "STRT2");
      failHostWrites("start-unsaved");
      await expect(pod.startDraft()).rejects.toThrow("disk full");
      idbState.setHook = null;
      // Reach guard: the start got as far as the engine and was rolled back.
      expect(wasmMock.create_multiplayer_draft).toHaveBeenCalledOnce();
      expect(pod.isStarted).toBe(false);

      await takeEngine();

      await expect(pod.getHostView()).resolves.toMatchObject({ status: "Lobby" });
      await pod.startDraft();
      expect(storedPod("start-unsaved")?.draftStarted).toBe(true);
      // The paired positive: a started pod does hold the session it created.
      await takeEngine();
      await expect(pod.getHostView()).rejects.toThrow("Stale draft host installation");
      await pod.dispose({ preserveSession: true });
    });

    it.each([
      ["closed", (pod: DraftPodHostAdapter) => { void internalHost(pod).dispose(); }],
      ["lost the engine to another draft", () => takeEngine()],
    ] as const)("reports a start's own failure when the host %s while the start was saving", async (_end, end) => {
      const pod = await openPod("start-closed", "STRT3");
      idbState.setHook = async () => {
        await end(pod);
        throw new Error("disk full");
      };
      await expect(pod.startDraft()).rejects.toThrow("disk full");
      expect(wasmMock.create_multiplayer_draft).toHaveBeenCalledOnce();
      idbState.setHook = null;
      await pod.dispose({ preserveSession: true });
    });

    it.each(["before", "after"] as const)(
      "resumes a lobby without the engine session of another draft when its replacement fails %s entering the engine",
      async (stage) => {
        const lobby = await openPod("lobby-a", "QBBY2");
        await takeEngine();
        const saved = makeSavedSession({ persistenceId: "lobby-b", roomCode: "QBBY3" });
        idbState.store.set("phase-draft-host:lobby-b", saved);
        if (stage === "before") failHostWrites("lobby-a");
        else {
          wasmState.importHook = (json, _difficulty, fallback) => {
            if (json === saved.draftSessionJson) throw new Error("import failed");
            return fallback();
          };
        }
        const imports = wasmMock.import_multiplayer_session.mock.calls.length;
        await expect(new DraftPodHostAdapter().initialize(
          makeConfig({ persistenceId: "lobby-b", preferredRoomCode: "QBBY3", recovery: { session: saved } }),
          makeInstallation({ predecessor: lobby, persistenceId: "lobby-b" }).installation,
        )).rejects.toThrow(stage === "before" ? "disk full" : "import failed");
        idbState.setHook = null;
        wasmState.importHook = null;
        expect(wasmMock.import_multiplayer_session.mock.calls.length > imports).toBe(stage === "after");

        await takeEngine();

        await expect(lobby.getHostView()).resolves.toMatchObject({ status: "Lobby" });
        await lobby.dispose({ preserveSession: true });
      },
    );
  });

  it.each(["lobby", "drafting"] as const)("does not write a %s pod's record back when the pod ends while its replacement captures it", async (phase) => {
    const pod = await openPod("ended-capture", "ENDC2");
    if (phase === "drafting") await pod.startDraft();
    failHostWrites("ended-capture");
    if (phase === "drafting") await expect(pod.submitPick(["card-1"])).rejects.toThrow("disk full");
    else pod.kickPlayer(1);
    await expect(pod.getHostView()).rejects.toThrow("disk full");

    // That change is still unsaved, so the replacement's capture saves it first.
    const saveEntered = deferred();
    const saveGate = deferred();
    const writes: string[] = [];
    idbState.setHook = async (key, _value, fallback) => {
      if (writes.length === 0) {
        writes.push(`save ${key}`);
        saveEntered.resolve();
        await saveGate.promise;
      } else {
        writes.push(`save ${key}`);
      }
      await fallback();
    };
    idbState.delHook = async (key, fallback) => {
      writes.push(`delete ${key}`);
      await fallback();
    };
    const replacement = new DraftPodHostAdapter().initialize(
      makeConfig({ persistenceId: "ended-next", preferredRoomCode: "ENDC3" }),
      makeInstallation({ predecessor: pod, persistenceId: "ended-next" }).installation,
    ).then(() => "installed", (error: unknown) => String(error));
    await saveEntered.promise;
    const ended = pod.dispose({ preserveSession: false });
    saveGate.resolve();

    await ended;
    const outcome = await replacement;
    idbState.setHook = null;
    idbState.delHook = null;
    // Reach guard: the end deleted the record behind the capture's save.
    expect(writes.slice(0, 2)).toEqual([
      "save phase-draft-host:ended-capture",
      "delete phase-draft-host:ended-capture",
    ]);
    expect(storedPod("ended-capture")).toBeUndefined();
    expect(outcome).toContain("Draft host is not quiesced for capture");
  });

  it("does not write a pod's record back when the pod ends while its replacement exports it", async () => {
    const pod = await openPod("ended-export", "ENDE2");
    await pod.startDraft();
    let ended: Promise<void> | undefined;
    wasmState.exportHook = (fallback) => {
      ended ??= pod.dispose({ preserveSession: false });
      return fallback();
    };

    const outcome = await new DraftPodHostAdapter().initialize(
      makeConfig({ persistenceId: "export-next", preferredRoomCode: "ENDE3" }),
      makeInstallation({ predecessor: pod, persistenceId: "export-next" }).installation,
    ).then(() => "installed", (error: unknown) => String(error));

    wasmState.exportHook = null;
    // Reach guard: the capture's own export ended the pod.
    expect(ended).toBeDefined();
    await ended;
    expect(storedPod("ended-export")).toBeUndefined();
    expect(outcome).toContain("Draft host is not quiesced for capture");
  });

  it("saves a pick left unsaved by a failed capture once the pod resumes", async () => {
    const pod = await openPod("heal-a", "HEAR2");
    await pod.startDraft();
    failHostWrites("heal-a");
    await expect(pod.submitPick(["card-1"])).rejects.toThrow("disk full");
    await expect(new DraftPodHostAdapter().initialize(
      makeConfig({ persistenceId: "heal-b", preferredRoomCode: "HEAR3" }),
      makeInstallation({ predecessor: pod, persistenceId: "heal-b" }).installation,
    )).rejects.toThrow("disk full");
    expect(storedPod("heal-a")?.draftSessionJson).toContain('"pick_number":1');
    idbState.setHook = null;

    await pod.submitPick(["card-2"]);

    expect(storedPod("heal-a")?.draftSessionJson).toContain('"pick_number":3');
    await pod.dispose({ preserveSession: true });
  });

  it("installs nothing when the attempt ends while its lobby metadata waits for the engine", async () => {
    const pod = await openPod("meta-a", "META2");
    const engineGate = deferred();
    const held = withDraftEngineOperation(() => engineGate.promise);
    const controller = new AbortController();
    const next = makeInstallation({ predecessor: pod, persistenceId: "meta-b" });
    const enter = vi.spyOn(next.installation, "enter");
    const prepare = vi.spyOn(P2PDraftHost.prototype, "prepareProcedure");
    const metadataReads = wasmMock.draft_lobby_metadata.mock.calls.length;
    const attempt = new DraftPodHostAdapter().initialize(
      makeConfig({ persistenceId: "meta-b", preferredRoomCode: "META3", signal: controller.signal }),
      next.installation,
    );
    const outcome = attempt.then(() => "installed", (error: unknown) => String(error));
    await vi.waitFor(() => expect(prepare).toHaveBeenCalledOnce());
    controller.abort();
    engineGate.resolve();
    await held;

    await expect(outcome).resolves.toContain("aborted");
    // Reach guard: the metadata settled after the attempt had ended.
    expect(wasmMock.draft_lobby_metadata.mock.calls.length).toBe(metadataReads + 1);
    expect(enter).not.toHaveBeenCalled();
    expect(storedPod("meta-b")).toBeUndefined();
    await expect(pod.getHostView()).resolves.toMatchObject({ status: "Lobby" });
    prepare.mockRestore();
    await pod.dispose({ preserveSession: true });
  });

  it("resumes the predecessor when a restore ends while it fetches the card database", async () => {
    const pod = await openPod("fetch-a", "FTCH2");
    await pod.startDraft();
    const priorEngine = wasmState.sessionJson;
    wasmState.procedurePatch = { distribution: { SharedStackPiles: { pile_count: 3 } } };
    wasmState.viewPatch = {
      shared_stack: { active_seat: 1 },
      seats: makeView().seats.map((seat) => (seat.seat_index === 1 ? { ...seat, is_bot: true } : seat)),
    };
    const fetchEntered = deferred();
    const fetchGate = deferred();
    const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async () => {
      fetchEntered.resolve();
      await fetchGate.promise;
      return new Response(new Uint8Array([1]));
    });
    const saved = makeSavedSession({
      persistenceId: "fetch-b", roomCode: "FTCH3", seatTokens: {}, reconnectDeadlines: {},
    });
    idbState.store.set("phase-draft-host:fetch-b", saved);
    const controller = new AbortController();
    const outcome = new DraftPodHostAdapter().initialize(
      makeConfig({
        persistenceId: "fetch-b", preferredRoomCode: "FTCH3", recovery: { session: saved }, signal: controller.signal,
      }),
      makeInstallation({ predecessor: pod, persistenceId: "fetch-b" }).installation,
    ).then(() => "installed", (error: unknown) => String(error));
    await fetchEntered.promise;
    controller.abort();
    fetchGate.resolve();

    await expect(outcome).resolves.toContain("Draft host is closed");
    fetchSpy.mockRestore();
    wasmState.viewPatch = {};
    wasmState.procedurePatch = {};
    expect(wasmState.sessionJson).toBe(priorEngine);
    expect(storedPod("fetch-b")?.draftSessionJson).toBe(saved.draftSessionJson);
    await expect(pod.getHostView()).resolves.toMatchObject({ status: "Drafting" });
    await pod.dispose({ preserveSession: true });
  });

  describe("a host that is set down", () => {
    /** A started pod whose first pick was applied but could not be saved. */
    const openUnsavedPod = async (key: string, roomCode: string) => {
      const pod = await openPod(key, roomCode);
      await pod.startDraft();
      failHostWrites(key);
      await expect(pod.submitPick(["card-1"])).rejects.toThrow("disk full");
      idbState.setHook = null;
      expect(storedPod(key)?.draftSessionJson).toContain('"pick_number":1');
      return pod;
    };
    const reopen = async (key: string, roomCode: string) => {
      const pod = await openPod(key, roomCode);
      await pod.dispose({ preserveSession: true });
    };

    it.each(["is closed", "loses the engine to another draft", "is blocked"] as const)(
      "saves an unsaved pick once more when it %s, then gives up its record",
      async (end) => {
        const key = `last-${end}`;
        const pod = await openUnsavedPod(key, "HASTX");
        if (end === "is blocked") internalHost(pod).blockInstallation();
        else if (end !== "is closed") await takeEngine();

        await pod.dispose({ preserveSession: true });

        expect(storedPod(key)?.draftSessionJson).toContain('"pick_number":2');
        await reopen(key, "HASTX");
      },
    );

    it.each([0, 1, 2])(
      "saves an unsaved pick when it is closed %i microtasks into a replacement's capture",
      async (turns) => {
        const key = `last-capture-${turns}`;
        const pod = await openUnsavedPod(key, "HASTC");
        const capture = P2PDraftHost.prototype.captureInstallation;
        let closed: Promise<void> | undefined;
        const spy = vi.spyOn(P2PDraftHost.prototype, "captureInstallation")
          .mockImplementationOnce(async function (this: P2PDraftHost, lease) {
            const captured = capture.call(this, lease);
            captured.catch(() => {});
            for (let turn = 0; turn < turns; turn++) await Promise.resolve();
            closed = pod.dispose({ preserveSession: true });
            return captured;
          });

        await expect(new DraftPodHostAdapter().initialize(
          makeConfig({ persistenceId: `${key}-next`, preferredRoomCode: "HASTD" }),
          makeInstallation({ predecessor: pod, persistenceId: `${key}-next` }).installation,
        )).rejects.toThrow("Stale draft");
        spy.mockRestore();
        // Reach guard: the capture ran and closed the pod.
        expect(closed).toBeDefined();
        await closed;

        expect(storedPod(key)?.draftSessionJson).toContain('"pick_number":2');
      },
    );

    it("writes an unsaved pick once when it is closed while a replacement's capture saves it", async () => {
      const pod = await openUnsavedPod("last-once", "HASTE");
      const entered = deferred();
      const gate = deferred();
      const writes: string[] = [];
      idbState.setHook = async (key, _value, fallback) => {
        writes.push(key);
        entered.resolve();
        await gate.promise;
        await fallback();
      };
      const replacement = new DraftPodHostAdapter().initialize(
        makeConfig({ persistenceId: "last-once-next", preferredRoomCode: "HASTG" }),
        makeInstallation({ predecessor: pod, persistenceId: "last-once-next" }).installation,
      ).then(() => "installed", (error: unknown) => String(error));
      await entered.promise;
      const closed = pod.dispose({ preserveSession: true });
      gate.resolve();
      await closed;
      idbState.setHook = null;

      await expect(replacement).resolves.toContain("Stale draft");
      expect(storedPod("last-once")?.draftSessionJson).toContain('"pick_number":2');
      expect(writes).toEqual(["phase-draft-host:last-once"]);
    });

    it("leaves its lobby saved when it is closed while a start's save fails", async () => {
      const pod = await openPod("last-start", "HASTH");
      let closed: Promise<void> | undefined;
      idbState.setHook = async (_key, _value, fallback) => {
        if (closed) return fallback();
        closed = pod.dispose({ preserveSession: true });
        throw new Error("disk full");
      };
      await expect(pod.startDraft()).rejects.toThrow("disk full");
      await closed;
      idbState.setHook = null;
      // Reach guard: the start had reached the engine.
      expect(wasmMock.create_multiplayer_draft).toHaveBeenCalledOnce();
      expect(storedPod("last-start")?.draftStarted).toBe(false);
    });

    it("gives up its record when the last save fails too", async () => {
      const pod = await openUnsavedPod("last-fails", "HASTF");
      failHostWrites("last-fails");
      await pod.dispose({ preserveSession: true });
      idbState.setHook = null;
      expect(storedPod("last-fails")?.draftSessionJson).toContain('"pick_number":1');
      await reopen("last-fails", "HASTF");
    });

    it("saves an unsaved pick of a pod that was reopened and outlived a failed replacement", async () => {
      const first = await openPod("last-reopened", "HASTR");
      await first.startDraft();
      await first.dispose({ preserveSession: true });
      const pod = await openPod("last-reopened", "HASTR");
      const refused = makeInstallation({ predecessor: pod, persistenceId: "last-refused", isPublishedCurrent: () => false });
      await expect(new DraftPodHostAdapter().initialize(
        makeConfig({ persistenceId: "last-refused", preferredRoomCode: "HASTS" }), refused.installation,
      )).rejects.toThrow("superseded");
      failHostWrites("last-reopened");
      await expect(pod.submitPick(["card-1"])).rejects.toThrow("disk full");
      idbState.setHook = null;

      await pod.dispose({ preserveSession: true });

      expect(storedPod("last-reopened")?.draftSessionJson).toContain('"pick_number":2');
    });

    it.each(["before the pod is closed", "just before the last save's own write"] as const)(
      "leaves a record another tab takes over %s alone, so the pod can be opened again",
      async (when) => {
        const key = when === "before the pod is closed" ? "last-taken" : "last-raced";
        const pod = await openUnsavedPod(key, "HASTK");
        const saved = storedPod(key)!;
        const taken = { ...saved, generation: saved.generation! + 1, hostDisplayName: "Other tab" };
        const takeOver = vi.fn(() => {
          idbState.transactionHook = null;
          idbState.store.set(`phase-draft-host:${key}`, taken);
        });
        if (when === "before the pod is closed") takeOver();
        else idbState.transactionHook = takeOver;

        await pod.dispose({ preserveSession: true });

        // Reach guard: the other tab's write landed during the close at the latest.
        expect(takeOver).toHaveBeenCalledOnce();
        expect(JSON.stringify(storedPod(key))).toBe(JSON.stringify(taken));
        await reopen(key, "HASTK");
      },
    );

    /** A pod whose end could not delete its record. */
    const failedEnd = async (key: string, roomCode: string) => {
      const pod = await openPod(key, roomCode);
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      await expect(pod.dispose({ preserveSession: false })).rejects.toThrow("delete failed");
      return pod;
    };

    // The pod store sets no host down whose Leave was still open when its page ended.
    it.each(["set down afterwards", "never set down"] as const)(
      "deletes its record later when the end that should have deleted it failed, %s",
      async (then) => {
        const key = then === "never set down" ? "end-alone" : "end-later";
        let refusals = 2;
        idbState.delHook = async (_key, fallback) => {
          if (refusals-- > 0) throw new Error("delete failed");
          await fallback();
        };
        const pod = await failedEnd(key, "HENDA");
        if (then !== "never set down") await pod.dispose({ preserveSession: true });

        await vi.advanceTimersByTimeAsync(1_000);
        expect(storedPod(key)).toBeDefined();
        await vi.advanceTimersByTimeAsync(2_000);

        expect(storedPod(key)).toBeUndefined();
        expect(vi.getTimerCount()).toBe(0);
      },
    );

    it("gives up a record it can never delete once it is set down, so the pod can be opened again", async () => {
      let attempts = 0;
      idbState.delHook = async () => {
        attempts++;
        throw new Error("delete failed");
      };
      const pod = await failedEnd("end-never", "HENDB");
      await pod.dispose({ preserveSession: true });
      await vi.advanceTimersByTimeAsync(120_000);
      expect(vi.getTimerCount()).toBe(0);
      vi.useRealTimers();

      await reopen("end-never", "HENDB");
      expect(attempts).toBe(7);
    });

    it("gives up a record it could not delete after its last try though it is still open, and not before", async () => {
      const pod = await openUnsavedPod("end-open", "HENDE");
      idbState.delHook = async () => {
        throw new Error("delete failed");
      };
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      await expect(pod.dispose({ preserveSession: false })).rejects.toThrow("delete failed");
      await vi.advanceTimersByTimeAsync(60_000);
      expect(vi.getTimerCount()).toBe(1);
      await expect(reopen("end-open", "HENDE")).rejects.toThrow("Stale draft host reservation or installed owner");

      await vi.advanceTimersByTimeAsync(1_000);
      expect(vi.getTimerCount()).toBe(0);
      vi.useRealTimers();

      const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
      expect(storedPod("end-open")).toBeDefined();
      await reopen("end-open", "HENDE");
      await pod.dispose({ preserveSession: true });
      // It wrote nothing more through the owner it gave up.
      expect(warn).not.toHaveBeenCalledWith("[P2PDraftHost] last save failed:", expect.anything());
      warn.mockRestore();
    });

    it("still deletes its record when it is set down during its last try", async () => {
      let refusals = 6;
      idbState.delHook = async (_key, fallback) => {
        if (refusals-- > 0) throw new Error("delete failed");
        await fallback();
      };
      const pod = await failedEnd("end-last", "HENDF");
      await vi.advanceTimersByTimeAsync(31_000);
      expect(refusals).toBe(0);

      // The last try begins, and the page is left before it reaches the record.
      vi.advanceTimersByTime(30_000);
      await pod.dispose({ preserveSession: true });
      await vi.advanceTimersByTimeAsync(0);

      expect(storedPod("end-last")).toBeUndefined();
      expect(vi.getTimerCount()).toBe(0);
    });

    it("does not try again to delete a record another tab has taken over", async () => {
      const key = "phase-draft-host:end-lost";
      idbState.getHook = async (target, fallback) => {
        const stored = await fallback();
        return target === key && stored ? { ...(stored as object), generation: 99 } : stored;
      };
      const pod = await openPod("end-lost", "HENDC");
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      await expect(internalHost(pod).terminateDraft()).rejects.toThrow();
      await internalHost(pod).dispose();
      expect(storedPod("end-lost")).toBeDefined();
      expect(vi.getTimerCount()).toBe(0);
    });

    // PeerJS takes a peer's id away when the peer is destroyed, and a pod's end destroys it.
    it.each(["an upload that was still open", "a first try that failed"] as const)(
      "deletes its server backup under its own peer id after %s",
      async (before) => {
        const key = before === "a first try that failed" ? "backup-retried" : "backup-uploading";
        const upload = deferred();
        const requests: string[] = [];
        const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (url, init) => {
          requests.push(`${init?.method} ${new URL(String(url)).search}`);
          if (init?.method === "POST") await upload.promise;
          return new Response();
        });
        const pod = new DraftPodHostAdapter();
        await pod.initialize(
          makeConfig({ persistenceId: key, preferredRoomCode: "HBACK", backupEndpoint: "https://backup.example" }),
          makeInstallation({ persistenceId: key }).installation,
        );
        const peer = (internalHost(pod) as unknown as { hostPeer: { id: string | null } }).hostPeer;
        const loseId = () => { peer.id = null; };
        roomState.results.get("HBACK")!.peerDestroy.mockImplementation(loseId);
        roomState.destroyHook = loseId;
        await pod.startDraft();
        expect(requests).toEqual(["POST "]);

        if (before === "a first try that failed") {
          upload.resolve();
          idbState.delHook = async () => {
            idbState.delHook = null;
            throw new Error("delete failed");
          };
          vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
          await expect(pod.dispose({ preserveSession: false })).rejects.toThrow("delete failed");
          await pod.dispose({ preserveSession: true });
          await vi.advanceTimersByTimeAsync(1_000);
          vi.useRealTimers();
        } else {
          await pod.dispose({ preserveSession: false });
          upload.resolve();
        }
        // Reach guard: the peer was gone before the delete was due.
        expect(peer.id).toBeNull();

        await vi.waitFor(() => expect(requests).toEqual(["POST ", "DELETE ?host_peer_id=phase2-HBACK"]));
        fetchSpy.mockRestore();
      },
    );

    // PeerJS takes the id away during a signaling outage too, and gives it back on reconnecting.
    it("names its server backup by its room when signaling was down while the pod was built", async () => {
      const signaling = Object.assign(new EventEmitter(), {
        id: null as string | null, destroyed: false, disconnected: false,
        destroy: vi.fn(() => { signaling.id = null; signaling.destroyed = true; signaling.emit("close"); }),
      });
      roomState.transportFactory = {
        create(id: string) {
          signaling.id = id;
          queueMicrotask(() => signaling.emit("open"));
          return signaling;
        },
      };
      const peerIds: unknown[] = [];
      const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async (url, init) => {
        if (String(url).startsWith("https://backup.example")) {
          peerIds.push(init?.method === "POST"
            ? (JSON.parse(String(init.body)) as { host_peer_id: unknown }).host_peer_id
            : new URL(String(url)).searchParams.get("host_peer_id"));
        }
        return new Response();
      });
      const broker = {
        registerHost: async () => {
          signaling.id = null;
          return { gameCode: "LISTED" };
        },
        unregister: async () => {}, updateMetadata: () => {}, close: () => {},
      };
      const pod = new DraftPodHostAdapter();
      await pod.initialize(
        makeConfig({
          persistenceId: "backup-outage", preferredRoomCode: "HBACN", backupEndpoint: "https://backup.example",
          listing: { broker, request: {} } as unknown as DraftPodHostConfig["listing"],
        }),
        makeInstallation({ persistenceId: "backup-outage" }).installation,
      );
      // Reach guard: the host was built without a peer id, which comes back afterwards.
      expect(signaling.id).toBeNull();
      signaling.id = "phase2-HBACN";

      await pod.startDraft();
      await vi.waitFor(() => expect(peerIds).toHaveLength(1));
      await pod.dispose({ preserveSession: false });

      await vi.waitFor(() => expect(peerIds).toEqual(["phase2-HBACN", "phase2-HBACN"]));
      fetchSpy.mockRestore();
    });

    it("loads no card database once it was left during the download", async () => {
      wasmState.procedurePatch = { distribution: { SharedStackPiles: { pile_count: 3 } } };
      const pod = await openPod("cards-left", "HCARD");
      wasmState.viewPatch = {
        shared_stack: { active_seat: 1 },
        seats: makeView().seats.map((seat) => (seat.seat_index === 1 ? { ...seat, is_bot: true } : seat)),
      };
      const entered = deferred();
      const gate = deferred();
      const fetchSpy = vi.spyOn(globalThis, "fetch").mockImplementation(async () => {
        entered.resolve();
        await gate.promise;
        return new Response(new Uint8Array([1]));
      });
      const start = pod.startDraft().then(() => "started", (error: unknown) => String(error));
      await entered.promise;
      await pod.dispose({ preserveSession: true });
      gate.resolve();

      await expect(start).resolves.toContain("Draft host is closed");
      fetchSpy.mockRestore();
      expect(wasmMock.load_card_database).not.toHaveBeenCalled();
    });

    /** A started pod with a guest in seat 1. */
    const openPodWithGuest = async (key: string) => {
      wasmState.viewPatch = {
        launch_capability: "None", commanders_required: 0, addable_cards: [], draft_effects: [],
        required_pick_count: 1, pick_selection_mode: "Direct", distribution: "PickAndPass",
      };
      const pod = await openPod(key, "HACKS");
      const guest = new FakeDraftDataConnection();
      roomState.guestHandlers.get("HACKS")!(guest);
      const received = () => Promise.all(guest.sentRaw.map((raw) => decodeDraftWireMessage(raw)));
      await guest.receiveRaw(await encodeDraftWireMessage({
        type: "draft_join", displayName: "Guest", draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      }));
      await vi.waitFor(async () => expect((await received()).map(({ type }) => type)).toContain("draft_welcome"));
      const welcome = (await received()).find((message) => message.type === "draft_welcome")!;
      await pod.startDraft();
      return { pod, guest, received, welcome };
    };

    it("returns a seat to what is left of its outage when the guest cannot save its reconnect, until the guest's own next try saves it", async () => {
      const key = "guest-unsaved";
      const { pod, guest: joined, welcome } = await openPodWithGuest(key);
      if (welcome.type !== "draft_welcome") throw new Error("expected draft_welcome");
      const events: string[] = [];
      internalHost(pod).onEvent(({ type }) => events.push(type));
      const outage = () => (internalHost(pod) as unknown as {
        disconnectedSeats: Map<number, { deadlineAt: number }>;
      }).disconnectedSeats.get(1);
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout", "Date"] });
      joined.close();
      await vi.waitFor(() => expect(events).toContain("seatDisconnected"));
      const deadlineAt = outage()!.deadlineAt;

      /** The guest's end of a connection the pod's room has just accepted. */
      const dial = () => {
        const [hostEnd, guestEnd] = linkedDraftConnections();
        roomState.guestHandlers.get("HACKS")!(hostEnd);
        queueMicrotask(() => guestEnd.simulateOpen());
        return guestEnd;
      };
      const guest = new P2PDraftGuest(
        { connect: dial } as never, "phase2-HACKS", dial() as never,
        { kind: "reconnect", roomCode: "HACKS", displayName: "Guest", draftToken: welcome.draftToken },
      );
      const told: DraftGuestEvent["type"][] = [];
      guest.onEvent(({ type }) => told.push(type));
      let refusals = 1;
      idbState.setHook = async (target, _value, fallback) => {
        if (target.startsWith("phase-draft-guest:") && refusals-- > 0) throw new Error("disk full");
        await fallback();
      };
      const initialized = guest.initialize();
      await vi.waitFor(() => expect(told).toContain("reconnecting"));
      await vi.waitFor(() => expect(events.filter((type) => type === "seatDisconnected")).toHaveLength(2));

      // The host had sent its acknowledgement and ended the outage before the guest closed.
      expect(events.filter((type) => type === "seatReconnected")).toHaveLength(1);
      expect(told).toEqual(["error", "reconnecting"]);
      expect(outage()?.deadlineAt).toBe(deadlineAt);
      expect(internalHost(pod).isPaused).toBe(true);

      await vi.advanceTimersByTimeAsync(1_000);
      await vi.waitFor(() => expect(told).toContain("reconnected"));
      await initialized;
      expect(refusals).toBe(-1);
      expect(events.filter((type) => type === "seatReconnected")).toHaveLength(2);
      expect(outage()).toBeUndefined();
      guest.dispose();
      await pod.dispose({ preserveSession: true });
    });

    it("acknowledges no deck sent again when another draft takes the engine before it is saved", async () => {
      const key = "unsaved-deck";
      const { pod, guest, received } = await openPodWithGuest(key);
      const saved = structuredClone(storedPod(key));
      const answers = async () => (await received()).map(({ type }) => type)
        .filter((type) => type === "draft_error" || type === "draft_deck_submit_ack");
      const deck = await encodeDraftWireMessage({
        type: "draft_submit_deck", submissionId: "deck-1", mainDeck: ["Opt"], commanders: [],
      });
      // The engine accepts the deck, but its save fails.
      failHostWrites(key);
      await guest.receiveRaw(deck);
      await vi.waitFor(async () => expect(await answers()).toEqual(["draft_error"]));
      expect(wasmMock.submit_deck_for_seat).toHaveBeenCalledOnce();
      idbState.setHook = null;

      // The other draft is queued behind the engine read of the guest's second try.
      const read = wasmMock.get_view_for_seat.getMockImplementation() as () => never;
      let taken: Promise<unknown> | undefined;
      wasmMock.get_view_for_seat.mockImplementationOnce(() => {
        taken = takeEngine();
        return read();
      });
      await guest.receiveRaw(deck);
      await vi.waitFor(async () => expect(await answers()).toHaveLength(2));
      await taken;

      expect(internalHost(pod).installationBlocked).toBe(true);
      expect(storedPod(key)).toEqual(saved);
      expect(await answers()).toEqual(["draft_error", "draft_error"]);
      await pod.dispose({ preserveSession: true });
    });

    it.each(["leaves", "comes back"] as const)(
      "deletes its record later when a guest %s while the pod ends and the delete fails",
      async (guestDoes) => {
        const key = `end-guest-${guestDoes === "leaves" ? "leaves" : "back"}`;
        const { pod, guest, welcome } = await openPodWithGuest(key);
        let sender = guest;
        if (guestDoes === "comes back") {
          guest.close();
          await vi.waitFor(() => expect(wasmMock.set_seat_connected).toHaveBeenCalledWith(1, false));
          await (internalHost(pod) as unknown as { mutationQueue: Promise<void> }).mutationQueue;
          sender = new FakeDraftDataConnection();
          roomState.guestHandlers.get("HACKS")!(sender);
        }
        let refusals = 2;
        idbState.delHook = async (_key, fallback) => {
          if (refusals-- > 0) throw new Error("delete failed");
          await fallback();
        };
        // The host leaves while the engine applies the guest's command.
        const run = wasmMock.set_seat_connected.getMockImplementation() as () => never;
        let ended: Promise<unknown> | undefined;
        wasmMock.set_seat_connected.mockImplementationOnce(() => {
          ended = pod.dispose({ preserveSession: false }).then(() => "ended", (error: Error) => error.message);
          return run();
        });
        const command = await encodeDraftWireMessage(guestDoes === "leaves"
          ? { type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: welcome.draftToken }
          : { type: "draft_reconnect", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: welcome.draftToken });
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
        await sender.receiveRaw(command);
        while (!ended) await new Promise((resolve) => setImmediate(resolve));
        expect(await ended).toBe("delete failed");

        // Each try first tells a guest still seated, which takes real time.
        for (const left of [0, -1]) {
          await vi.advanceTimersByTimeAsync(2_000);
          for (const limit = performance.now() + 2_000; refusals > left && performance.now() < limit;) {
            await new Promise((resolve) => setImmediate(resolve));
          }
        }
        expect(refusals).toBe(-1);
        await new Promise((resolve) => setImmediate(resolve));
        expect(storedPod(key)).toBeUndefined();
      },
    );

    it.each(["pick", "leave"] as const)(
      "acknowledges no guest %s when another draft takes the engine before it is saved",
      async (command) => {
        const key = `unsaved-${command}`;
        const { pod, guest, received, welcome } = await openPodWithGuest(key);
        const saved = structuredClone(storedPod(key));

        // The other draft is queued behind the guest's own engine operation.
        const operation = command === "pick" ? wasmMock.submit_pick_for_seat : wasmMock.set_seat_connected;
        const run = operation.getMockImplementation() as (...args: unknown[]) => never;
        let taken: Promise<unknown> | undefined;
        operation.mockImplementationOnce((...args: unknown[]) => {
          taken = takeEngine();
          return run(...args);
        });
        await guest.receiveRaw(await encodeDraftWireMessage(command === "pick"
          ? { type: "draft_pick", cardInstanceIds: ["card-1"] }
          : { type: "draft_leave", draftProtocolVersion: DRAFT_PROTOCOL_VERSION, draftToken: welcome.draftToken }));
        // Reach guard: the engine applied the command, then went to the other draft.
        await vi.waitFor(() => expect(taken).toBeDefined());
        await taken;
        expect(internalHost(pod).installationBlocked).toBe(true);
        // The command's queue slot covers its acknowledgement too.
        await (internalHost(pod) as unknown as { mutationQueue: Promise<void> }).mutationQueue;

        expect(storedPod(key)).toEqual(saved);
        expect((await received()).map(({ type }) => type))
          .not.toContain(command === "pick" ? "draft_pick_ack" : "draft_leave_ack");
        await pod.dispose({ preserveSession: true });
      },
    );
  });
});
