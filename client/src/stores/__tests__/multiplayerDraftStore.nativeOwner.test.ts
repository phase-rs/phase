import "fake-indexeddb/auto";
import { clear as idbClear, del as idbDel, get as idbGet, set as idbSet } from "idb-keyval";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { autosaveDraftDeck } from "../../services/draftDeckAutosave";

vi.mock("../../services/draftDeckAutosave", { spy: true });
// draft-core's workspace operations cannot load under vitest; contract-faithful
// fakes stand in for them.
vi.mock("../../adapter/draft-adapter", async (importOriginal) => ({
  ...await importOriginal<typeof import("../../adapter/draft-adapter")>(),
  ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
}));

/*
 * A server-hosted draft seat on the real lifecycle store. The native adapter
 * is doubled at the module boundary; every answer it gives is stated on
 * `NativeDouble` below. The P2P guest is the real `DraftPodGuestAdapter` over
 * a doubled `P2PDraftGuest` and room join, and a host is a doubled
 * `DraftPodHostAdapter`. Storage is real on fake-indexeddb; five native
 * storage functions, and the native writes of the recovery-pointer
 * transaction's capability, are wrapped only to log their order and to hold
 * or fail one call.
 */

type NativeCredential = { draftCode: string; playerToken: string; seatIndex: number };
type NativeListener = (event: unknown) => void;
type Settle = { resolve: (value?: unknown) => void; reject: (error: Error) => void };
type NativeScript = (double: NativeDoubleShape, settle: Settle, args: unknown[]) => void;
interface NativeDoubleShape {
  readonly index: number;
  readonly url: string;
  seat: NativeCredential | null;
  disposeCount: number;
  readonly joinCalls: string[];
  readonly reconnectCalls: NativeCredential[];
  readonly ownerPredicates: ((() => boolean) | undefined)[];
  readonly submitDeck: ReturnType<typeof vi.fn>;
  emit: (event: unknown) => void;
}

const native = vi.hoisted(() => {
  const state = {
    instances: [] as NativeDoubleShape[],
    /** One-shot scripts; an empty queue takes the default answer. */
    nextCreate: [] as NativeScript[],
    nextJoin: [] as NativeScript[],
    nextReconnect: [] as NativeScript[],
    /** Every answer and dispose, in order, with the double's index. */
    log: [] as string[],
    /** The view a join answers and the view a reconnect acknowledges; set by the test file. */
    lobbyView: null as unknown,
    draftingView: null as unknown,
  };

  /**
   * The constructor records the URL; `onEvent` adds a listener and returns its
   * removal; `credential` returns the seat it holds; `dispose()` counts a
   * call, rejects any held operation with "Adapter disposed before draft
   * started" and drops its listeners. Default `createDraft`: holds seat 0 of
   * NAT001, emits `waitingForPlayers` and resolves, in one synchronous step.
   * Default `joinDraft(code)`: holds seat 3 of `code` and resolves with a lobby
   * view, emitting nothing. Default `reconnectDraft(credential)`: holds that
   * credential, emits `draftViewUpdated` with a drafting view (pick 7) and
   * resolves.
   */
  class NativeDouble implements NativeDoubleShape {
    readonly index: number;
    seat: NativeCredential | null = null;
    disposeCount = 0;
    readonly joinCalls: string[] = [];
    readonly reconnectCalls: NativeCredential[] = [];
    /** The owner predicate each create, join or reconnect was handed, in call order. */
    readonly ownerPredicates: ((() => boolean) | undefined)[] = [];
    readonly submitDeck = vi.fn();
    private listeners = new Set<NativeListener>();
    private pending = new Set<Settle>();

    constructor(readonly url: string) {
      this.index = state.instances.length;
      state.instances.push(this);
    }

    get credential(): NativeCredential | null {
      return this.seat;
    }

    onEvent(listener: NativeListener): () => void {
      this.listeners.add(listener);
      return () => {
        this.listeners.delete(listener);
      };
    }

    emit(event: unknown): void {
      for (const listener of [...this.listeners]) listener(event);
    }

    private run(kind: string, script: NativeScript, args: unknown[]): Promise<unknown> {
      return new Promise((resolve, reject) => {
        const settle: Settle = {
          resolve: (value) => {
            if (!this.pending.delete(settle)) return;
            state.log.push(`${kind}:resolved:${this.index}`);
            resolve(value);
          },
          reject: (error) => {
            if (!this.pending.delete(settle)) return;
            state.log.push(`${kind}:rejected:${this.index}`);
            reject(error);
          },
        };
        this.pending.add(settle);
        script(this, settle, args);
      });
    }

    createDraft(settings: unknown, isOwnerCurrent?: () => boolean): Promise<unknown> {
      this.ownerPredicates.push(isOwnerCurrent);
      return this.run("create", state.nextCreate.shift() ?? NativeDouble.answerCreate, [settings]);
    }

    joinDraft(code: string, displayName: string, password?: string, isOwnerCurrent?: () => boolean): Promise<unknown> {
      this.joinCalls.push(code);
      this.ownerPredicates.push(isOwnerCurrent);
      return this.run("join", state.nextJoin.shift() ?? NativeDouble.answerJoin, [code, displayName, password]);
    }

    reconnectDraft(credential: NativeCredential, isOwnerCurrent?: () => boolean): Promise<unknown> {
      this.reconnectCalls.push(credential);
      this.ownerPredicates.push(isOwnerCurrent);
      return this.run("reconnect", state.nextReconnect.shift() ?? NativeDouble.answerReconnect, [credential]);
    }

    dispose(): void {
      this.disposeCount += 1;
      state.log.push(`dispose:${this.index}`);
      const error = new Error("Adapter disposed before draft started");
      for (const settle of [...this.pending]) settle.reject(error);
      this.listeners.clear();
    }

    static answerCreate: NativeScript = (double, settle) => {
      double.seat = { draftCode: "NAT001", playerToken: "tok-host", seatIndex: 0 };
      double.emit({ type: "waitingForPlayers" });
      settle.resolve();
    };

    static answerJoin: NativeScript = (double, settle, args) => {
      double.seat = { draftCode: args[0] as string, playerToken: "tok-guest", seatIndex: 3 };
      settle.resolve(state.lobbyView);
    };

    static answerReconnect: NativeScript = (double, settle, args) => {
      double.seat = args[0] as NativeCredential;
      double.emit({ type: "draftViewUpdated", view: state.draftingView });
      settle.resolve();
    };
  }

  return { ...state, state, NativeDouble };
});

vi.mock("../../adapter/server-draft-adapter", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../adapter/server-draft-adapter")>()),
  ServerDraftAdapter: native.NativeDouble,
}));

const storage = vi.hoisted(() => ({
  log: [] as string[],
  /** One-shot gates and failures for the wrapped functions. */
  saveGate: null as Promise<void> | null,
  failSave: false,
  loadGate: null as Promise<void> | null,
  failLoad: false,
  clearGate: null as Promise<void> | null,
  /**
   * One-shot: the next pointer write's record removal waits in IndexedDB until
   * this settles, behind a read-write transaction opened just before it.
   */
  removalGate: null as Promise<void> | null,
  /** The removal promise that gated pointer write returned. */
  heldRemoval: null as Promise<void> | null,
  /** The capability name of the last save that entered. */
  lastSavedId: null as string | null,
}));

import type { ActiveDraftPointerTxn } from "../../services/draftPersistence";

vi.mock("../../services/draftPersistence", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../services/draftPersistence")>();
  /**
   * Takes the one-shot removal gate. Opened first, its transaction keeps
   * itself alive with reads until the gate settles; the removal's read-write
   * transaction runs only after it.
   */
  const holdNextRemoval = (): boolean => {
    const gate = storage.removalGate;
    storage.removalGate = null;
    if (!gate) return false;
    let open = true;
    void gate.then(() => {
      open = false;
    });
    void actual.getDraftStore()("readwrite", (objects) => new Promise<void>((resolve) => {
      const keepAlive = () => {
        if (!open) {
          resolve();
          return;
        }
        objects.get("keep-alive").onsuccess = keepAlive;
      };
      keepAlive();
    }));
    return true;
  };
  /** The pointer writes of `pointer`, logged and held as the exported writers below are. */
  const instrumented = (pointer: ActiveDraftPointerTxn): ActiveDraftPointerTxn => ({
    ...pointer,
    publishNative: (...args) => {
      storage.log.push(`pointerWrite:${args[0].capabilityId}`);
      if (!holdNextRemoval()) return pointer.publishNative(...args);
      storage.heldRemoval = pointer.publishNative(...args);
      return storage.heldRemoval;
    },
    republishNative: (...args) => {
      const held = holdNextRemoval();
      let result: ReturnType<ActiveDraftPointerTxn["republishNative"]>;
      try {
        result = pointer.republishNative(...args);
      } catch (error) {
        storage.log.push("republish:threw");
        throw error;
      }
      storage.log.push(`republish:${result.status}:${args[1].capabilityId}`);
      if (held) storage.heldRemoval = result.settled;
      return result;
    },
  });
  return {
    ...actual,
    withActiveDraftPointer: <T,>(body: (pointer: ActiveDraftPointerTxn) => T) =>
      actual.withActiveDraftPointer((pointer) => body(instrumented(pointer))),
    saveNativeDraftCapability: async (...args: Parameters<typeof actual.saveNativeDraftCapability>) => {
      storage.log.push("privateSave:enter");
      storage.lastSavedId = args[0].capabilityId;
      const gate = storage.saveGate;
      storage.saveGate = null;
      if (gate) await gate;
      if (storage.failSave) {
        storage.failSave = false;
        throw new Error("IndexedDB write failed");
      }
      const pointer = await actual.saveNativeDraftCapability(...args);
      storage.log.push("privateSave:committed");
      return pointer;
    },
    publishActiveNativeDraft: (...args: Parameters<typeof actual.publishActiveNativeDraft>) => {
      storage.log.push(`pointerWrite:${args[0].capabilityId}`);
      if (!holdNextRemoval()) return actual.publishActiveNativeDraft(...args);
      storage.heldRemoval = actual.publishActiveNativeDraft(...args);
      return storage.heldRemoval;
    },
    republishActiveNativeDraft: async (...args: Parameters<typeof actual.republishActiveNativeDraft>) => {
      const held = holdNextRemoval();
      let result: Awaited<ReturnType<typeof actual.republishActiveNativeDraft>>;
      try {
        result = await actual.republishActiveNativeDraft(...args);
      } catch (error) {
        storage.log.push("republish:threw");
        throw error;
      }
      storage.log.push(`republish:${result.status}:${args[1].capabilityId}`);
      if (held) storage.heldRemoval = result.settled;
      return result;
    },
    clearNativeDraftCapability: async (...args: Parameters<typeof actual.clearNativeDraftCapability>) => {
      storage.log.push("clear:enter");
      const gate = storage.clearGate;
      storage.clearGate = null;
      if (gate) await gate;
      await actual.clearNativeDraftCapability(...args);
      storage.log.push("clear:done");
    },
    loadNativeDraftCapability: async (...args: Parameters<typeof actual.loadNativeDraftCapability>) => {
      storage.log.push("load:enter");
      const gate = storage.loadGate;
      storage.loadGate = null;
      if (gate) await gate;
      if (storage.failLoad) {
        storage.failLoad = false;
        return { type: "readFailure", error: new Error("IndexedDB read failed") } as const;
      }
      return actual.loadNativeDraftCapability(...args);
    },
  };
});

// The P2P guest and host doubles of `multiplayerDraftStore.sessionOpen.test.ts`.
type JoinResult = {
  conn: { peer: string };
  peer: { id: string; destroy: () => void };
  closeConn: () => void;
  destroyPeer: () => void;
};
const net = vi.hoisted(() => ({ joinRoom: vi.fn() }));
vi.mock("../../network/connection", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../network/connection")>()),
  joinRoom: net.joinRoom,
}));

type GuestInstance = {
  emit: (event: unknown) => void;
  dispose: ReturnType<typeof vi.fn>;
  leave: ReturnType<typeof vi.fn>;
  submitDeck: ReturnType<typeof vi.fn>;
};
const guests = vi.hoisted(() => ({
  instances: [] as GuestInstance[],
  nextLeave: [] as Array<() => Promise<void>>,
}));
vi.mock("../../adapter/p2p-draft-guest", () => ({
  P2PDraftGuest: vi.fn().mockImplementation(function () {
    let listener: ((event: unknown) => void) | null = null;
    const instance = {
      onEvent: (l: (event: unknown) => void) => {
        listener = l;
        return () => {
          listener = null;
        };
      },
      initialize: vi.fn(async () => {}),
      leave: vi.fn(guests.nextLeave.shift() ?? (async () => {})),
      submitDeck: vi.fn(async () => {}),
      updateWorkspace: vi.fn(async () => {}),
      dispose: vi.fn(),
      get isRecoveryRevoked() {
        return false;
      },
      view: null,
      seat: null,
      token: null,
    };
    guests.instances.push({
      emit: (e) => listener?.(e), dispose: instance.dispose, leave: instance.leave, submitDeck: instance.submitDeck,
    });
    return instance;
  }),
}));

import type { DraftPodHostConfig, DraftPodHostInstallation } from "../../adapter/draftPodHostAdapter";

async function driveHostInstallation(
  config: DraftPodHostConfig,
  installation: DraftPodHostInstallation,
): Promise<void> {
  const release = await installation.enter();
  try {
    if (!installation.isPreparingCurrent()) throw new Error("Draft host installation superseded");
    const prepared = installation.prepare({
      roomCode: config.preferredRoomCode ?? "HOSTD",
      status: "lobby",
      view: null,
      workspaceState: null,
    });
    if (prepared.locator) {
      const { publishDraftHostLocator, restoreDraftHostLocator } = await import("../../services/draftPersistence");
      await publishDraftHostLocator(prepared.locator);
      if (!installation.isPublishedCurrent(prepared.locator)) {
        await restoreDraftHostLocator(prepared.locator);
        throw new Error("Draft host installation publication superseded");
      }
    } else if (!installation.isPublishedCurrent(null)) {
      throw new Error("Draft host installation publication superseded");
    }
    prepared.commit()();
  } finally {
    release();
  }
}

const hosts = vi.hoisted(() => ({
  instances: [] as Array<{ dispose: ReturnType<typeof vi.fn> }>,
  nextInitialize: [] as Array<(config: DraftPodHostConfig, installation: DraftPodHostInstallation) => Promise<void>>,
  nextDispose: [] as Array<() => Promise<void>>,
}));
vi.mock("../../adapter/draftPodHostAdapter", () => ({
  preflightDraftPodHostRecovery: async () => ({ type: "admitted" }),
  UnreadableSavedDraftError: class UnreadableSavedDraftError extends Error {},
  DraftPodHostAdapter: vi.fn().mockImplementation(function () {
    const init = hosts.nextInitialize.shift() ?? driveHostInstallation;
    const instance = {
      onEvent: () => () => {},
      initialize: vi.fn(init),
      dispose: vi.fn(hosts.nextDispose.shift() ?? (async () => {})),
      status: "lobby",
      roomCode: "HOSTD",
    };
    hosts.instances.push({ dispose: instance.dispose });
    return instance;
  }),
}));

import {
  currentDraftOwnerGeneration,
  DRAFT_RECOVERY_CONNECTION_ERROR,
  DRAFT_RECOVERY_SAVE_ERROR,
  DraftDeckNotSubmittedError,
  useMultiplayerDraftStore,
} from "../multiplayerDraftStore";
import { useMultiplayerStore } from "../multiplayerStore";
import { useConnectivityStore } from "../connectivityStore";
import { Draft27IncompatibilityError } from "../../adapter/draft-compatibility";
import {
  getDraftStore,
  publishActiveNativeDraft,
  saveActiveDraftPod,
  saveNativeDraftCapability,
  withActiveDraftPointer,
} from "../../services/draftPersistence";
import type { CreateDraftSettings } from "../../adapter/server-draft-adapter";
import type { DraftPlayerView } from "../../adapter/draft-adapter";
import { EMPTY_DRAFT_POOL_GROUPS } from "../../adapter/draft-adapter";
import { setCrossTabTxnLockWaitForTests } from "../../services/crossTabTransaction";
import { watchPointerStepReads } from "../../test/helpers/pointerStepReads";
import { installFifoWebLocks, installRefusingWebLocks, uninstallWebLocks } from "../../test/helpers/webLocks";

const POINTER_KEY = "phase-active-draft-guest";
const ENDPOINT = "wss://native.example/ws";
const nativeKey = (capabilityId: string) => `phase-native-draft-capability:${capabilityId}`;

function view(fields: Record<string, unknown>): DraftPlayerView {
  return {
    status: "Lobby",
    kind: "Premier",
    launch_capability: "None",
    distribution: "PickAndPass",
    commanders_required: 0,
    deck_submission_open: false,
    current_pack_number: 0,
    pick_number: 0,
    pass_direction: "Left",
    current_pack: null,
    required_pick_count: 1,
    pick_selection_mode: "Direct",
    pool: [],
    draft_effects: [],
    pool_groups: { creatures: [], non_creatures: [], lands: [] },
    seats: [],
    cards_per_pack: 14,
    pick_steps_per_pack: 14,
    pack_count: 3,
    min_deck_size: 40,
    addable_cards: [],
    timer_remaining_ms: null,
    standings: [],
    current_round: 0,
    next_pairing_round: 1,
    tournament_format: "Swiss",
    pod_policy: "Competitive",
    pairings: [],
    match_config: { match_type: "Bo1" },
    ...fields,
  } as unknown as DraftPlayerView;
}
native.state.lobbyView = view({ status: "Lobby" });
native.state.draftingView = view({ status: "Drafting", pick_number: 7 });

const createSettings: CreateDraftSettings = {
  displayName: "Host",
  setCodes: ["TST"],
  kind: "Premier",
  public: true,
  tournamentFormat: "Swiss",
  podPolicy: "Competitive",
  podSize: 8,
};

const hostConfig = {
  poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
  kind: "Premier",
  podSize: 8,
  hostDisplayName: "Host",
  tournamentFormat: "Swiss",
  podPolicy: "Competitive",
} as unknown as Parameters<ReturnType<typeof useMultiplayerDraftStore.getState>["hostDraft"]>[0];

type DraftStore = ReturnType<typeof useMultiplayerDraftStore.getState>;

function recoveryOf(persistenceId: string): Parameters<DraftStore["resumeHostedDraft"]>[0] {
  return {
    config: { ...hostConfig, persistenceId, recovery: { session: { persistenceId } } },
    isCurrent: () => true,
  } as unknown as Parameters<DraftStore["resumeHostedDraft"]>[0];
}

/** Leads the stored host locator to a saved pod, as that pod's last progress write left it a minute ago. */
function storeLocatorOf(persistenceId: string): void {
  saveActiveDraftPod({
    id: persistenceId,
    roomCode: "ABCDE",
    kind: "Premier",
    podSize: 8,
    hostDisplayName: "Host",
    tournamentFormat: "Swiss",
    podPolicy: "Competitive",
    phase: "lobby",
    pickCount: 0,
    updatedAt: Date.now() - 60_000,
  });
}

const store = () => useMultiplayerDraftStore.getState();

/** A promise the test settles. */
function held<T = void>(): { promise: Promise<T>; resolve: (value: T) => void; reject: (error: Error) => void } {
  let resolve!: (value: T) => void;
  let reject!: (error: Error) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

/** Records how `promise` settles, so a test can read "still pending" without awaiting it. */
function track(promise: Promise<unknown>): { state: () => "pending" | "resolved" | "rejected" } {
  let state: "pending" | "resolved" | "rejected" = "pending";
  promise.then(
    () => {
      state = "resolved";
    },
    () => {
      state = "rejected";
    },
  );
  return { state: () => state };
}

/** Lets every pending continuation run. */
async function flush(): Promise<void> {
  for (let turn = 0; turn < 5; turn++) await new Promise((resolve) => setTimeout(resolve, 0));
}

/** The next reconnect waits until the test releases (it resolves as the default does) or fails it. */
function holdNextReconnect(): { entered: () => boolean; release: () => void } {
  let pending: { double: NativeDoubleShape; settle: Settle; args: unknown[] } | null = null;
  native.nextReconnect.push((double, settle, args) => {
    pending = { double, settle, args };
  });
  return {
    entered: () => pending !== null,
    release: () => {
      if (!pending) throw new Error("the held reconnect was never entered");
      const { double, settle, args } = pending;
      native.NativeDouble.answerReconnect(double, settle, args);
    },
  };
}

/** The next host's installation takes its turn and holds it until released; it then fails. */
function holdNextHostInstallation(): { entered: () => boolean; release: () => void } {
  const gate = held();
  let entered = false;
  hosts.nextInitialize.push(async (_config, installation) => {
    const release = await installation.enter();
    try {
      entered = true;
      await gate.promise;
      throw new Error("held installation ended");
    } finally {
      release();
    }
  });
  return { entered: () => entered, release: () => gate.resolve() };
}

/** A committed record and its published pointer, as a committed native join leaves them. */
async function storeNativePair(): Promise<{ capabilityId: string; pointerText: string }> {
  const pointer = await saveNativeDraftCapability({
    capabilityId: "cap-N",
    endpoint: ENDPOINT,
    draftCode: "NAT001",
    playerToken: "tok-guest",
    seatIndex: 3,
    participant: "guest",
  });
  await publishActiveNativeDraft(pointer);
  storage.log.length = 0;
  return { capabilityId: pointer.capabilityId, pointerText: localStorage.getItem(POINTER_KEY)! };
}

/** Moves the stored pair's timestamps `ms` into the past. */
async function ageNativePair(capabilityId: string, ms: number): Promise<void> {
  const record = await storedRecord(capabilityId) as Record<string, unknown>;
  await idbSet(nativeKey(capabilityId), { ...record, timestamp: (record.timestamp as number) - ms }, getDraftStore());
  const pointer = JSON.parse(localStorage.getItem(POINTER_KEY)!) as Record<string, unknown>;
  localStorage.setItem(POINTER_KEY, JSON.stringify({ ...pointer, timestamp: (pointer.timestamp as number) - ms }));
}

function storedRecord(capabilityId: string): Promise<unknown> {
  return idbGet(nativeKey(capabilityId), getDraftStore());
}

function storedPointer(): Record<string, unknown> | null {
  const raw = localStorage.getItem(POINTER_KEY);
  return raw === null ? null : JSON.parse(raw) as Record<string, unknown>;
}

function snapshot() {
  const s = store();
  return {
    role: s.role,
    transport: s.transport,
    phase: s.phase,
    error: s.error,
    guestRecoveryFailure: s.guestRecoveryFailure,
    view: s.view,
  };
}

/** A P2P guest seated through the ordinary join. */
async function joinP2PGuest(): Promise<void> {
  await expect(store().joinDraft({ kind: "new", roomCode: "OWN", displayName: "A" }))
    .resolves.toEqual({ status: "opened" });
  expect(store()).toMatchObject({ role: "guest", transport: "p2p", phase: "lobby" });
}

/** A committed native join, published with its pointer. */
async function joinNative(signal?: AbortSignal): Promise<string> {
  await expect(store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Bo", signal }))
    .resolves.toEqual({ status: "opened" });
  const capabilityId = storedPointer()?.capabilityId as string;
  expect(capabilityId).toEqual(expect.any(String));
  return capabilityId;
}

/** Every double, script, gate and store back to its starting state. */
async function resetHarness(): Promise<void> {
  vi.clearAllMocks();
  localStorage.clear();
  await idbClear(getDraftStore());
  native.state.instances.length = 0;
  native.state.nextCreate.length = 0;
  native.state.nextJoin.length = 0;
  native.state.nextReconnect.length = 0;
  native.state.log.length = 0;
  storage.log.length = 0;
  storage.saveGate = null;
  storage.failSave = false;
  storage.loadGate = null;
  storage.failLoad = false;
  storage.clearGate = null;
  storage.removalGate = null;
  storage.heldRemoval = null;
  storage.lastSavedId = null;
  guests.instances = [];
  guests.nextLeave = [];
  hosts.instances = [];
  hosts.nextInitialize = [];
  hosts.nextDispose = [];
  net.joinRoom.mockImplementation(async (code: string): Promise<JoinResult> => ({
    conn: { peer: `phase2-${code}` },
    peer: { id: `peer-${code}`, destroy: vi.fn() },
    closeConn: vi.fn(),
    destroyPeer: vi.fn(),
  }));
}

/** Ends whatever a test left installed. */
async function endHarness(): Promise<void> {
  useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
  await store().leave(true);
}

describe("the native draft owner", () => {
  beforeEach(resetHarness);
  afterEach(endHarness);

  it("refuses a deck confirmation while the native pod keeps its submission window closed", async () => {
    await expect(store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings }))
      .resolves.toEqual({ status: "opened" });
    const owner = native.instances[0]!;
    const closed = view({
      status: "Deckbuilding", deck_submission_open: false, pool: [], pool_groups: EMPTY_DRAFT_POOL_GROUPS, addable_cards: [],
    });
    owner.emit({ type: "draftViewUpdated", view: closed });
    expect(store()).toMatchObject({ transport: "native", phase: "deckbuilding" });

    const outcome = await store().submitDeck().then(() => "fulfilled" as const, (error: unknown) => error);
    expect(outcome).not.toBe("fulfilled");
    expect(outcome).toBeInstanceOf(DraftDeckNotSubmittedError);
    expect(owner.submitDeck).not.toHaveBeenCalled();

    // Reach guard: once the window opens, the same confirmation reaches the owner once.
    owner.emit({ type: "draftViewUpdated", view: view({ ...closed, deck_submission_open: true }) });
    owner.submitDeck.mockResolvedValueOnce(view({ ...closed, status: "Pairing" }));
    await store().submitDeck();
    expect(owner.submitDeck).toHaveBeenCalledOnce();
  });

  it.each(["host", "guest"] as const)(
    "nativeBuilderSubmitsExactCopiesForBothParticipantRoles: %s",
    async (role) => {
      if (role === "host") {
        await expect(store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings }))
          .resolves.toEqual({ status: "opened" });
      } else {
        await joinNative();
      }
      const pool = (["nonfoil", "foil"] as const).map((finish) => ({
        instance_id: finish, name: "Walking Corpse", set_code: "isd", collector_number: "126",
        printing: {
          set_code: "isd", collector_number: "126",
          ...(finish === "foil" ? { finish: { foil: "standard" }, resolved_finish: { foil: "standard" as const } } : {}),
        },
        colors: ["B"], cmc: 2, type_line: "Creature — Zombie", rarity: "common",
      }));
      const building = view({
        status: "Deckbuilding", deck_submission_open: true, pool, pool_groups: EMPTY_DRAFT_POOL_GROUPS, addable_cards: ["Swamp"],
      });
      const accepted = view({ ...building, status: "Pairing" });
      const owner = native.instances[0]!;
      owner.emit({ type: "draftViewUpdated", view: building });
      expect(store()).toMatchObject({ role, transport: "native", phase: "deckbuilding" });

      const kept = role === "host" ? "foil" : "nonfoil";
      const moved = role === "host" ? "nonfoil" : "foil";
      store().setWorkspacePlacement(kept, { zone: "deck", row: 0, column: 0, order: 0 });
      store().setWorkspacePlacement(moved, { zone: "sideboard", row: 0, column: 0, order: 0 });
      store().addBasicLand("Swamp");
      const reply = held<DraftPlayerView>();
      owner.submitDeck.mockReturnValueOnce(reply.promise);
      const submission = store().submitDeck();
      expect(owner.submitDeck).toHaveBeenCalledExactlyOnceWith(
        ["Walking Corpse", "Swamp"], [], undefined, [kept, null],
      );
      expect(store().submittedDeck).toEqual([]);
      store().setWorkspacePlacement(kept, { zone: "sideboard", row: 0, column: 0, order: 1 });
      expect(store().mainDeck).toEqual([]);
      reply.resolve(accepted);
      await submission;
      expect(store()).toMatchObject({
        view: accepted, phase: "pairing", submittedDeck: ["Walking Corpse", "Swamp"],
        workspaceState: { placements: { [kept]: { zone: "sideboard" } } },
        submittedWorkspaceState: { placements: { [kept]: { zone: "deck" }, [moved]: { zone: "sideboard" } } },
      });

      const selected = store().view?.pool.find((card) => card.instance_id === kept);
      expect(selected).toMatchObject({
        instance_id: kept, printing: { set_code: "isd", collector_number: "126" },
      });
      if (kept === "foil") {
        expect(selected?.printing?.resolved_finish).toEqual({ foil: "standard" });
      } else {
        expect(selected?.printing).not.toHaveProperty("finish");
        expect(selected?.printing).not.toHaveProperty("resolved_finish");
      }

      owner.emit({ type: "draftViewUpdated", view: building });
      store().setWorkspacePlacement(moved, { zone: "deck", row: 0, column: 0, order: 0 });
      const replyAfterUpdate = held<DraftPlayerView>();
      owner.submitDeck.mockReturnValueOnce(replyAfterUpdate.promise);
      const submissionBeforeUpdate = store().submitDeck();
      expect(owner.submitDeck).toHaveBeenNthCalledWith(
        2, ["Walking Corpse", "Swamp"], [], undefined, [moved, null],
      );
      const advanced = view({ ...building, status: "MatchInProgress" });
      owner.emit({ type: "draftViewUpdated", view: advanced });
      const autosavesBeforeAcceptance = vi.mocked(autosaveDraftDeck).mock.calls.length;
      replyAfterUpdate.resolve(accepted);
      await submissionBeforeUpdate;
      const partition = { mainDeck: ["Walking Corpse", "Swamp"], sideboard: ["Walking Corpse"] };
      expect(store()).toMatchObject({
        view: advanced, phase: "matchInProgress",
        submittedPartition: partition,
        submittedWorkspaceState: { placements: { [moved]: { zone: "deck" }, [kept]: { zone: "sideboard" } } },
      });
      expect(autosaveDraftDeck).toHaveBeenCalledTimes(autosavesBeforeAcceptance + 1);
      expect(autosaveDraftDeck).toHaveBeenLastCalledWith({
        view: building, setCode: null, partition, commanders: [], companion: null,
      });

      const betweenRounds = view({
        ...building, status: "RoundComplete", pod_policy: "Casual", current_round: 1,
      });
      owner.emit({ type: "draftViewUpdated", view: betweenRounds });
      store().setWorkspacePlacement(moved, { zone: "sideboard", row: 0, column: 0, order: 1 });
      store().setWorkspacePlacement(kept, { zone: "deck", row: 0, column: 0, order: 0 });
      const roundReply = held<DraftPlayerView>();
      owner.submitDeck.mockReturnValueOnce(roundReply.promise);
      const revision = store().submitDeck();
      expect(owner.submitDeck).toHaveBeenNthCalledWith(
        3, ["Walking Corpse", "Swamp"], [], undefined, [kept, null],
      );
      expect(store().submittedWorkspaceState?.placements[moved]?.zone).toBe("deck");
      const revised = view({ ...betweenRounds, standings: [] });
      roundReply.resolve(revised);
      await revision;
      expect(store()).toMatchObject({
        view: revised, phase: "roundComplete",
        submittedWorkspaceState: { placements: { [kept]: { zone: "deck" }, [moved]: { zone: "sideboard" } } },
      });

      owner.emit({ type: "draftViewUpdated", view: building });
      const retiredReply = held<DraftPlayerView>();
      owner.submitDeck.mockReturnValueOnce(retiredReply.promise);
      const retiredSubmission = store().submitDeck();
      expect(owner.submitDeck).toHaveBeenCalledTimes(4);
      await joinP2PGuest();
      retiredReply.resolve(accepted);
      await retiredSubmission;
      expect(store()).toMatchObject({ transport: "p2p", phase: "lobby", submittedDeck: [] });

      const peer = guests.instances[0]!;
      const p2pBuilding = { ...building, seat_index: 1 };
      peer.emit({ type: "joined", seatIndex: p2pBuilding.seat_index, draftCode: "DRAFT" });
      peer.emit({ type: "viewUpdated", view: p2pBuilding });
      store().setWorkspacePlacement(kept, { zone: "deck", row: 0, column: 0, order: 0 });
      store().setWorkspacePlacement(moved, { zone: "sideboard", row: 0, column: 0, order: 0 });
      await store().submitDeck();
      expect(peer.submitDeck).toHaveBeenCalledExactlyOnceWith(
        ["Walking Corpse"], [], undefined, { copySelection: [kept], printings: undefined },
      );
      expect(store().submittedDeck).toEqual([]);
      peer.emit({
        type: "viewUpdated",
        view: p2pBuilding,
        acceptedDeckOwner: {
          seat: p2pBuilding.seat_index, revision: 1, mainDeck: ["Walking Corpse"],
          commanders: [], companion: null, printings: [], copySelection: [kept], sideboardCopyIds: [moved],
        },
      });
      expect(store()).toMatchObject({
        submittedDeck: ["Walking Corpse"],
        submittedWorkspaceState: { placements: { [kept]: { zone: "deck" }, [moved]: { zone: "sideboard" } } },
      });
    },
  );

  it("ignores an accepted native submission after reset", async () => {
    await joinNative();
    const owner = native.instances[0]!;
    const building = view({
      status: "Deckbuilding", deck_submission_open: true, addable_cards: ["Swamp"],
    });
    owner.emit({ type: "draftViewUpdated", view: building });
    store().addBasicLand("Swamp");
    const reply = held<DraftPlayerView>();
    owner.submitDeck.mockReturnValueOnce(reply.promise);

    const submission = store().submitDeck();
    expect(owner.submitDeck).toHaveBeenCalledExactlyOnceWith(["Swamp"], [], undefined, [null]);
    store().reset();
    expect(owner.disposeCount).toBe(0);
    reply.resolve(view({ ...building, status: "Pairing" }));
    await submission;

    expect(autosaveDraftDeck).not.toHaveBeenCalled();
    expect(store()).toMatchObject({
      phase: "idle",
      submittedDeck: [],
      submittedPartition: null,
      submittedCompanion: null,
      submittedWorkspaceState: null,
    });
  });

  // The adapter fences its pre-attachment preparation with the store's owner:
  // the predicate it is handed is the store's live ownership, so a reset or a
  // successor during preparation means no socket is ever opened.
  it("hands the native adapter the store's live owner predicate for create and join", async () => {
    await expect(store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings }))
      .resolves.toEqual({ status: "opened" });
    const created = native.instances[0]!.ownerPredicates[0];
    expect(created).toBeTypeOf("function");
    expect(created!()).toBe(true);
    await store().leave(true);
    expect(created!()).toBe(false);

    await joinNative();
    const joined = native.instances.at(-1)!.ownerPredicates[0];
    expect(joined!()).toBe(true);
    store().reset();
    expect(joined!()).toBe(false);
  });

  // Merge review F2: a resume's reconnect is handed the same live ownership,
  // so a resume superseded while it waits opens nothing. Omitting the
  // predicate, or handing one that is always current, fails here.
  it.each(["leave", "native join"] as const)(
    "hands a resume's reconnect the store's live owner predicate, which a %s supersedes",
    async (by) => {
      await storeNativePair();
      const reconnect = holdNextReconnect();
      const resuming = store().resumeNativeDraft();
      await vi.waitFor(() => expect(reconnect.entered()).toBe(true));
      const adapter = native.instances[0]!;
      // Reach: the reconnect is the adapter's only attachment.
      expect(adapter.reconnectCalls).toEqual([{ draftCode: "NAT001", playerToken: "tok-guest", seatIndex: 3 }]);
      expect(adapter.ownerPredicates).toHaveLength(1);
      const resumed = adapter.ownerPredicates[0];
      expect(resumed).toBeTypeOf("function");
      expect(resumed!()).toBe(true);

      if (by === "leave") await store().leave();
      else await store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT002", displayName: "Bo" });
      expect(resumed!()).toBe(false);

      reconnect.release();
      await expect(resuming).resolves.toEqual({ status: "superseded" });
      expect(resumed!()).toBe(false);
    },
  );

  it("submits a native Commander deck by name, with no chosen copies", async () => {
    await joinNative();
    const owner = native.instances[0]!;
    const pool = [{
      instance_id: "linden", name: "Linden, the Steadfast Queen", set_code: "eld", collector_number: "20",
      printing: { set_code: "eld", collector_number: "20", finish: { foil: "standard" }, resolved_finish: { foil: "standard" as const } },
      colors: ["W"], cmc: 3, type_line: "Legendary Creature — Human Noble", rarity: "rare",
    }];
    const building = view({
      status: "Deckbuilding", kind: "CommanderDraft", commanders_required: 1, deck_submission_open: true,
      pool, pool_groups: EMPTY_DRAFT_POOL_GROUPS, addable_cards: ["Plains"],
    });
    owner.emit({ type: "draftViewUpdated", view: building });
    // Pool-first: the drafted commander starts in the Pool; the deck holds it once moved.
    store().setWorkspacePlacement("linden", { zone: "deck", row: 0, column: 0, order: 0 });
    store().addBasicLand("Plains");
    const reply = held<DraftPlayerView>();
    owner.submitDeck.mockReturnValueOnce(reply.promise);

    const submission = store().submitDeck(["Linden, the Steadfast Queen"]);
    // The names go out with no copy selection, the foil copy's ID included.
    expect(owner.submitDeck).toHaveBeenCalledExactlyOnceWith(
      ["Linden, the Steadfast Queen", "Plains"], ["Linden, the Steadfast Queen"], undefined, undefined,
    );
    const accepted = view({ ...building, status: "Complete", deck_submission_open: false });
    reply.resolve(accepted);
    await submission;
    expect(store()).toMatchObject({
      view: accepted, submittedDeck: ["Linden, the Steadfast Queen", "Plains"],
    });
  });

  it("a native create commits its capability, then its owner publishes the pointer", async () => {
    const outcome = await store().createNativeDraft({ endpoint: " wss://NATIVE.example/ws ", settings: createSettings });
    storage.log.push(`create:${outcome.status}`);

    // Reach: one adapter, constructed on the canonical endpoint.
    expect(native.instances).toHaveLength(1);
    expect(native.instances[0]!.url).toBe(ENDPOINT);
    const capabilityId = storage.lastSavedId!;
    expect(storage.log).toEqual([
      "privateSave:enter", "privateSave:committed", `pointerWrite:${capabilityId}`, "create:opened",
    ]);
    expect(store()).toMatchObject({ role: "host", transport: "native", phase: "lobby", draftCode: "NAT001", seatIndex: 0 });
    expect(storedPointer()).toMatchObject({ transport: "native", capabilityId, participant: "host" });

    // Hostile: an owner ended while its private write is held.
    await store().leave(true);
    storage.log.length = 0;
    localStorage.clear();
    const write = held();
    storage.saveGate = write.promise;
    const creating = store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings });
    await vi.waitFor(() => expect(storage.log).toContain("privateSave:enter"));
    const endedId = storage.lastSavedId!;
    await store().leave(true);
    write.resolve();
    await expect(creating).resolves.toEqual({ status: "superseded" });
    expect(storage.log.filter((entry) => entry.startsWith("pointerWrite:"))).toEqual([]);
    expect(storedPointer()).toBeNull();
    expect(storage.log).toContain("privateSave:committed");
    await expect(storedRecord(endedId)).resolves.toBeUndefined();
  });

  it("a native join installs its admitted view", async () => {
    const capabilityId = await joinNative();

    // Reach: the join was asked once, with the code.
    expect(native.instances).toHaveLength(1);
    expect(native.instances[0]!.joinCalls).toEqual(["NAT001"]);
    expect(store().view?.status).toBe("Lobby");
    expect(store()).toMatchObject({ role: "guest", transport: "native", phase: "lobby", draftCode: "NAT001", seatIndex: 3 });
    expect(storedPointer()).toMatchObject({ transport: "native", capabilityId, participant: "guest" });

    // Hostile: the join's view is refused, as the real adapter refuses one its join's `Joined` result carries.
    storage.log.length = 0;
    const failure = {
      kind: "incompatible" as const,
      code: "fifo_flow" as const,
      message: "This draft uses FIFO delivery, which this connection cannot accept.",
    };
    native.nextJoin.push((double, settle) => {
      double.emit({ type: "incompatible", failure });
      settle.reject(new Draft27IncompatibilityError(failure));
    });
    const refused = await store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "FIFO01", displayName: "Bo" });
    expect(refused).toMatchObject({ status: "failed", code: "fifo_flow" });
    expect(store().guestRecoveryFailure?.kind).toBe("incompatible");
    expect(store()).toMatchObject({ role: null, transport: null, phase: "idle" });
    expect(storage.log).not.toContain("privateSave:enter");
  });

  it("a P2P resume leaves a native pointer as it is", async () => {
    const { pointerText } = await storeNativePair();
    // Reach: the native pointer is stored before the call.
    expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);

    await expect(store().resumeDraft()).resolves.toBe("absent");
    expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);
  });

  it("a native resume keeps the held guest until the server answers", async () => {
    await joinP2PGuest();
    const { capabilityId } = await storeNativePair();
    await ageNativePair(capabilityId, 60_000);
    const recordBefore = await storedRecord(capabilityId) as { timestamp: number };
    const pointerBefore = storedPointer()!;
    const reconnect = holdNextReconnect();

    const resuming = store().resumeNativeDraft();
    await vi.waitFor(() => expect(reconnect.entered()).toBe(true));
    // Reach: the reconnect carries the stored credential.
    expect(native.instances[0]!.reconnectCalls).toEqual([{ draftCode: "NAT001", playerToken: "tok-guest", seatIndex: 3 }]);
    expect(store()).toMatchObject({ role: "guest", transport: "p2p" });
    expect(guests.instances[0]!.dispose).not.toHaveBeenCalled();

    reconnect.release();
    await expect(resuming).resolves.toEqual({ status: "resumed" });
    expect(store()).toMatchObject({ role: "guest", transport: "native" });
    expect(guests.instances[0]!.dispose).toHaveBeenCalled();
    const pointerAfter = storedPointer()!;
    expect(pointerAfter.capabilityId).toBe(capabilityId);
    expect(pointerAfter.timestamp as number).toBeGreaterThan(pointerBefore.timestamp as number);
    const recordAfter = await storedRecord(capabilityId) as { timestamp: number };
    expect(recordAfter.timestamp).toBeGreaterThan(recordBefore.timestamp);
  });

  it("a native resume shows the view its acknowledgement carried", async () => {
    await storeNativePair();
    // Reach: the resume committed.
    await expect(store().resumeNativeDraft()).resolves.toEqual({ status: "resumed" });
    expect(store().view?.pick_number).toBe(7);
  });

  it.each(["leave(false)", "leave(true)", "the route's end", "a leave(false) overtaken"] as const)(
    "leave(false) clears the native capability; leave(true) and the route's end keep it: %s",
    async (ending) => {
      const route = new AbortController();
      const capabilityId = await joinNative(route.signal);
      // Reach: the record and its pointer are there before the ending.
      await expect(storedRecord(capabilityId)).resolves.toMatchObject({ capabilityId });
      expect(storedPointer()).toMatchObject({ capabilityId });
      const adapter = native.instances[0]!;

      switch (ending) {
        case "leave(false)":
          await store().leave(false);
          break;
        case "leave(true)":
          await store().leave(true);
          break;
        case "the route's end":
          route.abort();
          await flush();
          break;
        case "a leave(false) overtaken": {
          const clear = held();
          storage.clearGate = clear.promise;
          const leaving = store().leave(false);
          const leave = track(leaving);
          try {
            await vi.waitFor(() => expect(storage.log).toContain("clear:enter"));
            await expect(store().joinDraft({ kind: "new", roomCode: "NEWER", displayName: "B" }))
              .resolves.toEqual({ status: "opened" });
            await flush();
            expect(leave.state()).toBe("resolved");
          } finally {
            clear.resolve();
          }
          await leaving;
          await flush();
          expect(adapter.disposeCount).toBe(1);
          expect(store()).toMatchObject({ role: "guest", transport: "p2p" });
          return;
        }
      }

      expect(adapter.disposeCount).toBe(1);
      expect(store().transport).toBeNull();
      if (ending === "leave(false)") {
        await expect(storedRecord(capabilityId)).resolves.toBeUndefined();
        expect(storedPointer()).toBeNull();
      } else {
        await expect(storedRecord(capabilityId)).resolves.toMatchObject({ capabilityId });
        expect(storedPointer()).toMatchObject({ capabilityId });
      }
    },
  );

  it("a resumed native owner ends with its route", async () => {
    const { capabilityId, pointerText } = await storeNativePair();
    const route = new AbortController();
    await expect(store().resumeNativeDraft({ signal: route.signal })).resolves.toEqual({ status: "resumed" });
    // Reach: the resumed owner is installed.
    expect(store().transport).toBe("native");
    const adapter = native.instances[0]!;

    route.abort();
    await flush();
    expect(adapter.disposeCount).toBe(1);
    expect(store()).toMatchObject({ role: null, transport: null, phase: "idle" });
    await expect(storedRecord(capabilityId)).resolves.toMatchObject({ capabilityId });
    expect(storedPointer()?.capabilityId).toBe(capabilityId);
    expect(localStorage.getItem(POINTER_KEY)).not.toBeNull();
    expect(pointerText).not.toBeNull();
  });

  it("no draft state remains on the multiplayer store", () => {
    const state = useMultiplayerStore.getState() as unknown as Record<string, unknown>;
    // Reach: this is the multiplayer store's state.
    expect(state).toHaveProperty("serverInfo");
    for (const key of ["draftAdapter", "draftView", "draftPhase", "joinServerDraft", "createServerDraft"]) {
      expect(state).not.toHaveProperty(key);
    }
  });

  it("refuses a native endpoint the authority rejects", async () => {
    await joinP2PGuest();
    const before = snapshot();

    await expect(store().joinNativeDraft({ endpoint: "wss://u:p@h/", draftCode: "NAT001", displayName: "Bo" }))
      .resolves.toEqual({ status: "failed", error: null });
    expect(native.instances).toHaveLength(0);
    expect(guests.instances[0]!.dispose).not.toHaveBeenCalled();
    expect(snapshot()).toStrictEqual(before);

    // Reach: the same call on an accepted endpoint constructs one.
    await expect(store().joinNativeDraft({ endpoint: "wss://h/", draftCode: "NAT001", displayName: "Bo" }))
      .resolves.toEqual({ status: "opened" });
    expect(native.instances).toHaveLength(1);
  });

  it.each(["incompatible", "disconnected", "error"] as const)(
    "an installed native owner shows a refused view and a lost connection: %s",
    async (kind) => {
      await joinNative();
      // Reach: the native owner is installed and live.
      expect(store()).toMatchObject({ transport: "native", phase: "lobby", error: null });
      const adapter = native.instances[0]!;

      switch (kind) {
        case "incompatible":
          adapter.emit({
            type: "incompatible",
            failure: { kind: "incompatible", code: "review_status", message: "This draft is in Review." },
          });
          expect(store().phase).toBe("error");
          expect(store().guestRecoveryFailure).toMatchObject({ kind: "incompatible", code: "review_status" });
          break;
        case "disconnected":
          adapter.emit({ type: "disconnected" });
          expect(store().phase).toBe("error");
          break;
        case "error":
          adapter.emit({ type: "error", message: "Cannot send message: WebSocket is not open." });
          expect(store().error).toBe("Cannot send message: WebSocket is not open.");
          break;
      }
    },
  );

  it("a native resume with nothing to resume leaves the store as it was", async () => {
    const before = snapshot();

    await expect(store().resumeNativeDraft()).resolves.toEqual({ status: "absent" });

    localStorage.setItem(POINTER_KEY, JSON.stringify({ transport: "native", capabilityId: "cap-M" }));
    // Reach: the malformed pointer is there before its call.
    expect(localStorage.getItem(POINTER_KEY)).not.toBeNull();
    await expect(store().resumeNativeDraft()).resolves.toEqual({ status: "invalid" });
    expect(localStorage.getItem(POINTER_KEY)).toBeNull();

    const { capabilityId } = await storeNativePair();
    await idbDel(nativeKey(capabilityId), getDraftStore());
    // Reach: the orphan pointer is there before its call.
    expect(storedPointer()).toMatchObject({ capabilityId });
    await expect(store().resumeNativeDraft()).resolves.toEqual({ status: "invalid" });
    expect(localStorage.getItem(POINTER_KEY)).toBeNull();

    expect(snapshot()).toStrictEqual(before);
    expect(native.instances).toHaveLength(0);

    // A held, live capability is not rebuilt.
    await joinNative();
    expect(native.instances).toHaveLength(1);
    await expect(store().resumeNativeDraft()).resolves.toEqual({ status: "resumed" });
    expect(native.instances).toHaveLength(1);

    // Sibling: a P2P resume beside a held native joiner builds no guest.
    await expect(store().resumeDraft()).resolves.toBe("resumed");
    expect(guests.instances).toHaveLength(0);
  });

  it("a native resume reconnects a held seat whose connection was lost", async () => {
    const capabilityId = await joinNative();
    const first = native.instances[0]!;
    first.emit({ type: "disconnected" });
    // Reach: the held seat is not live, and the pointer names it.
    expect(store().phase).toBe("error");
    expect(storedPointer()?.capabilityId).toBe(capabilityId);

    await expect(store().resumeNativeDraft()).resolves.toEqual({ status: "resumed" });
    expect(native.instances).toHaveLength(2);
    const second = native.instances[1]!;
    expect(second.url).toBe(ENDPOINT);
    expect(second.reconnectCalls).toEqual([{ draftCode: "NAT001", playerToken: "tok-guest", seatIndex: 3 }]);
    expect(first.disposeCount).toBe(1);
    expect(store()).toMatchObject({ role: "guest", transport: "native" });
    expect(store().view?.pick_number).toBe(7);
  });

  it("a refused native resume leaves the held guest and its state", async () => {
    await joinP2PGuest();
    const { capabilityId, pointerText } = await storeNativePair();
    const recordBefore = await storedRecord(capabilityId);
    const before = snapshot();
    const failure = {
      kind: "incompatible" as const,
      code: "review_status" as const,
      message: "This draft is in Review, which this connection cannot accept.",
    };
    native.nextReconnect.push((double, settle) => {
      double.emit({ type: "incompatible", failure });
      settle.reject(new Draft27IncompatibilityError(failure));
    });

    const outcome = await store().resumeNativeDraft();
    // Reach: the reconnect carried the stored credential.
    expect(native.instances[0]!.reconnectCalls).toEqual([{ draftCode: "NAT001", playerToken: "tok-guest", seatIndex: 3 }]);
    expect(outcome).toMatchObject({ status: "failed", code: "review_status" });
    expect(snapshot()).toStrictEqual(before);
    expect(guests.instances[0]!.dispose).not.toHaveBeenCalled();
    expect(native.instances[0]!.disposeCount).toBe(1);
    expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);
    await expect(storedRecord(capabilityId)).resolves.toEqual(recordBefore);
  });

  it("a native resume whose reconnect fails leaves the held guest and its state", async () => {
    await joinP2PGuest();
    const { capabilityId, pointerText } = await storeNativePair();
    const recordBefore = await storedRecord(capabilityId);
    const before = snapshot();
    native.nextReconnect.push((_double, settle) => {
      settle.reject(new Error("Reconnect was not confirmed in time"));
    });

    const outcome = await store().resumeNativeDraft();
    // Reach: the reconnect carried the stored credential.
    expect(native.instances[0]!.reconnectCalls).toEqual([{ draftCode: "NAT001", playerToken: "tok-guest", seatIndex: 3 }]);
    expect(outcome).toEqual({ status: "failed", error: "Reconnect was not confirmed in time" });
    expect(snapshot()).toStrictEqual(before);
    expect(guests.instances[0]!.dispose).not.toHaveBeenCalled();
    expect(native.instances[0]!.disposeCount).toBe(1);
    expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);
    await expect(storedRecord(capabilityId)).resolves.toEqual(recordBefore);
  });

  it.each(["offline at entry", "offline while reconnecting", "the refresh write failing", "the record read failing"] as const)(
    "a native resume that cannot commit writes nothing: %s",
    async (leg) => {
      await joinP2PGuest();
      const { capabilityId, pointerText } = await storeNativePair();
      const recordBefore = await storedRecord(capabilityId);
      const before = snapshot();
      let outcome: unknown;
      switch (leg) {
        case "offline at entry":
          useConnectivityStore.setState({ forcedOffline: true });
          outcome = await store().resumeNativeDraft();
          expect(outcome).toEqual({ status: "offline" });
          break;
        case "offline while reconnecting": {
          const reconnect = holdNextReconnect();
          const resuming = store().resumeNativeDraft();
          await vi.waitFor(() => expect(reconnect.entered()).toBe(true));
          useConnectivityStore.setState({ forcedOffline: true });
          reconnect.release();
          outcome = await resuming;
          expect(outcome).toEqual({ status: "offline" });
          break;
        }
        case "the refresh write failing":
          storage.failSave = true;
          outcome = await store().resumeNativeDraft();
          expect(outcome).toEqual({ status: "failed", error: DRAFT_RECOVERY_SAVE_ERROR });
          break;
        case "the record read failing":
          storage.failLoad = true;
          outcome = await store().resumeNativeDraft();
          // Reach: the read leg reached the record read.
          expect(storage.log).toContain("load:enter");
          expect(outcome).toEqual({ status: "failed", error: null });
          break;
      }
      if (leg === "offline at entry" || leg === "the record read failing") {
        expect(native.instances).toHaveLength(0);
      } else {
        expect(native.instances).toHaveLength(1);
        expect(native.instances[0]!.disposeCount).toBe(1);
      }
      expect(snapshot()).toStrictEqual(before);
      expect(guests.instances[0]!.dispose).not.toHaveBeenCalled();
      expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);
      await expect(storedRecord(capabilityId)).resolves.toEqual(recordBefore);
    },
  );

  it("a native create that fails on its own leaves no native owner", async () => {
    native.nextCreate.push((_double, settle) => {
      settle.reject(new Error("Draft rejected by server"));
    });
    await expect(store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings }))
      .resolves.toEqual({ status: "failed", error: "Draft rejected by server" });
    // Reach: one adapter was constructed.
    expect(native.instances).toHaveLength(1);
    expect(store()).toMatchObject({ role: null, transport: null, error: "Draft rejected by server" });
    expect(native.instances[0]!.disposeCount).toBe(1);
    expect(storedPointer()).toBeNull();
    expect(storage.log).not.toContain("privateSave:enter");

    // Sibling: its private write failing is its own failure too.
    storage.failSave = true;
    await expect(store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings }))
      .resolves.toEqual({ status: "failed", error: DRAFT_RECOVERY_SAVE_ERROR });
    expect(native.instances).toHaveLength(2);
    expect(store()).toMatchObject({ role: null, transport: null, error: DRAFT_RECOVERY_SAVE_ERROR });
    expect(native.instances[1]!.disposeCount).toBe(1);
    expect(storedPointer()).toBeNull();
    await expect(storedRecord(storage.lastSavedId!)).resolves.toBeUndefined();
  });

  it.each(["create", "join"] as const)("a native %s answered with no seat fails with the connection key", async (kind) => {
    const answerWithoutSeat: NativeScript = (_double, settle) => {
      settle.resolve(kind === "join" ? native.state.lobbyView : undefined);
    };
    let opening: Promise<unknown>;
    if (kind === "create") {
      native.nextCreate.push(answerWithoutSeat);
      opening = store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings });
    } else {
      native.nextJoin.push(answerWithoutSeat);
      opening = store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Bo" });
    }

    await expect(opening).resolves.toEqual({ status: "failed", error: DRAFT_RECOVERY_CONNECTION_ERROR });
    // Reach: the server answered, and only then was the adapter ended.
    expect(native.log).toEqual([`${kind}:resolved:0`, "dispose:0"]);
    expect(store()).toMatchObject({ role: null, transport: null, error: DRAFT_RECOVERY_CONNECTION_ERROR });
    expect(storage.log).not.toContain("privateSave:enter");
    expect(storedPointer()).toBeNull();
  });

  it.each(["create", "join", "create while offline"] as const)(
    "an already-cancelled native %s changes nothing",
    async (call) => {
      await joinP2PGuest();
      const open = (signal?: AbortSignal) => call === "join"
        ? store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Bo", signal })
        : store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings, signal });
      if (call === "create while offline") useConnectivityStore.setState({ forcedOffline: true });
      const before = snapshot();
      const generation = currentDraftOwnerGeneration();
      const cancelled = new AbortController();
      cancelled.abort();

      await expect(open(cancelled.signal)).resolves.toEqual({ status: "superseded" });
      expect(native.instances).toHaveLength(0);
      expect(guests.instances[0]!.dispose).not.toHaveBeenCalled();
      expect(snapshot()).toStrictEqual(before);
      expect(currentDraftOwnerGeneration()).toBe(generation);

      // Reach: online, the same call with no signal builds its adapter and retires the guest.
      useConnectivityStore.setState({ forcedOffline: false });
      await expect(open()).resolves.toEqual({ status: "opened" });
      expect(native.instances).toHaveLength(1);
      expect(guests.instances[0]!.dispose).toHaveBeenCalled();
    },
  );

  it.each([
    ["create", "record write"],
    ["join", "record write"],
    ["create", "server's answer"],
    ["join", "server's answer"],
  ] as const)("a reset during a native %s's %s ends it", async (kind, during) => {
    let entered = () => storage.log.includes("privateSave:enter");
    let release: () => void;
    if (during === "record write") {
      const write = held();
      storage.saveGate = write.promise;
      release = () => write.resolve();
    } else {
      let pending: { double: NativeDoubleShape; settle: Settle; args: unknown[] } | null = null;
      const hold: NativeScript = (double, settle, args) => {
        pending = { double, settle, args };
      };
      if (kind === "create") native.nextCreate.push(hold);
      else native.nextJoin.push(hold);
      entered = () => pending !== null;
      release = () => {
        const { double, settle, args } = pending!;
        if (kind === "create") native.NativeDouble.answerCreate(double, settle, args);
        else native.NativeDouble.answerJoin(double, settle, args);
      };
    }
    const opening = kind === "create"
      ? store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings })
      : store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Bo" });
    // Reach: the open installed its native owner and waits where this leg holds it.
    await vi.waitFor(() => expect(entered()).toBe(true));
    expect(store().transport).toBe("native");

    store().reset();
    release();
    await expect(opening).resolves.toEqual({ status: "superseded" });
    expect(storage.log.filter((entry) => entry.startsWith("pointerWrite:"))).toEqual([]);
    expect(storedPointer()).toBeNull();
    if (during === "record write") {
      await expect(storedRecord(storage.lastSavedId!)).resolves.toBeUndefined();
    } else {
      expect(storage.log).not.toContain("privateSave:enter");
    }
    expect(native.instances).toHaveLength(1);
    expect(native.instances[0]!.disposeCount).toBe(1);
    expect(store()).toMatchObject({ role: null, transport: null, phase: "idle", view: null });
  });

  it("a native resume superseded during its refresh write reports no failure when that write fails", async () => {
    await storeNativePair();
    const write = held();
    storage.saveGate = write.promise;
    const resuming = store().resumeNativeDraft();
    // Reach: the refresh write was entered after the reconnect.
    await vi.waitFor(() => expect(storage.log).toContain("privateSave:enter"));
    expect(native.log).toEqual(["reconnect:resolved:0"]);

    await expect(store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT002", displayName: "Bo" }))
      .resolves.toEqual({ status: "opened" });
    const joined = snapshot();
    storage.failSave = true;
    write.resolve();

    await expect(resuming).resolves.toEqual({ status: "superseded" });
    expect(snapshot()).toStrictEqual(joined);
    expect(native.instances).toHaveLength(2);
    expect(native.instances[0]!.disposeCount).toBe(1);
    expect(native.instances[1]!.disposeCount).toBe(0);
  });

  it("a native resume whose refresh write fails while offline reports offline", async () => {
    const { pointerText } = await storeNativePair();
    const write = held();
    storage.saveGate = write.promise;
    const resuming = store().resumeNativeDraft();
    // Reach: the refresh write was entered.
    await vi.waitFor(() => expect(storage.log).toContain("privateSave:enter"));

    useConnectivityStore.setState({ forcedOffline: true });
    storage.failSave = true;
    write.resolve();

    await expect(resuming).resolves.toEqual({ status: "offline" });
    expect(native.instances).toHaveLength(1);
    expect(native.instances[0]!.disposeCount).toBe(1);
    expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);
  });

  describe("a native start that waits out a host installation", () => {
    const OFFLINE_ERROR = "offline.startUnavailable";
    const legs = [
      ["create", "cancelled"],
      ["create", "offline"],
      ["join", "cancelled"],
      ["join", "offline"],
    ] as const;

    function startNative(start: "create" | "join", signal: AbortSignal) {
      return start === "create"
        ? store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings, signal })
        : store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Bo", signal });
    }

    function endWait(how: "cancelled" | "offline", controller: AbortController): void {
      if (how === "cancelled") controller.abort();
      else useConnectivityStore.setState({ forcedOffline: true });
    }

    it.each(legs)(
      "a native %s %s while it waits for a held host installation leaves no host presentation behind",
      async (start, how) => {
        const installation = holdNextHostInstallation();
        const hosting = store().hostDraft({ ...hostConfig, persistenceId: "A-POD" });
        await vi.waitFor(() => expect(installation.entered()).toBe(true));
        // Reach: the held installation's host is the published session and no owner is installed.
        expect(store()).toMatchObject({ role: "host", transport: "p2p", phase: "connecting" });

        const controller = new AbortController();
        const starting = startNative(start, controller.signal);
        const opening = track(starting);
        await flush();
        // Reach: the start took the session over and waits for the installation's turn.
        expect(opening.state()).toBe("pending");
        endWait(how, controller);
        installation.release();

        await expect(hosting).resolves.toEqual({ status: "superseded" });
        await expect(starting).resolves.toEqual(
          how === "cancelled" ? { status: "superseded" } : { status: "failed", error: OFFLINE_ERROR },
        );
        expect(store()).toMatchObject({
          role: null,
          transport: null,
          phase: "idle",
          error: how === "cancelled" ? null : OFFLINE_ERROR,
        });
        expect(native.instances).toHaveLength(0);
      },
    );

    it.each(legs)(
      "a native %s %s while it waits for a recovery's installation leaves the installed predecessor's session",
      async (start, how) => {
        await expect(store().hostDraft({ ...hostConfig, persistenceId: "A-POD" })).resolves.toEqual({ status: "opened" });
        const installation = holdNextHostInstallation();
        const recovering = store().resumeHostedDraft(recoveryOf("C-POD"));
        await vi.waitFor(() => expect(installation.entered()).toBe(true));

        const controller = new AbortController();
        const starting = startNative(start, controller.signal);
        const opening = track(starting);
        await flush();
        expect(opening.state()).toBe("pending");
        endWait(how, controller);
        installation.release();

        await expect(recovering).resolves.toBe("superseded");
        await expect(starting).resolves.toEqual(
          how === "cancelled" ? { status: "superseded" } : { status: "failed", error: OFFLINE_ERROR },
        );
        // The predecessor was never detached, so the session on screen is still its own.
        expect(store()).toMatchObject({ role: "host", transport: "p2p", phase: "lobby", hostPersistenceId: "A-POD" });
        expect(store().error).toBe(how === "cancelled" ? null : OFFLINE_ERROR);
        expect(hosts.instances[0]!.dispose).not.toHaveBeenCalled();
        expect(native.instances).toHaveLength(0);
      },
    );

    const starts = ["create", "join"] as const;

    it.each(starts)("a waiting native %s that a newer route supersedes publishes nothing when its wait ends", async (start) => {
      const installation = holdNextHostInstallation();
      const hosting = store().hostDraft({ ...hostConfig, persistenceId: "A-POD" });
      await vi.waitFor(() => expect(installation.entered()).toBe(true));
      const waiting = startNative(start, new AbortController().signal);
      const state = track(waiting);
      await flush();
      // Reach: the native start waits for the held installation before the newer route starts.
      expect(state.state()).toBe("pending");
      const newer = store().joinDraft({ kind: "new", roomCode: "CJOIN", displayName: "C" });
      await flush();

      const sessions: Array<{ role: string | null; phase: string }> = [];
      const unsubscribe = useMultiplayerDraftStore.subscribe(({ role, phase }) => {
        sessions.push({ role, phase });
      });
      try {
        installation.release();
        await expect(hosting).resolves.toEqual({ status: "superseded" });
        await expect(waiting).resolves.toEqual({ status: "superseded" });
        await expect(newer).resolves.toEqual({ status: "opened" });
      } finally {
        unsubscribe();
      }
      // Reach: the newer route's own publications were recorded.
      expect(sessions).toContainEqual({ role: "guest", phase: "connecting" });
      expect(sessions.filter(({ role }) => role === null)).toEqual([]);
      expect(store()).toMatchObject({ role: "guest", phase: "lobby" });
      expect(native.instances).toHaveLength(0);
    });

    it.each(starts)("a waiting native %s that a reset ended publishes nothing when its wait ends", async (start) => {
      const installation = holdNextHostInstallation();
      const hosting = store().hostDraft({ ...hostConfig, persistenceId: "A-POD" });
      await vi.waitFor(() => expect(installation.entered()).toBe(true));
      const waiting = startNative(start, new AbortController().signal);
      const state = track(waiting);
      await flush();
      expect(state.state()).toBe("pending");

      store().reset();
      expect(store()).toMatchObject({ role: null, phase: "idle" });
      const sessions: unknown[] = [];
      const unsubscribe = useMultiplayerDraftStore.subscribe((published) => {
        sessions.push(published);
      });
      try {
        installation.release();
        await expect(hosting).resolves.toEqual({ status: "superseded" });
        await expect(waiting).resolves.toEqual({ status: "superseded" });
      } finally {
        unsubscribe();
      }
      expect(sessions).toEqual([]);
      expect(native.instances).toHaveLength(0);
    });

    it.each(starts)("a waiting native %s that a recovery's start ends while it waits leaves no host presentation", async (start) => {
      const installation = holdNextHostInstallation();
      const hosting = store().hostDraft({ ...hostConfig, persistenceId: "A-POD" });
      await vi.waitFor(() => expect(installation.entered()).toBe(true));
      const waiting = startNative(start, new AbortController().signal);
      const state = track(waiting);
      await flush();
      expect(state.state()).toBe("pending");
      // The recovery begins to act, which ends the waiting start without moving the epoch;
      // it fails in its own installation, so it publishes nothing itself.
      hosts.nextInitialize.push(async () => {
        throw new Error("recovery installation failed");
      });
      const recovering = store().resumeHostedDraft(recoveryOf("C-POD"));
      await flush();
      installation.release();

      await expect(hosting).resolves.toEqual({ status: "superseded" });
      await expect(recovering).resolves.toBe("initializationFailure");
      await expect(waiting).resolves.toEqual({ status: "superseded" });
      expect(store()).toMatchObject({ role: null, transport: null, phase: "idle" });
      expect(native.instances).toHaveLength(0);
    });
  });

  it.each([
    "the saved record read",
    "the server's reconnect",
    "the refresh write",
    "the wait for a host installation",
  ] as const)("a reset during a native resume at %s ends it with no owner, no pointer and its adapter disposed", async (during) => {
    await joinP2PGuest();
    const { capabilityId, pointerText } = await storeNativePair();
    let release: () => void;
    let entered: () => boolean;
    let hosting: Promise<unknown> | null = null;
    switch (during) {
      case "the saved record read": {
        const gate = held();
        storage.loadGate = gate.promise;
        release = () => gate.resolve();
        entered = () => storage.log.includes("load:enter");
        break;
      }
      case "the server's reconnect": {
        const hold = holdNextReconnect();
        release = hold.release;
        entered = hold.entered;
        break;
      }
      case "the refresh write": {
        const gate = held();
        storage.saveGate = gate.promise;
        release = () => gate.resolve();
        entered = () => storage.log.includes("privateSave:enter");
        break;
      }
      case "the wait for a host installation": {
        const installation = holdNextHostInstallation();
        hosting = store().hostDraft({ ...hostConfig, persistenceId: "H-POD" });
        await vi.waitFor(() => expect(installation.entered()).toBe(true));
        release = installation.release;
        entered = () => storage.log.includes("privateSave:committed");
        break;
      }
      default:
        throw new Error(`unhandled leg ${String(during)}`);
    }
    try {
      const resuming = store().resumeNativeDraft();
      // Reach: the resume is parked where this leg holds it.
      await vi.waitFor(() => expect(entered()).toBe(true));
      await flush();
      expect(storage.log.filter((entry) => entry.startsWith("republish:"))).toEqual([]);

      store().reset();
      release();

      await expect(resuming).resolves.toEqual({ status: "superseded" });
      await hosting;
      expect(store()).toMatchObject({ role: null, transport: null, phase: "idle" });
      expect(storage.log.filter((entry) => entry.startsWith("republish:"))).toEqual([]);
      expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);
      await expect(storedRecord(capabilityId)).resolves.toMatchObject({ capabilityId });
      if (during === "the saved record read") {
        // The reset ended it before it built an adapter.
        expect(native.instances).toHaveLength(0);
      } else {
        expect(native.instances).toHaveLength(1);
        expect(native.instances[0]!.disposeCount).toBe(1);
      }
    } finally {
      release();
    }
  });

  it("a native resume registered during a host start's installation resumes after that host commits", async () => {
    await storeNativePair();
    const gate = held();
    hosts.nextInitialize.push(async (config, installation) => {
      await gate.promise;
      await driveHostInstallation(config, installation);
    });
    const hosting = store().hostDraft({ ...hostConfig, persistenceId: "H-POD" });
    await flush();
    const read = held();
    storage.loadGate = read.promise;
    const resuming = store().resumeNativeDraft();
    // Reach: the resume is reading its saved record, before it acts.
    await vi.waitFor(() => expect(storage.log).toContain("load:enter"));
    gate.resolve();
    await expect(hosting).resolves.toEqual({ status: "opened" });
    // Reach: the host start has committed before the resume is released.
    expect(store()).toMatchObject({ role: "host", phase: "lobby" });
    read.resolve();

    await expect(resuming).resolves.toEqual({ status: "resumed" });
    expect(store()).toMatchObject({ role: "guest", transport: "native" });
  });

  describe("a waiting leave", () => {
    let unhandled: unknown[];
    const onUnhandled = (reason: unknown) => {
      unhandled.push(reason);
    };
    beforeEach(() => {
      unhandled = [];
      process.on("unhandledRejection", onUnhandled);
    });
    afterEach(() => {
      process.off("unhandledRejection", onUnhandled);
    });

    it.each(["join", "resume"] as const)("a native %s overtakes a guest leave waiting for its host", async (start) => {
      const answer = held();
      guests.nextLeave.push(() => answer.promise);
      await joinP2PGuest();
      if (start === "resume") await storeNativePair();
      const leaving = store().leave(false);
      const leave = track(leaving);
      // Reach: the guest leave reached its host's acknowledgement.
      await vi.waitFor(() => expect(guests.instances[0]!.leave).toHaveBeenCalledTimes(1));

      if (start === "join") {
        await expect(store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Bo" }))
          .resolves.toEqual({ status: "opened" });
      } else {
        await expect(store().resumeNativeDraft()).resolves.toEqual({ status: "resumed" });
      }
      // Reach: one native adapter was constructed.
      expect(native.instances).toHaveLength(1);
      await flush();
      expect(leave.state()).toBe("resolved");

      answer.reject(new Error("Draft host did not acknowledge leave"));
      await flush();
      expect(leave.state()).toBe("resolved");
      expect(unhandled).toEqual([]);
      expect(store().transport).toBe("native");
    });
  });

  it.each([
    ["create", "recovery"],
    ["join", "recovery"],
    ["create", "leave"],
    ["join", "leave"],
    ["join", "signal"],
  ] as const)("a native %s waiting for its predecessor's teardown is superseded by a %s", async (start, by) => {
    const teardownA = held();
    const teardown = track(teardownA.promise);
    hosts.nextDispose.push(() => teardownA.promise);
    await expect(store().hostDraft({ ...hostConfig, persistenceId: "A-POD" })).resolves.toEqual({ status: "opened" });
    const route = new AbortController();
    const starting = start === "create"
      ? store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings, signal: route.signal })
      : store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Bo", signal: route.signal });
    // Reach: the start retired A and waits for its teardown.
    await vi.waitFor(() => expect(hosts.instances[0]!.dispose).toHaveBeenCalledTimes(1));

    let recovering: Promise<unknown> | null = null;
    const restoreC = held();
    try {
      switch (by) {
        case "recovery": {
          let initializing = false;
          hosts.nextInitialize.push(async (config, installation) => {
            initializing = true;
            await restoreC.promise;
            await driveHostInstallation(config, installation);
          });
          storeLocatorOf("C-POD");
          recovering = store().resumeHostedDraft(recoveryOf("C-POD"));
          // Reach: C's provisional host began initializing before A's release.
          await vi.waitFor(() => expect(hosts.instances).toHaveLength(2));
          await vi.waitFor(() => expect(initializing).toBe(true));
          break;
        }
        case "leave":
          await store().leave();
          break;
        case "signal":
          route.abort();
          await flush();
          // Reach: A's teardown is still pending when the signal aborts.
          expect(teardown.state()).toBe("pending");
          break;
      }

      teardownA.resolve();
      await expect(starting).resolves.toEqual({ status: "superseded" });
      expect(native.instances).toHaveLength(0);
      expect(store()).toMatchObject({ role: null, transport: null });
    } finally {
      teardownA.resolve();
      restoreC.resolve();
    }
    if (recovering) {
      await expect(recovering).resolves.toBe("resumed");
      expect(store()).toMatchObject({ role: "host", transport: "p2p", hostPersistenceId: "C-POD" });
    }
  });

  it.each(["create", "join"] as const)(
    "a reset while a native %s waits for its predecessor's teardown ends it before it installs anything",
    async (start) => {
      const teardownA = held();
      const teardown = track(teardownA.promise);
      hosts.nextDispose.push(() => teardownA.promise);
      await expect(store().hostDraft({ ...hostConfig, persistenceId: "A-POD" })).resolves.toEqual({ status: "opened" });
      const starting = start === "create"
        ? store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings })
        : store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Bo" });
      const opening = track(starting);
      try {
        // Reach: the start retired A and waits for its teardown.
        await vi.waitFor(() => expect(hosts.instances[0]!.dispose).toHaveBeenCalledTimes(1));

        store().reset();
        await flush();
        // Reach: the reset landed while the start still waits for A's teardown.
        expect(teardown.state()).toBe("pending");
        expect(opening.state()).toBe("pending");
      } finally {
        teardownA.resolve();
      }

      await expect(starting).resolves.toEqual({ status: "superseded" });
      expect(native.instances).toHaveLength(0);
      expect(storage.log).not.toContain("privateSave:enter");
      expect(storage.log.filter((entry) => entry.startsWith("pointerWrite:"))).toEqual([]);
      expect(storedPointer()).toBeNull();
      expect(store()).toMatchObject({ role: null, transport: null, phase: "idle", view: null });
    },
  );

  it.each(["leave", "native join", "signal"] as const)("a superseded native resume ends its adapter at once: %s", async (by) => {
    const { capabilityId, pointerText } = await storeNativePair();
    const recordBefore = await storedRecord(capabilityId);
    const before = snapshot();
    const reconnect = holdNextReconnect();
    const route = new AbortController();
    const resuming = store().resumeNativeDraft({ signal: route.signal });
    await vi.waitFor(() => expect(reconnect.entered()).toBe(true));
    // Reach: the resume constructed its adapter.
    expect(native.instances).toHaveLength(1);
    const adapter = native.instances[0]!;

    switch (by) {
      case "leave":
        await store().leave();
        break;
      case "native join":
        await store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT002", displayName: "Bo" });
        break;
      case "signal":
        route.abort();
        break;
    }
    expect(adapter.disposeCount).toBe(1);

    reconnect.release();
    await expect(resuming).resolves.toEqual({ status: "superseded" });
    expect(adapter.disposeCount).toBe(1);
    if (by === "signal") {
      expect(snapshot()).toStrictEqual(before);
      expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);
      await expect(storedRecord(capabilityId)).resolves.toEqual(recordBefore);
    }
  });

  it.each([
    "entry",
    "its record read",
    "its record read, by leave",
    "its reconnect's resolution",
    "its refresh write",
  ] as const)("a native resume that ends at %s builds and installs nothing", async (end) => {
    const route = new AbortController();
    if (end === "entry") {
      localStorage.setItem(POINTER_KEY, JSON.stringify({ transport: "native", capabilityId: "cap-M" }));
      const pointerText = localStorage.getItem(POINTER_KEY);
      // Reach: the malformed pointer is there before the call.
      expect(pointerText).not.toBeNull();
      route.abort();
      await expect(store().resumeNativeDraft({ signal: route.signal })).resolves.toEqual({ status: "superseded" });
      expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);
      expect(native.instances).toHaveLength(0);
      return;
    }

    const { capabilityId, pointerText } = await storeNativePair();
    switch (end) {
      case "its record read":
      case "its record read, by leave": {
        const read = held();
        storage.loadGate = read.promise;
        const resuming = store().resumeNativeDraft({ signal: route.signal });
        // Reach: the record read was entered.
        await vi.waitFor(() => expect(storage.log).toContain("load:enter"));
        if (end === "its record read") route.abort();
        else await store().leave();
        read.resolve();
        await expect(resuming).resolves.toEqual({ status: "superseded" });
        expect(native.instances).toHaveLength(0);
        return;
      }
      case "its reconnect's resolution": {
        await ageNativePair(capabilityId, 60_000);
        const recordBefore = await storedRecord(capabilityId) as { timestamp: number };
        const agedPointer = localStorage.getItem(POINTER_KEY);
        const reconnect = holdNextReconnect();
        const resuming = store().resumeNativeDraft({ signal: route.signal });
        await vi.waitFor(() => expect(reconnect.entered()).toBe(true));
        // The held reconnect resolves, and in the same synchronous turn, before
        // the resume's continuation runs, the signal aborts.
        reconnect.release();
        route.abort();
        await expect(resuming).resolves.toEqual({ status: "superseded" });
        // Reach: one reconnect, resolved before the adapter's one dispose.
        expect(native.instances[0]!.reconnectCalls).toHaveLength(1);
        expect(native.log).toEqual(["reconnect:resolved:0", "dispose:0"]);
        expect(storage.log).not.toContain("privateSave:enter");
        await expect(storedRecord(capabilityId)).resolves.toMatchObject({ timestamp: recordBefore.timestamp });
        expect(localStorage.getItem(POINTER_KEY)).toBe(agedPointer);
        expect(store().transport).toBeNull();
        return;
      }
      case "its refresh write": {
        const write = held();
        storage.saveGate = write.promise;
        const resuming = store().resumeNativeDraft({ signal: route.signal });
        await vi.waitFor(() => expect(storage.log).toContain("privateSave:enter"));
        // Reach: the refresh write was entered after the reconnect.
        expect(native.log).toEqual(["reconnect:resolved:0"]);
        route.abort();
        write.resolve();
        await expect(resuming).resolves.toEqual({ status: "superseded" });
        expect(store()).toMatchObject({ role: null, transport: null });
        expect(native.instances[0]!.disposeCount).toBe(1);
        expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);
        return;
      }
    }
  });

  it.each(["another seat's pointer", "no pointer", "the same seat's newer pointer"] as const)(
    "a native resume leaves another writer's pointer as it is: %s",
    async (leg) => {
      await joinP2PGuest();
      const { capabilityId, pointerText } = await storeNativePair();
      const before = snapshot();
      const write = held();
      storage.saveGate = write.promise;
      const resuming = store().resumeNativeDraft();
      // Reach: the refresh write was entered after the reconnect.
      await vi.waitFor(() => expect(storage.log).toContain("privateSave:enter"));
      expect(native.log).toEqual(["reconnect:resolved:0"]);

      // Another tab's publication: its record, its pointer, and the removal of
      // the record the pointer it replaced named.
      const otherRecord = {
        capabilityId: "cap-B",
        endpoint: ENDPOINT,
        draftCode: "NAT002",
        playerToken: "tok-B",
        seatIndex: 1,
        participant: "guest",
        timestamp: Date.now(),
      };
      let otherText: string | null;
      switch (leg) {
        case "another seat's pointer":
          await idbSet(nativeKey("cap-B"), otherRecord, getDraftStore());
          otherText = JSON.stringify({
            transport: "native",
            capabilityId: "cap-B",
            endpoint: ENDPOINT,
            draftCode: "NAT002",
            seatIndex: 1,
            participant: "guest",
            timestamp: Date.now(),
          });
          localStorage.setItem(POINTER_KEY, otherText);
          await idbDel(nativeKey(capabilityId), getDraftStore());
          break;
        case "no pointer":
          otherText = null;
          localStorage.removeItem(POINTER_KEY);
          await idbDel(nativeKey(capabilityId), getDraftStore());
          break;
        case "the same seat's newer pointer": {
          const pointer = JSON.parse(pointerText) as Record<string, unknown>;
          otherText = JSON.stringify({ ...pointer, timestamp: (pointer.timestamp as number) + 1_000 });
          localStorage.setItem(POINTER_KEY, otherText);
          break;
        }
      }
      write.resolve();

      await expect(resuming).resolves.toEqual({ status: "superseded" });
      expect(localStorage.getItem(POINTER_KEY)).toBe(otherText);
      if (leg === "another seat's pointer") {
        await expect(storedRecord("cap-B")).resolves.toEqual(otherRecord);
      }
      if (leg === "the same seat's newer pointer") {
        await expect(storedRecord(capabilityId)).resolves.toMatchObject({ capabilityId });
      } else {
        await expect(storedRecord(capabilityId)).resolves.toBeUndefined();
      }
      expect(native.instances).toHaveLength(1);
      expect(native.instances[0]!.disposeCount).toBe(1);
      expect(snapshot()).toStrictEqual(before);
      // Reach: the publication compared the stored text and refused.
      expect(storage.log).toContain(`republish:superseded:${capabilityId}`);

      // The guest is still the installed owner: a leave reaches it, and only an
      // installed owner is within a leave's reach.
      expect(guests.instances[0]!.dispose).toHaveBeenCalledTimes(0);
      await store().leave(true);
      expect(guests.instances[0]!.dispose).toHaveBeenCalledTimes(1);
    },
  );

  it.each(["beside a P2P guest", "beside a native seat that lost its connection"] as const)(
    "a native resume whose pointer write fails ends as failed and retires nothing: %s",
    async (leg) => {
      let predecessorDisposals: () => number;
      if (leg === "beside a P2P guest") {
        await joinP2PGuest();
        await storeNativePair();
        predecessorDisposals = () => guests.instances[0]!.dispose.mock.calls.length;
      } else {
        await joinNative();
        native.instances[0]!.emit({ type: "disconnected" });
        // Reach: the held seat is not live.
        expect(store().phase).toBe("error");
        predecessorDisposals = () => native.instances[0]!.disposeCount;
      }
      const pointerText = localStorage.getItem(POINTER_KEY);
      const before = snapshot();
      native.state.log.length = 0;
      storage.log.length = 0;
      const setItem = localStorage.setItem.bind(localStorage);
      const pointerWrites: string[] = [];
      const spy = vi.spyOn(localStorage, "setItem").mockImplementation((key: string, value: string) => {
        if (key === POINTER_KEY) {
          pointerWrites.push(native.state.log.join(","));
          throw new DOMException("Quota exceeded", "QuotaExceededError");
        }
        setItem(key, value);
      });
      let outcome: Promise<unknown>;
      try {
        outcome = store().resumeNativeDraft();
        await expect(outcome).resolves.toEqual({ status: "failed", error: DRAFT_RECOVERY_SAVE_ERROR });
      } finally {
        spy.mockRestore();
      }
      const resumeAdapter = native.instances.at(-1)!;
      // Reach: the write was refused once, after the reconnect resolved.
      expect(pointerWrites).toEqual([`reconnect:resolved:${resumeAdapter.index}`]);
      expect(storage.log).toContain("republish:threw");
      expect(predecessorDisposals()).toBe(0);
      expect(resumeAdapter.disposeCount).toBe(1);
      expect(snapshot()).toStrictEqual(before);
      expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);

      // The predecessor is still the installed owner: a leave reaches it.
      await store().leave(true);
      expect(predecessorDisposals()).toBe(1);
    },
  );

  it("a native resume starts its predecessor's teardown before it installs", async () => {
    await joinP2PGuest();
    await storeNativePair();
    const failure = new Error("subscriber failed");
    let thrown = 0;
    const unsubscribe = useMultiplayerDraftStore.subscribe((state, previous) => {
      if (state.transport === "native" && previous.transport !== "native" && thrown === 0) {
        thrown += 1;
        throw failure;
      }
    });
    try {
      await expect(store().resumeNativeDraft()).rejects.toBe(failure);
    } finally {
      unsubscribe();
    }
    // Reach: the install published its native session, and the subscriber threw there.
    expect(thrown).toBe(1);
    await flush();
    expect(guests.instances[0]!.dispose).toHaveBeenCalledTimes(1);
  });

  it.each(["create", "join"] as const)("a native %s whose pointer write fails reports the save error", async (kind) => {
    const setItem = localStorage.setItem.bind(localStorage);
    const spy = vi.spyOn(localStorage, "setItem").mockImplementation((key: string, value: string) => {
      if (key === POINTER_KEY) throw new DOMException("Quota exceeded", "QuotaExceededError");
      setItem(key, value);
    });
    let outcome: unknown;
    try {
      outcome = kind === "create"
        ? await store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings })
        : await store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Bo" });
    } finally {
      spy.mockRestore();
    }
    expect(outcome).toEqual({ status: "failed", error: DRAFT_RECOVERY_SAVE_ERROR });
    // Reach: the record committed and the publication was reached.
    const capabilityId = storage.lastSavedId!;
    expect(storage.log).toEqual(expect.arrayContaining(["privateSave:committed", `pointerWrite:${capabilityId}`]));
    expect(store()).toMatchObject({ role: null, transport: null, error: DRAFT_RECOVERY_SAVE_ERROR });
    expect(native.instances).toHaveLength(1);
    expect(native.instances[0]!.disposeCount).toBe(1);
    await expect(storedRecord(capabilityId)).resolves.toBeUndefined();
    expect(storedPointer()).toBeNull();
  });

  it("a reset while a native resume's handoff settles reports superseded", async () => {
    await joinP2PGuest();
    const { capabilityId } = await storeNativePair();
    const removal = held();
    storage.removalGate = removal.promise;
    try {
      const resuming = store().resumeNativeDraft();
      await vi.waitFor(() => expect(storage.heldRemoval).not.toBeNull());
      await flush();
      // Reach: the handoff ran, and the removal its publication returned is still pending.
      expect(store().transport).toBe("native");
      expect(storedPointer()?.capabilityId).toBe(capabilityId);

      store().reset();
      removal.resolve();
      await expect(resuming).resolves.toEqual({ status: "superseded" });
      expect(store()).toMatchObject({ role: null, transport: null, phase: "idle" });
      expect(storage.log).toContain(`republish:published:${capabilityId}`);
    } finally {
      removal.resolve();
    }
  });
});

describe("a native seat's private record once no pointer leads to it", () => {
  beforeEach(resetHarness);
  afterEach(endHarness);

  /** Another seat's live record, named by no pointer, that no clear here may touch. */
  async function storeBystanderRecord(): Promise<unknown> {
    await saveNativeDraftCapability({
      capabilityId: "cap-other",
      endpoint: ENDPOINT,
      draftCode: "NAT002",
      playerToken: "tok-other",
      seatIndex: 1,
      participant: "guest",
    });
    return storedRecord("cap-other");
  }

  it.each(["a lapsed pointer with a mismatched record", "a mismatched record", "a malformed record"] as const)(
    "a resume that clears an unusable pointer removes the record it named: %s",
    async (leg) => {
      const { capabilityId, pointerText } = await storeNativePair();
      const bystander = await storeBystanderRecord();
      const record = await storedRecord(capabilityId) as Record<string, unknown>;
      switch (leg) {
        case "a lapsed pointer with a mismatched record": {
          const pointer = JSON.parse(pointerText) as Record<string, unknown>;
          localStorage.setItem(POINTER_KEY, JSON.stringify({ ...pointer, timestamp: Date.now() - 5 * 60 * 60 * 1000 }));
          await idbSet(nativeKey(capabilityId), { ...record, draftCode: "NAT999" }, getDraftStore());
          break;
        }
        case "a mismatched record": {
          await idbSet(nativeKey(capabilityId), { ...record, draftCode: "NAT999" }, getDraftStore());
          break;
        }
        case "a malformed record": {
          await idbSet(nativeKey(capabilityId), { ...record, playerToken: "" }, getDraftStore());
          break;
        }
      }
      // Reach: the pointer still names the record, which is stored, before the resume.
      expect(storedPointer()).toMatchObject({ transport: "native", capabilityId });
      await expect(storedRecord(capabilityId)).resolves.toMatchObject({ capabilityId });

      await expect(store().resumeNativeDraft()).resolves.toEqual({ status: "invalid" });
      // Reach: every leg reads the record its pointer names.
      expect(storage.log.includes("load:enter")).toBe(true);
      expect(storedPointer()).toBeNull();
      await expect(storedRecord(capabilityId)).resolves.toBeUndefined();
      await expect(storedRecord("cap-other")).resolves.toEqual(bystander);
      expect(native.instances).toHaveLength(0);
    },
  );

  it("a lapsed pointer resumes through its valid record", async () => {
    const { capabilityId } = await storeNativePair();
    await ageNativePair(capabilityId, 25 * 60 * 60 * 1000);
    const agedAt = storedPointer()!.timestamp as number;
    // Reach: the pointer read is lapsed, past the guest window.
    expect(Date.now() - agedAt).toBeGreaterThan(4 * 60 * 60 * 1000);

    await expect(store().resumeNativeDraft()).resolves.toEqual({ status: "resumed" });
    expect(native.instances[0]!.reconnectCalls).toEqual([{ draftCode: "NAT001", playerToken: "tok-guest", seatIndex: 3 }]);
    const pointer = storedPointer()!;
    const record = await storedRecord(capabilityId) as Record<string, unknown>;
    expect(pointer).toMatchObject({ capabilityId });
    expect(pointer.timestamp as number).toBeGreaterThan(agedAt);
    expect(record.timestamp as number).toBeGreaterThan(agedAt);
  });

  it("a lapsed pointer whose resume fails keeps its pair", async () => {
    const { capabilityId } = await storeNativePair();
    await ageNativePair(capabilityId, 25 * 60 * 60 * 1000);
    const pointerText = localStorage.getItem(POINTER_KEY);
    const recordBefore = await storedRecord(capabilityId);
    native.nextReconnect.push((_double, settle) => {
      settle.reject(new Error("Draft not found: NAT001"));
    });

    await expect(store().resumeNativeDraft()).resolves.toEqual({ status: "failed", error: "Draft not found: NAT001" });
    // Reach: the lapsed pointer reached the reconnect.
    expect(native.instances[0]!.reconnectCalls).toHaveLength(1);
    expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);
    await expect(storedRecord(capabilityId)).resolves.toEqual(recordBefore);
  });

  it("a native successor's pointer removes the record its predecessor's pointer named", async () => {
    const predecessor = await joinNative();
    // Reach: the predecessor's record and pointer are stored before the successor starts.
    await expect(storedRecord(predecessor)).resolves.toMatchObject({ capabilityId: predecessor, playerToken: "tok-guest" });
    expect(storedPointer()).toMatchObject({ capabilityId: predecessor });
    const bystander = await storeBystanderRecord();

    await expect(store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings }))
      .resolves.toEqual({ status: "opened" });
    const successor = storedPointer()?.capabilityId as string;
    expect(successor).toEqual(expect.any(String));
    expect(successor).not.toBe(predecessor);
    expect(native.instances[0]!.disposeCount).toBe(1);
    await expect(storedRecord(predecessor)).resolves.toBeUndefined();
    // Sibling: the live record the current pointer names stays, as does a record no clear here names.
    await expect(storedRecord(successor)).resolves.toMatchObject({ capabilityId: successor, playerToken: "tok-host" });
    await expect(storedRecord("cap-other")).resolves.toEqual(bystander);
  });

  it.each(["overtaken by a successor", "not overtaken"] as const)(
    "a native create settles \"opened\" only while its owner is installed once that removal settles: %s",
    async (leg) => {
      const predecessor = await joinNative();
      const removalGate = held();
      storage.removalGate = removalGate.promise;
      try {
        const creating = store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings });
        const created = track(creating);
        await vi.waitFor(() => expect(storage.heldRemoval).not.toBeNull());
        const removal = track(storage.heldRemoval!);
        const capabilityId = storage.lastSavedId!;
        await flush();
        // Reach: the create's pointer is written, and the removal of the record the
        // replaced pointer named is still pending, so the create has not settled.
        expect(storedPointer()).toMatchObject({ transport: "native", capabilityId, participant: "host" });
        expect(removal.state()).toBe("pending");
        expect(created.state()).toBe("pending");

        if (leg === "overtaken by a successor") {
          const succeeding = store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings });
          // Reach: the successor's first step retired the create's owner while that removal was pending.
          expect(native.instances[1]!.disposeCount).toBe(1);
          expect(removal.state()).toBe("pending");
          removalGate.resolve();
          await expect(creating).resolves.toEqual({ status: "superseded" });
          await expect(succeeding).resolves.toEqual({ status: "opened" });
          expect(native.instances).toHaveLength(3);
          const successor = storedPointer()?.capabilityId as string;
          expect(successor).not.toBe(capabilityId);
          await expect(storedRecord(successor)).resolves.toMatchObject({ capabilityId: successor });
        } else {
          removalGate.resolve();
          await expect(creating).resolves.toEqual({ status: "opened" });
          expect(native.instances).toHaveLength(2);
          expect(native.instances[1]!.disposeCount).toBe(0);
          expect(storedPointer()).toMatchObject({ capabilityId });
        }
        expect(removal.state()).toBe("resolved");
        expect(store()).toMatchObject({ role: "host", transport: "native", phase: "lobby" });
        await expect(storedRecord(predecessor)).resolves.toBeUndefined();
      } finally {
        removalGate.resolve();
      }
    },
  );

  it("a P2P guest's committed pointer removes the native record the pointer it replaced named", async () => {
    const predecessor = await joinNative();
    await joinP2PGuest();
    // Reach: the native owner is retired, and its pointer and record stay until the guest publishes.
    expect(native.instances[0]!.disposeCount).toBe(1);
    expect(storedPointer()).toMatchObject({ transport: "native", capabilityId: predecessor });
    await expect(storedRecord(predecessor)).resolves.toMatchObject({ capabilityId: predecessor });

    await withActiveDraftPointer((recovery) => guests.instances[0]!.emit({
      type: "recoveryCommitted",
      pointer: { roomCode: "ABCDE", displayName: "A", hostPeerId: "phase2-OWN", capabilityId: "cap-guest" },
      recovery,
    }));
    await flush();
    expect(storedPointer()).toMatchObject({ hostPeerId: "phase2-OWN", capabilityId: "cap-guest" });
    expect(storedPointer()).not.toHaveProperty("transport");
    await expect(storedRecord(predecessor)).resolves.toBeUndefined();
  });

  it("a resume that republishes its own capability keeps that record", async () => {
    const capabilityId = await joinNative();
    native.instances[0]!.emit({ type: "disconnected" });
    const before = await storedRecord(capabilityId) as { timestamp: number };
    // Reach: the pointer this resume replaces names the record it keeps.
    expect(storedPointer()?.capabilityId).toBe(capabilityId);

    await expect(store().resumeNativeDraft()).resolves.toEqual({ status: "resumed" });
    expect(native.instances).toHaveLength(2);
    expect(native.instances[0]!.disposeCount).toBe(1);
    expect(storedPointer()?.capabilityId).toBe(capabilityId);
    const after = await storedRecord(capabilityId) as { capabilityId: string; timestamp: number };
    expect(after.capabilityId).toBe(capabilityId);
    expect(after.timestamp).toBeGreaterThanOrEqual(before.timestamp);
  });
});

describe("the draft owner generation", () => {
  beforeEach(resetHarness);
  afterEach(endHarness);

  it.each(["host start", "join", "native create", "native join"] as const)(
    "a %s moves it once as it retires the seated guest, and once more as it installs",
    async (start) => {
      await joinP2PGuest();
      const before = currentDraftOwnerGeneration();

      const starting = start === "host start"
        ? store().hostDraft({ ...hostConfig, persistenceId: "B-POD" })
        : start === "join"
          ? store().joinDraft({ kind: "new", roomCode: "NEXT", displayName: "A" })
          : start === "native create"
            ? store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings })
            : store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Bo" });
      // The retirement moves it before the start's first await.
      expect(currentDraftOwnerGeneration()).toBe(before + 1);

      await expect(starting).resolves.toEqual({ status: "opened" });
      expect(currentDraftOwnerGeneration()).toBe(before + 2);
    },
  );

  it("a native recovery moves it only at its handoff, which retires and installs", async () => {
    await joinP2PGuest();
    await storeNativePair();
    const reconnect = holdNextReconnect();
    const before = currentDraftOwnerGeneration();

    const resuming = store().resumeNativeDraft();
    await vi.waitFor(() => expect(reconnect.entered()).toBe(true));
    // Reach: the provisional recovery is reconnecting, with the guest still installed.
    expect(store()).toMatchObject({ role: "guest", transport: "p2p" });
    expect(currentDraftOwnerGeneration()).toBe(before);

    reconnect.release();
    await expect(resuming).resolves.toEqual({ status: "resumed" });
    expect(currentDraftOwnerGeneration()).toBe(before + 2);
  });

  it("a leave moves it as it begins, and a reset moves it again", async () => {
    await joinP2PGuest();
    const before = currentDraftOwnerGeneration();

    const leaving = store().leave(false);
    expect(currentDraftOwnerGeneration()).toBe(before + 1);
    await leaving;
    // Reach: the leave ended the guest.
    expect(store().role).toBeNull();
    expect(currentDraftOwnerGeneration()).toBe(before + 1);

    store().reset();
    expect(currentDraftOwnerGeneration()).toBe(before + 2);
  });

  it("an owner's own start failure, a view and its route's end leave it as it was", async () => {
    native.nextJoin.push((_double, settle) => {
      settle.reject(new Error("Draft is full"));
    });
    const failing = store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Bo" });
    // Reach: the failing join's double was constructed.
    expect(native.instances).toHaveLength(1);
    const afterStart = currentDraftOwnerGeneration();
    await expect(failing).resolves.toEqual({ status: "failed", error: "Draft is full" });
    expect(store().error).toBe("Draft is full");
    expect(currentDraftOwnerGeneration()).toBe(afterStart);

    const route = new AbortController();
    await joinNative(route.signal);
    const seated = currentDraftOwnerGeneration();
    native.instances[1]!.emit({ type: "draftViewUpdated", view: native.state.draftingView });
    // Reach: the view was applied.
    expect(store().view).toBe(native.state.draftingView);
    expect(currentDraftOwnerGeneration()).toBe(seated);

    route.abort();
    // Reach: the route's end ended the owner.
    expect(store().role).toBeNull();
    expect(currentDraftOwnerGeneration()).toBe(seated);
  });
});

describe("a native owner under the cross-tab recovery-pointer transaction", () => {
  beforeEach(resetHarness);
  afterEach(endHarness);

  const POINTER_LOCK = "phase-active-draft-pointer";
  type PersistenceModule = typeof import("../../services/draftPersistence");

  /**
   * Another same-origin tab: its own module graph of the persistence
   * authority, sharing only localStorage, IndexedDB and the lock manager.
   */
  async function otherTab(): Promise<PersistenceModule> {
    vi.resetModules();
    const tab = await vi.importActual<PersistenceModule>("../../services/draftPersistence");
    // Reach: a distinct graph, not this one.
    expect(tab.publishActiveNativeDraft).not.toBe(publishActiveNativeDraft);
    expect(tab.getDraftStore).not.toBe(getDraftStore);
    return tab;
  }

  /** A predecessor of the given role, and how many times it has been disposed. */
  async function seatPredecessor(
    role: "beside a P2P guest" | "beside a native seat that lost its connection",
  ): Promise<() => number> {
    if (role === "beside a P2P guest") {
      await joinP2PGuest();
      await storeNativePair();
      return () => guests.instances[0]!.dispose.mock.calls.length;
    }
    await joinNative();
    native.instances[0]!.emit({ type: "disconnected" });
    // Reach: the held seat is not live.
    expect(store().phase).toBe("error");
    return () => native.instances[0]!.disposeCount;
  }

  /** Holds the pointer lock as another tab's step would, until released. */
  function holdPointerLock(): { held: Promise<void>; release: () => void } {
    const gate = held();
    const holding = navigator.locks.request(POINTER_LOCK, { mode: "exclusive" }, () => gate.promise);
    return { held: holding, release: () => gate.resolve() };
  }

  async function pendingPointerRequests(): Promise<number> {
    const { pending } = await navigator.locks.query();
    return (pending ?? []).filter((request) => request.name === POINTER_LOCK).length;
  }

  it.each(["beside a P2P guest", "beside a native seat that lost its connection"] as const)(
    "a native resume's comparison and write are one step against another context's publication: %s",
    async (leg) => {
      installFifoWebLocks();
      let trigger: { restore: () => void } | null = null;
      try {
        const predecessorDisposals = await seatPredecessor(leg);
        const ownId = storedPointer()?.capabilityId as string;
        const tab = await otherTab();
        const pointerB = await tab.saveNativeDraftCapability({
          capabilityId: "cap-B",
          endpoint: ENDPOINT,
          draftCode: "NAT002",
          playerToken: "tok-B",
          seatIndex: 1,
          participant: "guest",
        });
        const recordB = await storedRecord("cap-B");
        storage.log.length = 0;

        // Another tab publishes at the resume's comparison read: the first read
        // of the pointer its step's body makes, once its private record has
        // committed and its write-ahead has landed.
        let publishedB: Promise<void> | null = null;
        let fired = 0;
        trigger = watchPointerStepReads({
          nth: 1,
          after: () => storage.log.includes("privateSave:committed"),
          onRead: () => {
            fired += 1;
            publishedB = tab.publishActiveNativeDraft(pointerB);
          },
        });
        const outcome = await store().resumeNativeDraft();
        await publishedB;
        trigger.restore();
        trigger = null;

        expect(outcome).toEqual({ status: "resumed" });
        expect(storedPointer()).toMatchObject({ transport: "native", capabilityId: "cap-B" });
        await expect(storedRecord("cap-B")).resolves.toEqual(recordB);
        // Reach: the trigger fired once, the resume compared and published its
        // own pointer, and its handoff retired the predecessor and installed it.
        expect(fired).toBe(1);
        expect(storage.log).toContain(`republish:published:${ownId}`);
        expect(store()).toMatchObject({ role: "guest", transport: "native" });
        expect(predecessorDisposals()).toBe(1);
      } finally {
        trigger?.restore();
        uninstallWebLocks();
      }
    },
  );

  it.each(["beside a P2P guest", "beside a native seat that lost its connection"] as const)(
    "a native resume's comparison and write are one step against another context's guest seat publication: %s",
    async (leg) => {
      installFifoWebLocks();
      let trigger: { restore: () => void } | null = null;
      try {
        const predecessorDisposals = await seatPredecessor(leg);
        const ownId = storedPointer()?.capabilityId as string;
        const tab = await otherTab();
        const hostB = "phase2-FGHJK";
        await tab.saveDraftGuestSession(hostB, {
          draftToken: "token-G",
          seatIndex: 3,
          draftCode: "draft-G",
          roomCode: "FGHJK",
          displayName: "Bob",
          capabilityId: "cap-G",
        });
        storage.log.length = 0;

        // Another tab's guest seat publishes at the resume's comparison read: the
        // first read of the pointer its step's body makes, once its private
        // record has committed and its write-ahead has landed.
        let publishedB: Promise<void> | null = null;
        let fired = 0;
        trigger = watchPointerStepReads({
          nth: 1,
          after: () => storage.log.includes("privateSave:committed"),
          onRead: () => {
            fired += 1;
            publishedB = tab.saveActiveDraftGuest({
              roomCode: "FGHJK",
              displayName: "Bob",
              hostPeerId: hostB,
              capabilityId: "cap-G",
            });
          },
        });
        const outcome = await store().resumeNativeDraft();
        await publishedB;
        trigger.restore();
        trigger = null;

        expect(outcome).toEqual({ status: "resumed" });
        expect(storedPointer()).toMatchObject({ roomCode: "FGHJK", hostPeerId: hostB, capabilityId: "cap-G" });
        expect(storedPointer()).not.toHaveProperty("transport");
        await expect(tab.loadDraftGuestSession(hostB)).resolves.toMatchObject({
          draftToken: "token-G",
          capabilityId: "cap-G",
        });
        // Reach: the trigger fired once, the resume compared and published its
        // own pointer, and its handoff retired the predecessor and installed it.
        expect(fired).toBe(1);
        expect(storage.log).toContain(`republish:published:${ownId}`);
        expect(store()).toMatchObject({ role: "guest", transport: "native" });
        expect(predecessorDisposals()).toBe(1);
      } finally {
        trigger?.restore();
        uninstallWebLocks();
      }
    },
  );

  it.each([
    ["refused", "beside a P2P guest"],
    ["refused", "beside a native seat that lost its connection"],
    ["timed out", "beside a P2P guest"],
  ] as const)(
    "a native resume whose pointer transaction is %s ends as failed and retires nothing: %s",
    async (refusal, leg) => {
      const predecessorDisposals = await seatPredecessor(leg);
      const pointerText = localStorage.getItem(POINTER_KEY);
      const before = snapshot();
      native.state.log.length = 0;
      storage.log.length = 0;
      let holder: { held: Promise<void>; release: () => void } | null = null;
      if (refusal === "refused") {
        installRefusingWebLocks(new DOMException("denied", "SecurityError"));
      } else {
        installFifoWebLocks();
        setCrossTabTxnLockWaitForTests(50);
        holder = holdPointerLock();
      }
      try {
        const outcome = await store().resumeNativeDraft();
        expect(outcome).toEqual({ status: "failed", error: DRAFT_RECOVERY_SAVE_ERROR });
        const resumeAdapter = native.instances.at(-1)!;
        // Reach: the reconnect resolved and the refreshed record committed.
        expect(native.state.log).toContain(`reconnect:resolved:${resumeAdapter.index}`);
        expect(storage.log).toContain("privateSave:committed");
        expect(storage.log.filter((entry) => entry.startsWith("republish:"))).toEqual([]);
        expect(predecessorDisposals()).toBe(0);
        expect(resumeAdapter.disposeCount).toBe(1);
        expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);
        expect(snapshot()).toStrictEqual(before);

        holder?.release();
        await holder?.held;
        // The predecessor is still the installed owner: a leave reaches it.
        await store().leave(true);
        expect(predecessorDisposals()).toBe(1);
      } finally {
        holder?.release();
        uninstallWebLocks();
      }
    },
  );

  it.each(["create", "join"] as const)(
    "a native %s whose pointer transaction is refused reports the save error",
    async (kind) => {
      installRefusingWebLocks(new DOMException("denied", "SecurityError"));
      let outcome: unknown;
      try {
        outcome = kind === "create"
          ? await store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings })
          : await store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Bo" });
      } finally {
        uninstallWebLocks();
      }
      expect(outcome).toEqual({ status: "failed", error: DRAFT_RECOVERY_SAVE_ERROR });
      // Reach: the record committed before the publication's transaction.
      const capabilityId = storage.lastSavedId!;
      expect(storage.log).toContain("privateSave:committed");
      expect(storage.log.filter((entry) => entry.startsWith("pointerWrite:"))).toEqual([]);
      expect(store()).toMatchObject({ role: null, transport: null, error: DRAFT_RECOVERY_SAVE_ERROR });
      expect(native.instances).toHaveLength(1);
      expect(native.instances[0]!.disposeCount).toBe(1);
      await expect(storedRecord(capabilityId)).resolves.toBeUndefined();
      expect(storedPointer()).toBeNull();
    },
  );

  /**
   * Refuses every step's result write until restored: a put of the pointer's
   * record in a transaction that has not written its generation (a
   * write-ahead writes both in one transaction).
   */
  function refuseResultWrites(): { refused: () => number; restore: () => void } {
    const put = IDBObjectStore.prototype.put;
    const writesAhead = new WeakSet<IDBTransaction>();
    let refused = 0;
    const spy = vi.spyOn(IDBObjectStore.prototype, "put").mockImplementation(function (
      this: IDBObjectStore,
      value: unknown,
      key?: IDBValidKey,
    ) {
      if (key === "phase-active-draft-pointer-generation") writesAhead.add(this.transaction);
      if (key !== "phase-active-draft-pointer-record" || writesAhead.has(this.transaction)) {
        return put.call(this, value, key);
      }
      refused += 1;
      throw new DOMException("refused", "UnknownError");
    });
    return { refused: () => refused, restore: () => spy.mockRestore() };
  }

  it.each(["create", "join"] as const)(
    "a native %s whose pointer's result cannot be recorded reports the save error and leaves the pointer it would have replaced, with its record",
    async (kind) => {
      const { capabilityId, pointerText } = await storeNativePair();
      const recordBefore = await storedRecord(capabilityId);
      installFifoWebLocks();
      const fault = refuseResultWrites();
      let outcome: unknown;
      try {
        outcome = kind === "create"
          ? await store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings })
          : await store().joinNativeDraft({ endpoint: ENDPOINT, draftCode: "NAT001", displayName: "Bo" });
      } finally {
        fault.restore();
        uninstallWebLocks();
      }
      expect(outcome).toEqual({ status: "failed", error: DRAFT_RECOVERY_SAVE_ERROR });
      expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);
      await expect(storedRecord(capabilityId)).resolves.toEqual(recordBefore);
      // Reach: its record committed and its step wrote its own pointer, whose result was refused.
      const ownId = storage.lastSavedId!;
      expect(ownId).not.toBe(capabilityId);
      expect(storage.log).toContain("privateSave:committed");
      expect(storage.log).toContain(`pointerWrite:${ownId}`);
      expect(fault.refused()).toBeGreaterThanOrEqual(2);
      await expect(storedRecord(ownId)).resolves.toBeUndefined();
      expect(store()).toMatchObject({ role: null, transport: null });
    },
  );

  it("a native resume whose result cannot be recorded keeps its session and the pointer it resumed from", async () => {
    const { capabilityId } = await storeNativePair();
    await ageNativePair(capabilityId, 60_000);
    const agedPointerText = localStorage.getItem(POINTER_KEY);
    const agedRecord = await storedRecord(capabilityId) as { timestamp: number };
    installFifoWebLocks();
    const fault = refuseResultWrites();
    let outcome: unknown;
    try {
      outcome = await store().resumeNativeDraft();
    } finally {
      fault.restore();
      uninstallWebLocks();
    }
    expect(localStorage.getItem(POINTER_KEY)).toBe(agedPointerText);
    expect(outcome).toEqual({ status: "resumed" });
    expect(store()).toMatchObject({ transport: "native" });
    // Reach: the resume published its refreshed pointer and refreshed its record,
    // and both of that step's result writes were refused.
    expect(storage.log).toContain(`republish:published:${capabilityId}`);
    expect(fault.refused()).toBe(2);
    const recordAfter = await storedRecord(capabilityId) as { timestamp: number };
    expect(recordAfter.timestamp).toBeGreaterThan(agedRecord.timestamp);
  });

  it("a native create superseded while it waits for the pointer lock publishes nothing", async () => {
    installFifoWebLocks();
    const holder = holdPointerLock();
    try {
      const first = store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings });
      await vi.waitFor(async () => expect(await pendingPointerRequests()).toBe(1));
      const firstId = storage.lastSavedId!;
      expect(storage.log).toContain("privateSave:committed");

      const second = store().createNativeDraft({ endpoint: ENDPOINT, settings: createSettings });
      await vi.waitFor(async () => expect(await pendingPointerRequests()).toBe(2));
      const secondId = storage.lastSavedId!;
      expect(secondId).not.toBe(firstId);
      // Reach: the second create retired the first's owner while it waited.
      expect(native.instances[0]!.disposeCount).toBe(1);

      holder.release();
      await holder.held;
      await expect(first).resolves.toEqual({ status: "superseded" });
      await expect(second).resolves.toEqual({ status: "opened" });
      expect(storage.log.filter((entry) => entry.startsWith("pointerWrite:"))).toEqual([`pointerWrite:${secondId}`]);
      expect(storedPointer()).toMatchObject({ transport: "native", capabilityId: secondId });
      await expect(storedRecord(firstId)).resolves.toBeUndefined();
      await expect(storedRecord(secondId)).resolves.toMatchObject({ capabilityId: secondId });
    } finally {
      holder.release();
      uninstallWebLocks();
    }
  });

  it.each(["a leave", "going offline", "a reset"] as const)(
    "a native resume overtaken while it waits for the pointer lock writes nothing: %s",
    async (overtaken) => {
      await joinP2PGuest();
      await storeNativePair();
      const pointerText = localStorage.getItem(POINTER_KEY);
      installFifoWebLocks();
      const holder = holdPointerLock();
      try {
        const resuming = store().resumeNativeDraft();
        await vi.waitFor(async () => expect(await pendingPointerRequests()).toBe(1));
        // Reach: it waits for the lock after its refreshed record committed.
        expect(storage.log).toContain("privateSave:committed");
        const resumeAdapter = native.instances.at(-1)!;

        const leaving = overtaken === "a leave" ? store().leave(true) : null;
        if (overtaken === "going offline") useConnectivityStore.setState({ forcedOffline: true });
        if (overtaken === "a reset") store().reset();
        holder.release();
        await holder.held;
        await expect(resuming).resolves.toEqual({ status: overtaken === "going offline" ? "offline" : "superseded" });
        await leaving;

        expect(localStorage.getItem(POINTER_KEY)).toBe(pointerText);
        expect(storage.log.filter((entry) => entry.startsWith("republish:"))).toEqual([]);
        expect(resumeAdapter.disposeCount).toBe(1);
        if (overtaken === "going offline") {
          // The predecessor is still the installed owner: a leave reaches it.
          expect(store()).toMatchObject({ role: "guest", transport: "p2p" });
          expect(guests.instances[0]!.dispose).toHaveBeenCalledTimes(0);
          useConnectivityStore.setState({ forcedOffline: false });
          await store().leave(true);
          expect(guests.instances[0]!.dispose).toHaveBeenCalledTimes(1);
        }
      } finally {
        holder.release();
        uninstallWebLocks();
      }
    },
  );
});
