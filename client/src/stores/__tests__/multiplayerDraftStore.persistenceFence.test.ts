import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { draftLobbyMetadataFixture, draftProcedureFixture } from "../../adapter/__tests__/draftProcedureFixture";

const idbState = vi.hoisted(() => ({
  store: new Map<string, unknown>(),
  writes: [] as Array<{ key: string; value: unknown }>,
  deletes: [] as string[],
  getHook: null as ((key: string, fallback: () => Promise<unknown>) => Promise<unknown>) | null,
  setHook: null as ((key: string, value: unknown, fallback: () => Promise<void>) => Promise<void>) | null,
  delHook: null as ((key: string, fallback: () => Promise<void>) => Promise<void>) | null,
}));

vi.mock("idb-keyval", () => {
  const get = vi.fn(async (key: string) => {
    const fallback = async () => structuredClone(idbState.store.get(key));
    return idbState.getHook ? idbState.getHook(key, fallback) : fallback();
  });
  const set = vi.fn(async (key: string, value: unknown) => {
    const fallback = async () => {
      const cloned = structuredClone(value);
      idbState.store.set(key, cloned);
      idbState.writes.push({ key, value: cloned });
    };
    return idbState.setHook ? idbState.setHook(key, value, fallback) : fallback();
  });
  const del = vi.fn(async (key: string) => {
    const fallback = async () => {
      idbState.store.delete(key);
      idbState.deletes.push(key);
    };
    return idbState.delHook ? idbState.delHook(key, fallback) : fallback();
  });
  const setMany = vi.fn(async (entries: Array<[string, unknown]>) => {
    for (const [key, value] of entries) {
      const cloned = structuredClone(value);
      idbState.store.set(key, cloned);
      idbState.writes.push({ key, value: cloned });
    }
  });
  const fakeStore = (_mode: string, run: (store: unknown) => unknown) => {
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

const {
  checkRestorableSession,
  guestState,
  hostRoom,
  joinRoom,
  wasmState,
} = vi.hoisted(() => ({
  checkRestorableSession: vi.fn(),
  guestState: {
    listeners: [] as Array<(event: unknown) => void>,
    submitPick: vi.fn(async () => {}),
    submitPickWithDraftEffect: vi.fn(async () => {}),
  },
  hostRoom: vi.fn(),
  joinRoom: vi.fn(),
  /**
   * The draft engine holds one installed session, which every `DraftAdapter`
   * shares: an import writes it and an export reads it. A failed import
   * installs nothing.
   */
  wasmState: {
    sessionJson: null as string | null,
    imports: [] as string[],
    atImport: null as (() => void) | null,
    importFailure: null as Error | null,
    afterImport: null as (() => Promise<void>) | null,
    importHook: null as ((json: string, difficulty: number, fallback: () => unknown) => unknown) | null,
    exportFailure: null as Error | null,
    inAdapterImport: false,
    submitPickHook: null as ((seat: number, cardIdsJson: string, fallback: () => unknown) => unknown) | null,
  },
}));

function makeDraftView(
  overrides: Partial<{
    status: string;
    pool: Array<{
      instance_id: string;
      name: string;
      set_code: string;
      collector_number: string;
      rarity: string;
      colors: string[];
      cmc: number;
      type_line: string;
    }>;
    current_pack: Array<{
      instance_id: string;
      name: string;
      set_code: string;
      collector_number: string;
      rarity: string;
      colors: string[];
      cmc: number;
      type_line: string;
    }> | null;
    current_round: number;
    pairings: unknown[];
  }> = {},
) {
  return {
    status: overrides.status ?? "Deckbuilding",
    kind: "Premier",
    launch_capability: "None",
    distribution: "PickAndPass",
    commanders_required: 0,
    current_pack: overrides.current_pack ?? null,
    draft_effects: [],
    pool: overrides.pool ?? [],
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
    seats: [{
      seat_index: 0,
      display_name: "Host",
      is_bot: false,
      connected: true,
      has_submitted_deck: false,
      pick_status: "Pending",
      active_pack_count: 1,
      drafted_card_count: 0,
      face_up_draft_cards: [],
    }],
    current_pack_number: 1,
    pick_number: 1,
    pass_direction: "Left",
    cards_per_pack: 14,
    required_pick_count: 1,
    pick_selection_mode: "Direct",
    pick_steps_per_pack: 14,
    pack_count: 3,
    min_deck_size: 40,
    addable_cards: ["Island", "Forest"],
    timer_remaining_ms: null,
    standings: [],
    current_round: overrides.current_round ?? 0,
    next_pairing_round: 1,
    tournament_format: "Swiss",
    pod_policy: "Competitive",
    pairings: overrides.pairings ?? [],
    match_config: { match_type: "Bo1" },
  };
}

function viewFromSessionJson(json: string | null) {
  if (!json) return makeDraftView();
  try {
    const parsed = JSON.parse(json) as {
      status?: string;
      pool?: Array<{
        instance_id: string;
        name: string;
        set_code: string;
        collector_number: string;
        rarity: string;
        colors: string[];
        cmc: number;
        type_line: string;
      }>;
      current_pack?: Array<{
        instance_id: string;
        name: string;
        set_code: string;
        collector_number: string;
        rarity: string;
        colors: string[];
        cmc: number;
        type_line: string;
      }> | null;
      current_round?: number;
      pairings?: unknown[];
    };
    return makeDraftView({
      status: parsed.status ?? "Deckbuilding",
      pool: parsed.pool,
      current_pack: parsed.current_pack,
      current_round: parsed.current_round,
      pairings: parsed.pairings,
    });
  } catch {
    return makeDraftView();
  }
}

const wasmMock = vi.hoisted(() => ({
  default: vi.fn(async () => undefined),
  draft_procedure: vi.fn(() => draftProcedureFixture({
    pod_size: 8,
    human_seats: 8,
    min_pod_size: 2,
    max_pod_size: 8,
    allowed_pod_sizes: [2, 3, 4, 5, 6, 7, 8],
    packs_per_player: 3,
    cards_per_pick: 1,
    distribution: "PickAndPass",
    min_deck_size: 40,
    match_config: { match_type: "Bo1" },
  })),
  draft_lobby_metadata: vi.fn(() => draftLobbyMetadataFixture()),
  check_restorable_draft_session: vi.fn((json: string) => checkRestorableSession(json)),
  create_multiplayer_draft: vi.fn((_pool: string, _seats: string, _kind: number, _seed: number, code: string) => {
    wasmState.sessionJson = JSON.stringify({ status: "Drafting", code });
    return { owner: 1, view: viewFromSessionJson(wasmState.sessionJson) };
  }),
  import_multiplayer_session: vi.fn((json: string, difficulty: number) => {
    const fallback = () => {
      if (wasmState.inAdapterImport && wasmState.importFailure) {
        throw wasmState.importFailure;
      }
      wasmState.sessionJson = json;
      return viewFromSessionJson(json);
    };
    return { owner: 1, view: wasmState.importHook ? wasmState.importHook(json, difficulty, fallback) : fallback() };
  }),
  // The legacy names read the same session, so a call routed to them reaches
  // the assertion that names the route instead of failing at the mock.
  import_draft_session: vi.fn((json: string, difficulty: number) =>
    wasmMock.import_multiplayer_session.getMockImplementation()!(json, difficulty).view),
  export_draft_session: vi.fn(() => wasmMock.export_multiplayer_session.getMockImplementation()!()),
  export_multiplayer_session: vi.fn(() => {
    if (wasmState.exportFailure) throw wasmState.exportFailure;
    if (!wasmState.sessionJson) throw new Error("No active draft session");
    return wasmState.sessionJson;
  }),
  get_view_for_seat: vi.fn(() => viewFromSessionJson(wasmState.sessionJson)),
  submit_pick_for_seat: vi.fn((seat: number, cardIdsJson: string) => {
    const fallback = () => {
      const picked = JSON.parse(cardIdsJson) as string[];
      const parsed = wasmState.sessionJson
        ? JSON.parse(wasmState.sessionJson) as {
            status?: string;
            pool?: Array<{
              instance_id: string;
              name: string;
              set_code: string;
              collector_number: string;
              rarity: string;
              colors: string[];
              cmc: number;
              type_line: string;
            }>;
            current_pack?: Array<{
              instance_id: string;
              name: string;
              set_code: string;
              collector_number: string;
              rarity: string;
              colors: string[];
              cmc: number;
              type_line: string;
            }> | null;
          }
        : {};
      const existingPool = parsed.pool ?? [];
      const pack = parsed.current_pack ?? [];
      const nextPool = [
        ...existingPool,
        ...picked.map((id) => {
          const card = pack.find((c) => c.instance_id === id);
          if (!card) throw new Error(`Card ${id} is not in the current pack`);
          return card;
        }),
      ];
      const nextPack = pack.filter((c) => !picked.includes(c.instance_id));
      wasmState.sessionJson = JSON.stringify({
        ...parsed,
        status: "Drafting",
        pool: nextPool,
        current_pack: nextPack,
      });
      return viewFromSessionJson(wasmState.sessionJson);
    };
    return wasmState.submitPickHook ? wasmState.submitPickHook(seat, cardIdsJson, fallback) : fallback();
  }),
  all_picks_submitted: vi.fn(() => false),
  set_seat_connected: vi.fn(() => viewFromSessionJson(wasmState.sessionJson)),
  suggest_lands_for_seat: vi.fn(() => ({ Island: 17 })),
  apply_draft_action: vi.fn(() => viewFromSessionJson(wasmState.sessionJson)),
}));

vi.mock("@wasm/draft", async () => {
  const {
    analyzePickPreviewFake,
    analyzeWorkspaceDeckFake,
    planWorkspaceSuggestionFake,
    resolveDeckRegistrationFake,
    resolveWorkspacePolicyFake,
  } = await import("../../test/helpers/draftWorkspaceEngineFake");
  return {
    ...wasmMock,
    card_database_loaded: vi.fn(() => true),
    resolve_workspace_policy: vi.fn((json: string) => resolveWorkspacePolicyFake(JSON.parse(json))),
    plan_workspace_suggestion: vi.fn((json: string) => planWorkspaceSuggestionFake(JSON.parse(json))),
    resolve_deck_registration: vi.fn((json: string) => resolveDeckRegistrationFake(JSON.parse(json))),
    analyze_workspace_deck: vi.fn((json: string) => analyzeWorkspaceDeckFake(JSON.parse(json))),
    analyze_pick_preview: vi.fn((json: string) => analyzePickPreviewFake(JSON.parse(json))),
  };
});

vi.mock("../../network/connection", async (importOriginal) => {
  const actual = await importOriginal<typeof import("../../network/connection")>();
  return { ...actual, hostRoom, joinRoom };
});

// A held guest seat, joined without a live host connection.
vi.mock("../../adapter/p2p-draft-guest", () => ({
  P2PDraftGuest: vi.fn().mockImplementation(function () {
    return {
      onEvent: (listener: (event: unknown) => void) => {
        guestState.listeners.push(listener);
        return () => {
          guestState.listeners = guestState.listeners.filter((l) => l !== listener);
        };
      },
      initialize: vi.fn(async () => {}),
      submitPick: guestState.submitPick,
      submitPickWithDraftEffect: guestState.submitPickWithDraftEffect,
      updateWorkspace: vi.fn(async () => {}),
      leave: vi.fn(async () => {}),
      dispose: vi.fn(),
      get isRecoveryRevoked() {
        return false;
      },
      view: null,
      seat: 1,
      token: "guest-token",
    };
  }),
}));

import {
  DRAFT_ENDING_ERROR,
  DRAFT_OFFLINE_ERROR,
  DRAFT_RECOVERY_CONNECTION_ERROR,
  DRAFT_RECOVERY_INCOMPATIBLE_ERROR,
  currentDraftOwnerGeneration,
  currentOwnerResumeOutcome,
  useMultiplayerDraftStore,
} from "../multiplayerDraftStore";
import { isDraftPodSessionHeld, isHostedPodRecoveryFailureCurrent, useDraftPodStore } from "../draftPodStore";
import { useConnectivityStore } from "../connectivityStore";
import { DraftAdapter, drainDraftEngineOperations, withDraftEngineOperation, type DraftPlayerView } from "../../adapter/draft-adapter";
import { DraftPodHostAdapter } from "../../adapter/draftPodHostAdapter";
import { P2PDraftHost } from "../../adapter/p2p-draft-host";
import { Draft27IncompatibilityError, classifyDraft27Compatibility } from "../../adapter/draft-compatibility";
import * as gamePersistence from "../../services/gamePersistence";
import { draftMatchGameId, inspectActiveDraftPod, loadActiveDraftPod, saveActiveDraftPod, saveOwnedDraftHostSession } from "../../services/draftPersistence";
import type { PersistedDraftHostSession } from "../../services/draftPersistence";
import { ACTIVE_DRAFT_GUEST_KEY, ACTIVE_DRAFT_POD_KEY } from "../../constants/storage";
import { FifoWebLocks } from "../../test/helpers/fifoWebLocks";

const realImportSession = DraftAdapter.prototype.importSession;

function installImportSpy(): void {
  vi.spyOn(DraftAdapter.prototype, "importSession").mockImplementation(
    async function (this: DraftAdapter, json: string, difficulty: number) {
      wasmState.imports.push(json);
      wasmState.atImport?.();
      let view: DraftPlayerView;
      wasmState.inAdapterImport = true;
      try {
        view = await realImportSession.call(this, json, difficulty);
      } finally {
        wasmState.inAdapterImport = false;
      }
      await wasmState.afterImport?.();
      return view;
    },
  );
}

const installedSession = JSON.stringify({ status: "Drafting", config: { rng_seed: 1 } });
const recoveredSession = JSON.stringify({ status: "Drafting", config: { rng_seed: 2 } });
const ownSession: Record<string, string> = {
  "installed-owner": installedSession,
  "recovered-b": recoveredSession,
};
/** A started saved host whose record carries a draft session. */
const recoveredHost: PersistedDraftHostSession = {
  persistenceId: "recovered-b",
  roomCode: "BBBBB",
  kind: "Premier",
  podSize: 8,
  hostDisplayName: "Host",
  tournamentFormat: "Swiss",
  podPolicy: "Competitive",
  seatTokens: { 0: "host" },
  seatNames: { 0: "Host" },
  kickedTokens: [],
  draftStarted: true,
  draftCode: "recovered-b",
  draftSessionJson: recoveredSession,
  poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
};

/**
 * Leads the stored host locator to a saved host, as that host's last progress
 * write left it a minute ago, and returns the stored text.
 */
function storeLocatorOf(session: PersistedDraftHostSession): string {
  saveActiveDraftPod({
    id: session.persistenceId,
    roomCode: session.roomCode,
    kind: session.kind,
    podSize: session.podSize,
    hostDisplayName: session.hostDisplayName,
    tournamentFormat: session.tournamentFormat,
    podPolicy: session.podPolicy,
    phase: "drafting",
    pickCount: 0,
    updatedAt: Date.now() - 60_000,
  });
  return localStorage.getItem(ACTIVE_DRAFT_POD_KEY)!;
}

/** The draft sessions saved under one persistence id, in order. */
function savedUnder(persistenceId: string): (string | null)[] {
  const targetKey = `phase-draft-host:${persistenceId}`;
  return idbState.writes
    .filter((entry) => entry.key === targetKey)
    .map((entry) => (entry.value as PersistedDraftHostSession).draftSessionJson);
}

/** Hosts A, starts it on its own draft session, and runs A's own save path once. */
async function startInstalledHost(): Promise<{ hostA: P2PDraftHost; saveA: () => Promise<void> }> {
  const started = vi.spyOn(P2PDraftHost.prototype, "prepareInstallation");
  await expect(useMultiplayerDraftStore.getState().hostDraft({
    poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
    kind: "Premier",
    podSize: 8,
    hostDisplayName: "Host",
    tournamentFormat: "Swiss",
    podPolicy: "Competitive",
    persistenceId: "installed-owner",
  })).resolves.toEqual({ status: "opened" });
  const hostA = started.mock.contexts[0] as P2PDraftHost;
  const boundAdapter = Reflect.get(hostA, "boundAdapter") as DraftAdapter;
  await boundAdapter.importSession(installedSession, 2);
  wasmState.imports.length = 0;
  Reflect.set(hostA, "draftStarted", true);
  const saveA = () => (Reflect.get(hostA, "persistSessionStrict") as () => Promise<void>).call(hostA);
  await saveA();
  // Reach: A's own save path saves A's session under A's id.
  expect(savedUnder("installed-owner")).toContain(installedSession);
  return { hostA, saveA };
}

/**
 * Every hold a case has taken and not yet released. A case that fails between
 * its hold and its release would otherwise leave the engine queue or a peer
 * allocation held, and every later case would time out behind it.
 */
const openHolds = new Set<() => void>();

/** Registers a hold's release, which stays safe to call again after the hold ends. */
function registerHold(open: () => void): () => void {
  const release = () => {
    openHolds.delete(release);
    open();
  };
  openHolds.add(release);
  return release;
}

/** Releases every hold still open, then puts every engine and storage hook back to idle. */
function releaseOpenHoldsAndResetHooks(): void {
  for (const release of [...openHolds]) release();
  wasmState.importHook = null;
  wasmState.exportFailure = null;
  wasmState.importFailure = null;
  wasmState.afterImport = null;
  wasmState.atImport = null;
  wasmState.inAdapterImport = false;
  wasmState.submitPickHook = null;
  idbState.getHook = null;
  idbState.setHook = null;
  idbState.delHook = null;
}

/** Holds the recovering host after its import has written the engine's session. */
function holdAfterImport(): { release: () => void; reached: Promise<void> } {
  let open!: () => void;
  let reach!: () => void;
  const released = new Promise<void>((resolve) => {
    open = resolve;
  });
  const reached = new Promise<void>((resolve) => {
    reach = resolve;
  });
  wasmState.afterImport = () => {
    reach();
    return released;
  };
  return { release: registerHold(open), reached };
}

/** The typed refusal a restore raises for a draft this client does not admit. */
function incompatibleRestore(): Draft27IncompatibilityError {
  const refusal = classifyDraft27Compatibility({ status: "Review" });
  if (refusal.ok) throw new Error("A Review draft must be refused");
  return new Draft27IncompatibilityError(refusal.error);
}

describe("multiplayerDraftStore recovered-host persistence fence", () => {
  beforeEach(async () => {
    vi.clearAllMocks();
    // A hold left open by an earlier case would keep the queue from draining,
    // so the holds go and the hooks reset before the drain waits on them.
    releaseOpenHoldsAndResetHooks();
    await drainDraftEngineOperations();
    wasmState.sessionJson = '{"status":"Lobby"}';
    await withDraftEngineOperation((lease) => {
      lease.beginInstallation().commit();
    });
    idbState.store.clear();
    idbState.writes.length = 0;
    idbState.deletes.length = 0;
    idbState.getHook = null;
    idbState.setHook = null;
    idbState.delHook = null;
    wasmState.sessionJson = null;
    wasmState.imports.length = 0;
    wasmState.submitPickHook = null;
    guestState.listeners.length = 0;
    guestState.submitPick.mockReset().mockResolvedValue(undefined);
    guestState.submitPickWithDraftEffect.mockReset().mockResolvedValue(undefined);
    checkRestorableSession.mockReset().mockReturnValue({ type: "Admitted" });
    localStorage.clear();
    useConnectivityStore.getState().setForcedOffline(false);
    useDraftPodStore.getState().reset();
    installImportSpy();
    // A queued one-shot implementation a case never reached must not answer the next case.
    hostRoom.mockReset();
    joinRoom.mockReset();
    let hostNumber = 0;
    // A resumed host asks for its saved code; any other host gets the next
    // one, so no two hosts share a code unless a case says so.
    hostRoom.mockImplementation(async (_signal: AbortSignal | undefined, options: { preferredRoomCode?: string } = {}) => {
      hostNumber++;
      const roomCode = options.preferredRoomCode ?? `HSTA${hostNumber + 1}`;
      return {
        roomCode,
        peerId: `phase2-${roomCode}-${hostNumber}`,
        peer: { destroy: vi.fn() } as never,
        onGuestConnected: vi.fn(() => vi.fn()),
        destroy: vi.fn(),
      };
    });
  });

  afterEach(async () => {
    releaseOpenHoldsAndResetHooks();
    await useMultiplayerDraftStore.getState().leave(true);
  });

  it("holds a replacement recovery until a route-aborted host's in-flight save drains", async () => {
    let markSaving!: () => void;
    const saving = new Promise<void>((resolve) => { markSaving = resolve; });
    let releaseStaleSave!: () => void;
    let heldOnce = false;
    // Held at the read of the record promotion, which is the third read of the
    // key: the preflight, the transfer's checkpoint, then the promotion's.
    let hostReads = 0;
    idbState.getHook = async (key, fallback) => {
      if (!heldOnce && key === "phase-draft-host:shared-recovery" && ++hostReads === 3) {
        heldOnce = true;
        markSaving();
        await new Promise<void>((resolve) => {
          releaseStaleSave = resolve;
          registerHold(() => resolve());
        });
      }
      return fallback();
    };

    const hostInitSpy = vi.spyOn(P2PDraftHost.prototype, "prepareInstallation");
    const config = {
      poolInput: { type: "Set" as const, data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier" as const,
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss" as const,
      podPolicy: "Competitive" as const,
      persistenceId: "shared-recovery",
    };
    const controller = new AbortController();

    let oldSettled = false;
    try {
      const stale = useMultiplayerDraftStore.getState().hostDraft({
        ...config,
        signal: controller.signal,
      }).finally(() => {
        oldSettled = true;
      });

      await saving;
      await Promise.resolve();
      const oldResult = await hostRoom.mock.results[0]!.value;
      const oldHost = hostInitSpy.mock.contexts[0] as P2PDraftHost;

      expect(oldSettled).toBe(false);
      expect(useMultiplayerDraftStore.getState().phase).toBe("connecting");
      // The held write is the promotion's: no record has been committed yet.
      expect(idbState.store.has("phase-draft-host:shared-recovery")).toBe(false);

      let markClosed!: () => void;
      const closed = new Promise<void>((resolve) => { markClosed = resolve; });
      const originalDispose = oldHost.dispose.bind(oldHost);
      vi.spyOn(oldHost, "dispose").mockImplementation(() => {
        const drain = originalDispose();
        markClosed();
        return drain;
      });

      controller.abort();
      await closed;
      await expect(oldHost.startDraft()).rejects.toThrow("Draft host is closed");
      expect(oldResult.destroy).toHaveBeenCalledOnce();

      const replacement = useMultiplayerDraftStore.getState().hostDraft({
        ...config,
        hostDisplayName: "Replacement",
      });
      const waiting = Promise.resolve().then(() => Promise.resolve());
      await waiting;

      expect(hostRoom).toHaveBeenCalledOnce();

      releaseStaleSave();

      await expect(stale).resolves.toEqual({ status: "superseded" });
      await expect(replacement).resolves.toEqual({ status: "opened" });
      expect(hostRoom).toHaveBeenCalledTimes(2);
      expect(inspectActiveDraftPod()).toMatchObject({
        type: "present",
        meta: expect.objectContaining({ hostDisplayName: "Replacement" }),
      });
    } finally {
      idbState.getHook = null;
      releaseStaleSave?.();
      hostInitSpy.mockRestore();
    }
  });

  it("holds a replacement recovery until a route-aborted delayed hostRoom is destroyed", async () => {
    const staleHostResult = {
      roomCode: "ABCDE",
      peerId: "phase2-ABCDE-stale",
      peer: { destroy: vi.fn() } as never,
      onGuestConnected: vi.fn(() => vi.fn()),
      destroy: vi.fn(),
    };
    let resolveStaleHostRoom!: (result: typeof staleHostResult) => void;
    hostRoom.mockReset();
    hostRoom.mockImplementationOnce(
      () => new Promise<typeof staleHostResult>((resolve) => {
        resolveStaleHostRoom = resolve;
        registerHold(() => resolve(staleHostResult));
      }),
    );
    hostRoom.mockImplementationOnce(async () => {
      expect(staleHostResult.destroy).toHaveBeenCalledOnce();
      return {
        roomCode: "ABCDE",
        peerId: "phase2-ABCDE-current",
        peer: { destroy: vi.fn() } as never,
        onGuestConnected: vi.fn(() => vi.fn()),
        destroy: vi.fn(),
      };
    });
    const config = {
      poolInput: { type: "Set" as const, data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier" as const,
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss" as const,
      podPolicy: "Competitive" as const,
      persistenceId: "shared-recovery",
    };
    const controller = new AbortController();
    const stale = useMultiplayerDraftStore.getState().hostDraft({
      ...config,
      signal: controller.signal,
    });
    for (let turn = 0; turn < 50 && hostRoom.mock.calls.length === 0; turn++) await Promise.resolve();

    controller.abort();
    const replacement = useMultiplayerDraftStore.getState().hostDraft(config);
    await Promise.resolve();
    await Promise.resolve();

    expect(hostRoom).toHaveBeenCalledOnce();
    resolveStaleHostRoom(staleHostResult);

    await expect(stale).resolves.toEqual({ status: "superseded" });
    await expect(replacement).resolves.toEqual({ status: "opened" });
    expect(hostRoom).toHaveBeenCalledTimes(2);
  });

  describe("a recovery whose draft engine check refuses or cannot answer", () => {
    afterEach(() => {
      vi.restoreAllMocks();
      checkRestorableSession.mockReset();
    });

    const recovered: PersistedDraftHostSession = {
      persistenceId: "recovered-pod",
      roomCode: "BBBBB",
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      seatTokens: { 0: "host" },
      seatNames: { 0: "Host" },
      kickedTokens: [],
      draftStarted: true,
      draftCode: "recovered-pod",
      draftSessionJson: JSON.stringify({ status: "Drafting", config: { rng_seed: 7 } }),
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
    };

    /** Installs a live host A, then offers the lifecycle a recovery of the saved pod. */
    async function recoverBesideInstalledHost() {
      await expect(useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        persistenceId: "installed-owner",
      })).resolves.toEqual({ status: "opened" });
      const installedPeer = await hostRoom.mock.results[0]!.value;
      // Reach: host A is installed and owns the pod session.
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", hostPersistenceId: "installed-owner" });
      const initialize = vi.spyOn(DraftPodHostAdapter.prototype, "initialize");
      const outcome = await useMultiplayerDraftStore.getState().resumeHostedDraft({
        config: {
          poolInput: recovered.poolInput,
          kind: recovered.kind,
          podSize: recovered.podSize,
          hostDisplayName: recovered.hostDisplayName,
          tournamentFormat: recovered.tournamentFormat,
          podPolicy: recovered.podPolicy,
          persistenceId: recovered.persistenceId,
          preferredRoomCode: recovered.roomCode,
          recovery: { session: recovered },
        },
        isCurrent: () => true,
      });
      return { outcome, initialize, installedPeer };
    }

    it("reports a refused recovery as incompatible before it builds a host or touches the installed one", async () => {
      checkRestorableSession.mockReturnValueOnce({ type: "Incompatible" });

      const { outcome, initialize, installedPeer } = await recoverBesideInstalledHost();

      expect(outcome).toBe("incompatible");
      expect(initialize).not.toHaveBeenCalled();
      expect(hostRoom).toHaveBeenCalledOnce();
      expect(installedPeer.destroy).not.toHaveBeenCalled();
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", hostPersistenceId: "installed-owner" });
      expect(checkRestorableSession).toHaveBeenCalledWith(recovered.draftSessionJson);
    });

    it("reports an unreadable saved session as unreadable before it builds a host or touches the installed one", async () => {
      // The draft engine answers one session text alike at every check.
      checkRestorableSession.mockReturnValue({ type: "Unreadable" });

      const { outcome, initialize, installedPeer } = await recoverBesideInstalledHost();

      expect(outcome).toBe("unreadable");
      expect(initialize).not.toHaveBeenCalled();
      // The installed host's own peer is the only one allocated.
      expect(hostRoom).toHaveBeenCalledOnce();
      expect(installedPeer.destroy).not.toHaveBeenCalled();
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", hostPersistenceId: "installed-owner" });
      expect(checkRestorableSession).toHaveBeenCalledOnce();
      expect(checkRestorableSession).toHaveBeenCalledWith(recovered.draftSessionJson);
    });

    it("reports an unreadable answer at the host wrapper's own check as unreadable before it allocates a peer", async () => {
      // The draft engine's check reads no state, so two answers for one session
      // text cannot occur in production. This row admits the session at the
      // lifecycle's check to drive the host wrapper's own check, which is its
      // own boundary.
      checkRestorableSession
        .mockReturnValueOnce({ type: "Admitted" })
        .mockReturnValueOnce({ type: "Unreadable" });

      const { outcome, initialize, installedPeer } = await recoverBesideInstalledHost();

      expect(outcome).toBe("unreadable");
      // Reach: the host wrapper ran its own check.
      expect(initialize).toHaveBeenCalledOnce();
      expect(checkRestorableSession).toHaveBeenCalledTimes(2);
      expect(checkRestorableSession).toHaveBeenNthCalledWith(2, recovered.draftSessionJson);
      // The installed host's own peer is the only one allocated.
      expect(hostRoom).toHaveBeenCalledOnce();
      expect(installedPeer.destroy).not.toHaveBeenCalled();
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", hostPersistenceId: "installed-owner" });
    });

    it("reports an unanswered check as an initialization failure before it builds a host or touches the installed one", async () => {
      checkRestorableSession.mockImplementationOnce(() => {
        throw new Error("draft engine unavailable");
      });

      const { outcome, initialize, installedPeer } = await recoverBesideInstalledHost();

      expect(outcome).toBe("initializationFailure");
      expect(initialize).not.toHaveBeenCalled();
      expect(hostRoom).toHaveBeenCalledOnce();
      expect(installedPeer.destroy).not.toHaveBeenCalled();
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", hostPersistenceId: "installed-owner" });
      expect(checkRestorableSession).toHaveBeenCalledWith(recovered.draftSessionJson);
    });
  });

  describe("a recovery whose saved draft session meets an installed host's draft engine session", () => {
    beforeEach(() => {
      wasmState.sessionJson = null;
      wasmState.imports.length = 0;
      wasmState.atImport = null;
      wasmState.importFailure = null;
      wasmState.afterImport = null;
      wasmState.importHook = null;
      wasmState.exportFailure = null;
      checkRestorableSession.mockReturnValue({ type: "Admitted" });
      idbState.store.set("phase-draft-host:recovered-b", structuredClone(recoveredHost));
      installImportSpy();
    });

    afterEach(() => {
      vi.restoreAllMocks();
    });

    function recover(options: { isCurrent?: () => boolean; signal?: AbortSignal } = {}) {
      return useMultiplayerDraftStore.getState().resumeHostedDraft({
        config: {
          poolInput: recoveredHost.poolInput,
          kind: recoveredHost.kind,
          podSize: recoveredHost.podSize,
          hostDisplayName: recoveredHost.hostDisplayName,
          tournamentFormat: recoveredHost.tournamentFormat,
          podPolicy: recoveredHost.podPolicy,
          persistenceId: recoveredHost.persistenceId,
          preferredRoomCode: recoveredHost.roomCode,
          signal: options.signal,
          recovery: { session: recoveredHost },
        },
        isCurrent: options.isCurrent ?? (() => true),
        routeSignal: new AbortController().signal,
      });
    }

    /** The installed host and whether the engine's session is that host's own. */
    function installedOwner() {
      const { role, hostPersistenceId } = useMultiplayerDraftStore.getState();
      return {
        role,
        onOwnSession: hostPersistenceId !== null && wasmState.sessionJson === ownSession[hostPersistenceId],
      };
    }

    it("never lets the installed host save the recovering host's draft session", async () => {
      const { saveA } = await startInstalledHost();
      storeLocatorOf(recoveredHost);
      const held = holdAfterImport();
      try {
        const outcome = recover();
        await held.reached;
        // Reach: B's restore reached the import with B's exact saved session.
        expect(wasmState.imports).toEqual([recoveredSession]);

        const storedBefore = structuredClone(idbState.store.get("phase-draft-host:installed-owner"));
        expect(storedBefore).toMatchObject({ draftSessionJson: installedSession });
        const saving = saveA();
        held.release();
        const recoveryOutcome = await outcome;
        // The in-window save is an observed outcome: the engine binding refuses it
        // before storage is reached, and the installed host's record is untouched.
        await expect(saving).rejects.toThrow("Stale draft engine binding");

        expect(recoveryOutcome).toBe("resumed");
        expect(idbState.store.get("phase-draft-host:installed-owner")).toEqual(storedBefore);
        expect(savedUnder("installed-owner")).not.toContain(recoveredSession);
        expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", hostPersistenceId: "recovered-b" });
      } finally {
        held.release();
      }
    });

    it("leaves the installed host on its own draft session when the recovery is superseded after its import", async () => {
      const { hostA, saveA } = await startInstalledHost();
      let current = true;
      const held = holdAfterImport();
      const outcome = recover({ isCurrent: () => current });
      await held.reached;
      // Reach: B's restore reached the import with B's exact saved session.
      expect(wasmState.imports).toEqual([recoveredSession]);

      current = false;
      held.release();
      await expect(outcome).resolves.toBe("superseded");

      expect(installedOwner()).toEqual({ role: "host", onOwnSession: true });
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        role: "host",
        hostPersistenceId: "installed-owner",
        pickInteractionLocked: false,
      });

      // The compensation left the installed host able to write again.
      expect(Reflect.get(hostA, "lifecycle")).toBe("installed");
      Reflect.set(hostA, "draftCode", "after-compensation-code");
      await expect(saveA()).resolves.toBeUndefined();
      expect(idbState.store.get("phase-draft-host:installed-owner")).toMatchObject({
        draftCode: "after-compensation-code",
        draftSessionJson: installedSession,
      });
    });

    it("leaves the installed host untouched when the recovery ends during its peer allocation", async () => {
      await startInstalledHost();
      let releaseRoom!: () => void;
      hostRoom.mockImplementationOnce(() => new Promise((resolve) => {
        releaseRoom = registerHold(() => resolve({
          roomCode: "BBBBB",
          peerId: "host-BBBBB-held",
          peer: { destroy: vi.fn() } as never,
          onGuestConnected: vi.fn(() => vi.fn()),
          destroy: vi.fn(),
        }));
      }));
      let current = true;
      const outcome = recover({ isCurrent: () => current });
      for (let turn = 0; turn < 50 && hostRoom.mock.calls.length < 2; turn++) {
        await new Promise((resolve) => setTimeout(resolve, 0));
      }
      // Reach: the engine check answered for B's exact saved session.
      expect(checkRestorableSession).toHaveBeenCalledWith(recoveredSession);
      expect(hostRoom).toHaveBeenCalledTimes(2);

      current = false;
      releaseRoom();

      await expect(outcome).resolves.toBe("superseded");
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", hostPersistenceId: "installed-owner" });
      expect(wasmState.sessionJson).toBe(installedSession);
      expect(wasmState.imports).toEqual([]);
    });

    it.each([
      ["an error", () => new Error("Invalid draft snapshot: restore refused"), "initializationFailure"],
      ["a compatibility refusal", incompatibleRestore, "incompatible"],
    ] as const)("ends a recovering host whose restore fails with %s and keeps the predecessor running and both saved records", async (_label, failure, expected) => {
      const { saveA } = await startInstalledHost();
      wasmState.importFailure = failure();

      const outcome = await recover();

      // Reach: B's exact saved session reached the import.
      expect(wasmState.imports).toEqual([recoveredSession]);
      expect(outcome).toBe(expected);
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        role: "host",
        hostPersistenceId: "installed-owner",
        pickInteractionLocked: false,
      });
      expect(isDraftPodSessionHeld(useMultiplayerDraftStore.getState())).toBe(true);
      expect(wasmState.sessionJson).toBe(installedSession);
      expect(idbState.store.has("phase-draft-host:recovered-b")).toBe(true);
      expect(idbState.deletes).not.toContain("phase-draft-host:recovered-b");
      await saveA();
      expect(savedUnder("installed-owner")).not.toContain(recoveredSession);
      expect(savedUnder("installed-owner")).toContain(installedSession);
    });

    it("leaves the installed host on its own draft session when the recovery attempt is aborted after its import", async () => {
      await startInstalledHost();
      const attempt = new AbortController();
      const held = holdAfterImport();
      const outcome = recover({ signal: attempt.signal });
      await held.reached;
      // Reach: B's restore reached the import with B's exact saved session.
      expect(wasmState.imports).toEqual([recoveredSession]);

      attempt.abort();
      held.release();
      await expect(outcome).resolves.toBe("aborted");

      expect(installedOwner()).toEqual({ role: "host", onOwnSession: true });
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        role: "host",
        hostPersistenceId: "installed-owner",
        pickInteractionLocked: false,
      });
    });

    /** Holds the next peer allocation until released, and returns the room it then answers with. */
    function holdNextRoom() {
      const room = {
        roomCode: "BBBBB",
        peerId: "host-BBBBB-held",
        peer: { destroy: vi.fn() } as never,
        onGuestConnected: vi.fn(() => vi.fn()),
        destroy: vi.fn(),
      };
      let open!: () => void;
      hostRoom.mockImplementationOnce(() => new Promise((resolve) => {
        open = () => resolve(room);
      }));
      return { room, release: registerHold(() => open?.()) };
    }

    async function untilRoomRequests(count: number) {
      for (let turn = 0; turn < 50 && hostRoom.mock.calls.length < count; turn++) {
        await new Promise((resolve) => setTimeout(resolve, 0));
      }
    }

    it.each([
      ["", false],
      [", keeping its own recovery", true],
    ] as const)("a leave beside an installed host ends a recovery still allocating its peer%s", async (_label, preserveRecovery) => {
      await startInstalledHost();
      const held = holdNextRoom();
      const outcome = recover();
      await untilRoomRequests(2);
      // Reach: A's peer and B's held peer were both requested.
      expect(hostRoom).toHaveBeenCalledTimes(2);

      await useMultiplayerDraftStore.getState().leave(preserveRecovery);
      held.release();

      await expect(outcome).resolves.toBe("superseded");
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle" });
      expect(wasmState.imports).toEqual([]);
      expect(held.room.destroy).toHaveBeenCalledOnce();
    });

    it("a second recovery started during the first's peer allocation supersedes it and keeps the installed host until its own commit", async () => {
      const initialized = vi.spyOn(DraftPodHostAdapter.prototype, "initialize");
      await startInstalledHost();
      storeLocatorOf(recoveredHost);
      const held = holdNextRoom();
      const first = recover();
      await untilRoomRequests(2);
      // Reach: B's peer allocation is held.
      expect(hostRoom).toHaveBeenCalledTimes(2);
      expect(initialized).toHaveBeenCalledTimes(2);
      const installedA = initialized.mock.contexts[0];
      const provisionalB = initialized.mock.contexts[1];
      expect(provisionalB).not.toBe(installedA);
      const disposals: { receiver: DraftPodHostAdapter; generation: number }[] = [];
      const dispose = DraftPodHostAdapter.prototype.dispose;
      vi.spyOn(DraftPodHostAdapter.prototype, "dispose").mockImplementation(function (
        this: DraftPodHostAdapter,
        ...args: Parameters<DraftPodHostAdapter["dispose"]>
      ) {
        disposals.push({ receiver: this, generation: currentDraftOwnerGeneration() });
        return dispose.apply(this, args);
      });

      const second = recover();
      // Reach: C's sweep ended B, which is disposed while C is still provisional.
      await vi.waitFor(() => expect(disposals).toHaveLength(1));
      // Identity, not equality: two adapters can be deep-equal.
      expect(disposals[0]!.receiver).toBe(provisionalB);
      const beforeCommit = currentDraftOwnerGeneration();
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", hostPersistenceId: "installed-owner" });

      held.release();
      await expect(first).resolves.toBe("superseded");
      await expect(second).resolves.toBe("resumed");
      // A is disposed once, and only after C's commit retired it.
      await vi.waitFor(() => {
        const disposalsOfA = disposals.filter(({ receiver }) => receiver === installedA);
        expect(disposalsOfA).toHaveLength(1);
        expect(disposalsOfA[0]!.generation).toBeGreaterThan(beforeCommit);
      });
      expect(disposals.filter(({ receiver }) => receiver === provisionalB)).toHaveLength(1);
      expect(wasmState.imports).toEqual([recoveredSession]);
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", hostPersistenceId: "recovered-b", error: null });
    });

    it("a recovery's commit is seen whole once its synchronous block ends", async () => {
      await startInstalledHost();
      const installedRoomCode = useMultiplayerDraftStore.getState().roomCode;
      storeLocatorOf(recoveredHost);
      const held = holdAfterImport();
      let sawRecovered = false;
      let roomCodeAtCommit: string | null | undefined;
      const unsubscribe = useMultiplayerDraftStore.subscribe((state) => {
        if (sawRecovered || state.hostPersistenceId !== "recovered-b") return;
        sawRecovered = true;
        roomCodeAtCommit = state.roomCode;
      });
      try {
        const outcome = recover();
        await held.reached;
        // Pre-commit: B has not replaced A while import is still held.
        expect(sawRecovered).toBe(false);
        held.release();
        await expect(outcome).resolves.toBe("resumed");
        // Reach: a subscriber saw B installed with its room code atomically.
        expect(sawRecovered).toBe(true);
        expect(roomCodeAtCommit).toBe(recoveredHost.roomCode);
        // Reach: the installed host held a different code, so a notification that carried the old one fails here.
        expect(installedRoomCode).not.toBe(recoveredHost.roomCode);
      } finally {
        held.release();
        unsubscribe();
      }
    });
  });

  describe("the pod store's recovery of a saved host whose record carries a draft session", () => {
    const savedPod = {
      id: "recovered-b",
      roomCode: "BBBBB",
      kind: "Premier" as const,
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss" as const,
      podPolicy: "Competitive" as const,
      phase: "drafting" as const,
      pickCount: 0,
    };
    const savedAt = Date.now() - 60_000;
    const lifecycleOutcomes: string[] = [];
    const roomRequests: (string | undefined)[] = [];
    let roomGate: Promise<void> | null = null;
    let roomFailure: Error | null = null;
    let startFailure: Error | null = null;
    let lifecycleResume: ReturnType<typeof useMultiplayerDraftStore.getState>["resumeHostedDraft"];

    beforeEach(async () => {
      localStorage.clear();
      useDraftPodStore.getState().reset();
      wasmState.sessionJson = null;
      wasmState.imports.length = 0;
      wasmState.atImport = null;
      wasmState.importFailure = null;
      wasmState.afterImport = null;
      wasmState.importHook = null;
      wasmState.exportFailure = null;
      roomRequests.length = 0;
      roomGate = null;
      roomFailure = null;
      startFailure = null;
      checkRestorableSession.mockReturnValue({ type: "Admitted" });
      idbState.store.set("phase-draft-host:recovered-b", structuredClone(recoveredHost));
      installImportSpy();
      hostRoom.mockImplementation(async (_signal: AbortSignal | undefined, options: { preferredRoomCode?: string } = {}) => {
        roomRequests.push(options.preferredRoomCode);
        if (roomGate) await roomGate;
        if (roomFailure) throw roomFailure;
        const roomCode = options.preferredRoomCode ?? "ABCDE";
        return {
          roomCode,
          peerId: `host-${roomCode}`,
          peer: { destroy: vi.fn() } as never,
          onGuestConnected: vi.fn(() => {
            if (startFailure) throw startFailure;
            return vi.fn();
          }),
          destroy: vi.fn(),
        };
      });
      joinRoom.mockImplementation(async () => ({
        conn: { peer: "host-ABCDE" },
        peer: { id: "guest-peer", destroy: vi.fn() },
        closeConn: vi.fn(),
        destroyPeer: vi.fn(),
      }));
      // B's saved pod record, written one minute ago.
      saveActiveDraftPod({ ...savedPod, updatedAt: savedAt });
      lifecycleOutcomes.length = 0;
      lifecycleResume = useMultiplayerDraftStore.getState().resumeHostedDraft;
      useMultiplayerDraftStore.setState({
        resumeHostedDraft: async (attempt) => {
          const outcome = await lifecycleResume(attempt);
          lifecycleOutcomes.push(outcome);
          return outcome;
        },
      });
    });

    afterEach(() => {
      useMultiplayerDraftStore.setState({ resumeHostedDraft: lifecycleResume });
      useConnectivityStore.getState().setForcedOffline(false);
      vi.restoreAllMocks();
      localStorage.clear();
    });

    /** What a recovery failure records: its kind and the attempt that showed it. */
    const failureKeys = ["capture", "kind", "orchestrationGeneration", "routeToken"];

    /** What the pod page reads after a recovery on one route, and what the failure records. */
    function afterRecovery(routeToken: number) {
      const pod = useDraftPodStore.getState();
      const record = inspectActiveDraftPod();
      return {
        failureKind: pod.hostRecoveryFailure?.kind ?? null,
        failureCurrent: isHostedPodRecoveryFailureCurrent(pod.hostRecoveryFailure, routeToken),
        failureKeys: pod.hostRecoveryFailure ? Object.keys(pod.hostRecoveryFailure).sort() : null,
        configError: pod.configError,
        recordNames: record.type === "present" ? record.capture.id : record.type,
      };
    }

    it.each([
      [
        "the import rejects",
        () => {
          wasmState.importFailure = new Error("Invalid draft snapshot: restore refused");
        },
        "initializationFailure",
        DRAFT_RECOVERY_CONNECTION_ERROR,
      ],
      [
        "the import rejects as incompatible",
        () => {
          wasmState.importFailure = incompatibleRestore();
        },
        "incompatible",
        DRAFT_RECOVERY_INCOMPATIBLE_ERROR,
      ],
      [
        "the host start fails after the restore",
        () => {
          startFailure = new Error("Host start failed");
        },
        "initializationFailure",
        DRAFT_RECOVERY_CONNECTION_ERROR,
      ],
    ] as const)("reports a failure during restore, with its retry, when %s", async (_label, arrange, kind, configError) => {
      arrange();

      const outcome = await useDraftPodStore.getState().resumeHostedPod({ entry: "host", routeToken: 1 });

      // Reach: B's exact saved session reached the import.
      expect(wasmState.imports).toEqual([recoveredSession]);
      expect(outcome).toBe(kind);
      expect(lifecycleOutcomes).toEqual([kind]);
      expect(afterRecovery(1)).toEqual({
        failureKind: kind,
        failureCurrent: true,
        failureKeys,
        configError,
        recordNames: "recovered-b",
      });
      expect(useMultiplayerDraftStore.getState().hostPersistenceId).not.toBe("recovered-b");
      expect(idbState.store.has("phase-draft-host:recovered-b")).toBe(true);
      expect(idbState.deletes).not.toContain("phase-draft-host:recovered-b");
    });

    it("reports an offline recovery whose import rejects without a failure", async () => {
      wasmState.atImport = () => useConnectivityStore.getState().setForcedOffline(true);
      wasmState.importFailure = new Error("Invalid draft snapshot: restore refused");

      const outcome = await useDraftPodStore.getState().resumeHostedPod({ entry: "host", routeToken: 2 });

      // Reach: B's exact saved session reached the import.
      expect(wasmState.imports).toEqual([recoveredSession]);
      expect(outcome).toBe("offline");
      expect(lifecycleOutcomes).toEqual(["offline"]);
      expect(afterRecovery(2)).toEqual({
        failureKind: null,
        failureCurrent: false,
        failureKeys: null,
        configError: DRAFT_OFFLINE_ERROR,
        recordNames: "recovered-b",
      });
      expect(useMultiplayerDraftStore.getState().hostPersistenceId).not.toBe("recovered-b");
      expect(idbState.store.has("phase-draft-host:recovered-b")).toBe(true);
      expect(idbState.deletes).not.toContain("phase-draft-host:recovered-b");
    });

    it.each(["an installed host", "a held guest seat"] as const)("reports a failure during restore, with its retry, and keeps %s running and held", async (owner) => {
      let saveA: (() => Promise<void>) | null = null;
      if (owner === "an installed host") {
        ({ saveA } = await startInstalledHost());
      } else {
        await expect(useMultiplayerDraftStore.getState().joinDraft({
          kind: "new",
          roomCode: "ABCDE",
          displayName: "Alice",
        })).resolves.toEqual({ status: "opened" });
      }
      // Reach: the owner is installed.
      expect(useMultiplayerDraftStore.getState().role).toBe(owner === "an installed host" ? "host" : "guest");
      // Another tab records B's saved pod after the owner's own.
      saveActiveDraftPod({ ...savedPod, updatedAt: savedAt });
      wasmState.importFailure = new Error("Invalid draft snapshot: restore refused");

      const outcome = await useDraftPodStore.getState().resumeHostedPod({ entry: "host", routeToken: 3 });

      // Reach: B's exact saved session reached the import.
      expect(wasmState.imports).toEqual([recoveredSession]);
      expect(outcome).toBe("initializationFailure");
      expect(lifecycleOutcomes).toEqual(["initializationFailure"]);
      expect(afterRecovery(3)).toEqual({
        failureKind: "initializationFailure",
        failureCurrent: true,
        failureKeys,
        configError: DRAFT_RECOVERY_CONNECTION_ERROR,
        recordNames: "recovered-b",
      });
      expect(useMultiplayerDraftStore.getState().role).toBe(owner === "an installed host" ? "host" : "guest");
      expect(isDraftPodSessionHeld(useMultiplayerDraftStore.getState())).toBe(true);
      expect(idbState.store.has("phase-draft-host:recovered-b")).toBe(true);
      expect(idbState.deletes).not.toContain("phase-draft-host:recovered-b");
      if (saveA) {
        expect(useMultiplayerDraftStore.getState().hostPersistenceId).toBe("installed-owner");
        expect(wasmState.sessionJson).toBe(installedSession);
        await saveA();
        expect(savedUnder("installed-owner")).not.toContain(recoveredSession);
      }
    });

    it("resumes on the retry after a recovery failed during restore", async () => {
      wasmState.importFailure = new Error("Invalid draft snapshot: restore refused");
      const first = await useDraftPodStore.getState().resumeHostedPod({ entry: "host", routeToken: 4 });
      // Reach: B's exact saved session reached the import.
      expect(wasmState.imports).toEqual([recoveredSession]);
      expect(first).toBe("initializationFailure");
      const failure = useDraftPodStore.getState().hostRecoveryFailure;
      // Reach: the failure was current, and no setup was published, before the retry.
      expect(isHostedPodRecoveryFailureCurrent(failure, 4)).toBe(true);
      expect(useDraftPodStore.getState().config.setCode).toBe("");
      wasmState.importFailure = null;

      // The page retries on a new route token, naming the failure it shows.
      const outcome = await useDraftPodStore.getState().resumeHostedPod({
        routeToken: 5,
        expectedFailure: failure ?? undefined,
      });

      expect(outcome).toBe("resumed");
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", hostPersistenceId: "recovered-b" });
      expect(useDraftPodStore.getState()).toMatchObject({ hostRecoveryFailure: null, config: { setCode: "TST" } });
      expect(wasmState.imports).toEqual([recoveredSession, recoveredSession]);
    });

    it("a guest reconnect started during a recovery's peer allocation keeps the tab, and neither store records a failure", async () => {
      let releaseRoom!: () => void;
      roomGate = new Promise<void>((resolve) => {
        releaseRoom = registerHold(() => resolve());
      });
      const pending = useDraftPodStore.getState().resumeHostedPod({ entry: "host", routeToken: 7 });
      for (let turn = 0; turn < 50 && roomRequests.length === 0; turn++) {
        await new Promise((resolve) => setTimeout(resolve, 0));
      }
      // Reach: the recovery's peer was requested for B's room code.
      expect(roomRequests).toEqual(["BBBBB"]);

      joinRoom.mockImplementationOnce(async () => ({
        conn: { peer: "host-CCCCC" },
        peer: { id: "guest-peer", destroy: vi.fn() },
        closeConn: vi.fn(),
        destroyPeer: vi.fn(),
      }));
      await expect(useMultiplayerDraftStore.getState().joinDraft({
        kind: "reconnect",
        roomCode: "CCCCC",
        displayName: "Alice",
        hostPeerId: "host-CCCCC",
        draftToken: "seat-token",
      })).resolves.toEqual({ status: "opened" });
      releaseRoom();

      await expect(pending).resolves.toBe("superseded");
      expect(lifecycleOutcomes).toEqual(["superseded"]);
      expect(wasmState.imports).toEqual([]);
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "guest", error: null, guestRecoveryFailure: null });
      expect(useDraftPodStore.getState()).toMatchObject({ hostRecoveryFailure: null, configError: null });
    });

    it.each(["released", "rejected"] as const)("supersedes a recovery whose saved pod record is rewritten before commit, the peer then %s", async (end) => {
      let releaseRoom!: () => void;
      roomGate = new Promise<void>((resolve) => {
        releaseRoom = registerHold(() => resolve());
      });
      if (end === "rejected") roomFailure = new Error("Peer unavailable");
      const pending = useDraftPodStore.getState().resumeHostedPod({ entry: "host", routeToken: 6 });
      for (let turn = 0; turn < 50 && roomRequests.length === 0; turn++) {
        await new Promise((resolve) => setTimeout(resolve, 0));
      }
      // Reach: the peer was requested for B's room code.
      expect(roomRequests).toEqual(["BBBBB"]);

      // The same pod's record, written again with a later update time.
      saveActiveDraftPod({ ...savedPod, updatedAt: Date.now() });
      releaseRoom();
      const outcome = await pending;

      expect(outcome).toBe("superseded");
      expect(wasmState.imports).toEqual([]);
      expect(useDraftPodStore.getState().hostRecoveryFailure).toBeNull();
      expect(useMultiplayerDraftStore.getState().role).toBeNull();
    });
  });

  describe("owned installation transaction guarantees on both store paths", () => {
    beforeEach(() => {
      idbState.store.set("phase-draft-host:recovered-b", structuredClone(recoveredHost));
      installImportSpy();
    });

    afterEach(() => {
      vi.restoreAllMocks();
    });

    function recover(options: { isCurrent?: () => boolean; signal?: AbortSignal } = {}) {
      return useMultiplayerDraftStore.getState().resumeHostedDraft({
        config: {
          poolInput: recoveredHost.poolInput,
          kind: recoveredHost.kind,
          podSize: recoveredHost.podSize,
          hostDisplayName: recoveredHost.hostDisplayName,
          tournamentFormat: recoveredHost.tournamentFormat,
          podPolicy: recoveredHost.podPolicy,
          persistenceId: recoveredHost.persistenceId,
          preferredRoomCode: recoveredHost.roomCode,
          signal: options.signal,
          recovery: { session: recoveredHost },
        },
        isCurrent: options.isCurrent ?? (() => true),
        routeSignal: new AbortController().signal,
      });
    }

    it("hostDraft installs through the owned transaction and rolls back its locator when publication is superseded", async () => {
      saveActiveDraftPod({
        id: "other-tab-pod",
        roomCode: "DDDDD",
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Other Tab",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        phase: "lobby",
        pickCount: 0,
        updatedAt: Date.now() - 5_000,
      });
      const previous = inspectActiveDraftPod();
      expect(previous.type).toBe("present");
      const previousCapture = previous.type === "present" ? previous.capture : null;

      let installedDuringPrepare: boolean | null = null;
      const realPrepare = P2PDraftHost.prototype.prepareInstallation;
      const prepareSpy = vi.spyOn(P2PDraftHost.prototype, "prepareInstallation").mockImplementationOnce(
        async function (this: P2PDraftHost, lease, transfer, session) {
          installedDuringPrepare = useMultiplayerDraftStore.getState().phase === "lobby";
          const result = await realPrepare.call(this, lease, transfer, session);
          // External tab mutates ACTIVE_DRAFT_POD_KEY between enter() and publishDraftHostLocator().
          saveActiveDraftPod({
            id: "external-race",
            roomCode: "EEEEE",
            kind: "Premier",
            podSize: 8,
            hostDisplayName: "External",
            tournamentFormat: "Swiss",
            podPolicy: "Competitive",
            phase: "lobby",
            pickCount: 0,
            updatedAt: Date.now(),
          });
          return result;
        },
      );

      const failed = await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        persistenceId: "host-txn-pod",
      });

      expect(installedDuringPrepare).toBe(false);
      expect(failed).toMatchObject({ status: "failed", error: expect.stringContaining("Draft host locator changed") });
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", phase: "error" });
      expect(isDraftPodSessionHeld(useMultiplayerDraftStore.getState())).toBe(false);
      const afterRace = inspectActiveDraftPod();
      expect(afterRace).toMatchObject({ type: "present", capture: expect.objectContaining({ id: "external-race" }) });
      expect(previousCapture).not.toBeNull();
      // The declined attempt left no provisional record behind.
      expect(idbState.store.has("phase-draft-host:host-txn-pod")).toBe(false);

      // Paired positive leg: when publication is current, hostDraft commits atomically and owns storage.
      const opened = await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Committed Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        persistenceId: "host-txn-pod",
      });
      expect(opened).toEqual({ status: "opened" });
      const openedRoomCode = ((await hostRoom.mock.results.at(-1)!.value) as { roomCode: string }).roomCode;
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        role: "host",
        phase: "lobby",
        hostPersistenceId: "host-txn-pod",
        roomCode: openedRoomCode,
      });
      expect(inspectActiveDraftPod()).toMatchObject({
        type: "present",
        meta: expect.objectContaining({
          id: "host-txn-pod",
          roomCode: openedRoomCode,
          hostDisplayName: "Committed Host",
        }),
      });
      expect(idbState.store.get("phase-draft-host:host-txn-pod")).toMatchObject({ generation: 1 });

      // The installed owner holds the promoted record's stamp: its next write lands.
      const committedHost = prepareSpy.mock.contexts.at(-1) as P2PDraftHost;
      const owner = committedHost.installedStorageOwner!;
      await saveOwnedDraftHostSession(owner, { ...recoveredHost, persistenceId: "host-txn-pod", draftCode: "after-install" });
      expect(idbState.store.get("phase-draft-host:host-txn-pod")).toMatchObject({
        draftCode: "after-install",
        generation: 2,
      });
    });

    it("keeps a committed recovery installed and disposes its predecessor even when a post-commit subscriber throws", async () => {
      const initialized = vi.spyOn(DraftPodHostAdapter.prototype, "initialize");
      await startInstalledHost();
      storeLocatorOf(recoveredHost);
      const adapterA = initialized.mock.contexts[0] as DraftPodHostAdapter;
      const disposeSpy = vi.spyOn(adapterA, "dispose");
      const warnSpy = vi.spyOn(console, "warn").mockImplementation(() => {});
      let threw = false;
      const unsubscribe = useMultiplayerDraftStore.subscribe((state) => {
        if (!threw && state.hostPersistenceId === "recovered-b") {
          threw = true;
          throw new Error("subscriber boom");
        }
      });
      try {
        const outcome = await recover();
        expect(threw).toBe(true);
        expect(outcome).toBe("resumed");
        expect(useMultiplayerDraftStore.getState()).toMatchObject({
          role: "host",
          hostPersistenceId: "recovered-b",
          pickInteractionLocked: false,
        });
        await vi.waitFor(() => expect(disposeSpy).toHaveBeenCalledOnce());
      } finally {
        unsubscribe();
        warnSpy.mockRestore();
      }
    });

    it("locks pick/workspace interaction while a recovery quiesces a host predecessor and unlocks on successful compensation", async () => {
      const { hostA } = await startInstalledHost();
      const pickable = (id: string, name: string, number: string) => ({
        instance_id: id,
        name,
        set_code: "TST",
        collector_number: number,
        rarity: "common",
        colors: ["U"],
        cmc: 1,
        type_line: "Instant",
      });
      const cardA = pickable("card-a", "Opt", "1");
      const cardB = pickable("card-b", "Consider", "2");
      const cardC = pickable("card-c", "Preordain", "3");
      const draftingSession = JSON.stringify({
        status: "Drafting",
        pool: [],
        current_pack: [cardA, cardB, cardC],
      });
      const boundAdapter = Reflect.get(hostA, "boundAdapter") as DraftAdapter;
      await boundAdapter.importSession(draftingSession, 2);
      wasmState.imports.length = 0;
      useMultiplayerDraftStore.setState({
        phase: "drafting",
        view: makeDraftView({ status: "Drafting", pool: [], current_pack: [cardA, cardB, cardC] }) as never,
        workspaceState: { placements: {}, virtualBasics: [], boardGeometry: null } as never,
      });

      const order: string[] = [];
      const origQuiesce = hostA.quiesceInstallation.bind(hostA);
      vi.spyOn(hostA, "quiesceInstallation").mockImplementation(async () => {
        order.push("quiesce-entered");
        return origQuiesce();
      });

      /**
       * A recovery admitted behind one in-flight host pick: it must not
       * quiesce the host until that pick settles, and it is superseded while
       * its import is held, so the host is compensated.
       */
      async function recoverBehindPick(pickId: string, otherId: string) {
        order.length = 0;
        const roomRequests = hostRoom.mock.calls.length;
        let releasePick!: () => void;
        const pickEntered = new Promise<void>((resolve) => {
          const origSubmit = DraftPodHostAdapter.prototype.submitPick;
          vi.spyOn(DraftPodHostAdapter.prototype, "submitPick").mockImplementationOnce(async function (
            this: DraftPodHostAdapter,
            ids: string[],
          ) {
            resolve();
            await new Promise<void>((r) => { releasePick = r; });
            const view = await origSubmit.call(this, ids);
            order.push("pick-settled");
            return view;
          });
        });
        const held = holdAfterImport();
        let current = true;
        try {
          const inflightPick = useMultiplayerDraftStore.getState().submitPick(pickId, "deck");
          await pickEntered;
          const recovery = recover({ isCurrent: () => current });
          // Reach: the recovery has allocated its peer; that it is inside the installation wait is shown below, once the pick settles.
          await vi.waitFor(() => expect(hostRoom.mock.calls.length).toBe(roomRequests + 1));
          expect(order).toEqual([]);
          releasePick();
          await expect(inflightPick).resolves.toEqual({ status: "acknowledged" });
          // Reach: the settled pick left the lock set, which its cleanup does only when a host installation already holds the turn.
          expect(useMultiplayerDraftStore.getState().pickInteractionLocked).toBe(true);

          await held.reached;
          expect(order).toEqual(["pick-settled", "quiesce-entered"]);
          expect(useMultiplayerDraftStore.getState().pickInteractionLocked).toBe(true);
          await expect(useMultiplayerDraftStore.getState().submitPick(otherId, "deck"))
            .resolves.toEqual({ status: "ignored", reason: "busy" });

          current = false;
          held.release();
          await expect(recovery).resolves.toBe("superseded");
          expect(useMultiplayerDraftStore.getState().pickInteractionLocked).toBe(false);
        } finally {
          current = false;
          held.release();
          releasePick?.();
        }
      }

      await recoverBehindPick("card-a", "card-b");
      await recoverBehindPick("card-b", "card-c");

      // Post-compensation pick succeeds, and the compensated host's own record carries every pick.
      await expect(useMultiplayerDraftStore.getState().submitPick("card-c", "deck"))
        .resolves.toEqual({ status: "acknowledged" });
      const persisted = savedUnder("installed-owner").at(-1);
      const poolOf = (json: string | null | undefined) =>
        (JSON.parse(json ?? "{}") as { pool?: Array<{ instance_id: string }> }).pool?.map((c) => c.instance_id);
      expect(poolOf(persisted)).toEqual(["card-a", "card-b", "card-c"]);
      expect(poolOf(wasmState.sessionJson)).toEqual(["card-a", "card-b", "card-c"]);
      expect(useMultiplayerDraftStore.getState().view?.pool.map((c) => c.instance_id)).toEqual(["card-a", "card-b", "card-c"]);

      // A card that is in no pack is refused by the engine, and nothing about the pool changes.
      const sessionBefore = wasmState.sessionJson;
      await expect(useMultiplayerDraftStore.getState().submitPick("card-z", "deck"))
        .resolves.toEqual({ status: "rejected", reason: "adapter" });
      expect(wasmState.sessionJson).toBe(sessionBefore);
      expect(poolOf(wasmState.sessionJson)).toEqual(["card-a", "card-b", "card-c"]);
      expect(poolOf(savedUnder("installed-owner").at(-1))).toEqual(["card-a", "card-b", "card-c"]);
      expect(useMultiplayerDraftStore.getState().view?.pool.map((c) => c.instance_id)).toEqual(["card-a", "card-b", "card-c"]);
    });

    it("does not deadlock resumeHostedDraft or leave when a guest predecessor has an unacknowledged pick", async () => {
      joinRoom.mockResolvedValue({
        conn: { peer: "host-GUEST" },
        peer: { id: "guest-peer", destroy: vi.fn() },
        closeConn: vi.fn(),
        destroyPeer: vi.fn(),
      });
      await expect(useMultiplayerDraftStore.getState().joinDraft({
        kind: "new",
        roomCode: "GUEST",
        displayName: "Alice",
      })).resolves.toEqual({ status: "opened" });

      const packCard = {
        instance_id: "guest-card-1",
        name: "Opt",
        set_code: "TST",
        collector_number: "1",
        rarity: "common",
        colors: ["U"],
        cmc: 1,
        type_line: "Instant",
      };
      const guestView = makeDraftView({ status: "Drafting", pool: [], current_pack: [packCard] });
      useMultiplayerDraftStore.setState({
        phase: "drafting",
        view: guestView as never,
        workspaceState: { placements: {}, virtualBasics: [], boardGeometry: null } as never,
      });

      // Unacknowledged guest pick remains parked on pendingGuestPick.
      const unackedPick = useMultiplayerDraftStore.getState().submitPick("guest-card-1", "deck");
      await vi.waitFor(() => expect(guestState.submitPick).toHaveBeenCalledOnce());
      expect(useMultiplayerDraftStore.getState().pickInteractionLocked).toBe(true);

      // Failed recovery completes without waiting on pendingGuestPick and preserves the guest's pick lock.
      storeLocatorOf(recoveredHost);
      wasmState.importFailure = new Error("restore failed");
      await expect(recover()).resolves.toBe("initializationFailure");
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        role: "guest",
        pickInteractionLocked: true,
      });

      // Leave during a held recovery beside the unacknowledged guest pick also does not deadlock.
      wasmState.importFailure = null;
      const heldForLeave = holdAfterImport();
      const heldRecovery = recover();
      await heldForLeave.reached;
      const leaving = useMultiplayerDraftStore.getState().leave(true);
      heldForLeave.release();
      await expect(heldRecovery).resolves.toBe("superseded");
      await expect(leaving).resolves.toBeUndefined();
      await expect(unackedPick).resolves.toEqual({ status: "ignored", reason: "stale" });

      // Succeeding recovery beside a fresh unacknowledged guest pick cancels pendingGuestPick and commits.
      await expect(useMultiplayerDraftStore.getState().joinDraft({
        kind: "new",
        roomCode: "GUEST",
        displayName: "Alice",
      })).resolves.toEqual({ status: "opened" });
      useMultiplayerDraftStore.setState({
        phase: "drafting",
        view: guestView as never,
        workspaceState: { placements: {}, virtualBasics: [], boardGeometry: null } as never,
      });
      wasmState.afterImport = null;
      const unackedPick2 = useMultiplayerDraftStore.getState().submitPick("guest-card-1", "deck");
      await vi.waitFor(() => expect(guestState.submitPick).toHaveBeenCalledTimes(2));

      await expect(recover()).resolves.toBe("resumed");
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        role: "host",
        hostPersistenceId: "recovered-b",
        pickInteractionLocked: false,
      });
      await expect(unackedPick2).resolves.toEqual({ status: "ignored", reason: "stale" });
    });

    it("leave beside an installed host waits for an in-flight recovery transaction to compensate before disposing the host", async () => {
      const initialized = vi.spyOn(DraftPodHostAdapter.prototype, "initialize");
      await startInstalledHost();
      const adapterA = initialized.mock.contexts[0] as DraftPodHostAdapter;
      const order: string[] = [];
      const origDisposeA = adapterA.dispose.bind(adapterA);
      vi.spyOn(adapterA, "dispose").mockImplementation(async (opts) => {
        order.push("dispose-host-A");
        return origDisposeA(opts);
      });

      const held = holdAfterImport();
      const recovering = recover();
      await held.reached;

      const leaving = useMultiplayerDraftStore.getState().leave(false);
      await Promise.resolve();
      await Promise.resolve();
      expect(order).toEqual([]);

      held.release();
      await expect(recovering).resolves.toBe("superseded");
      order.push("rollback-settled");
      await expect(leaving).resolves.toBeUndefined();

      // dispose-host-A ran only after B rolled back; assert exact order using resumeInstallation.
      expect(order).toContain("dispose-host-A");
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle" });
      expect(idbState.store.has("phase-draft-host:installed-owner")).toBe(false);
      expect(inspectActiveDraftPod()).toEqual({ type: "absent" });
    });

    it("orders host predecessor resume ahead of leave disposal when leave waits on hostInstallationSettlement", async () => {
      const initialized = vi.spyOn(DraftPodHostAdapter.prototype, "initialize");
      const { hostA } = await startInstalledHost();
      const adapterA = initialized.mock.contexts[0] as DraftPodHostAdapter;
      const order: string[] = [];
      const origResume = hostA.resumeInstallation.bind(hostA);
      vi.spyOn(hostA, "resumeInstallation").mockImplementation((owner, engineOwner) => {
        origResume(owner, engineOwner);
        order.push("rollback-settled");
      });
      const origDisposeA = adapterA.dispose.bind(adapterA);
      vi.spyOn(adapterA, "dispose").mockImplementation(async (opts) => {
        order.push("dispose-host-A");
        return origDisposeA(opts);
      });

      const held = holdAfterImport();
      const recovering = recover();
      await held.reached;

      const leaving = useMultiplayerDraftStore.getState().leave(false);
      await Promise.resolve();
      await Promise.resolve();
      expect(order).toEqual([]);

      held.release();
      await expect(recovering).resolves.toBe("superseded");
      await expect(leaving).resolves.toBeUndefined();

      expect(order).toEqual(["rollback-settled", "dispose-host-A"]);
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle" });
    });

    it.each(["hostDraft", "joinDraft"] as const)(
      "a retire-first %s waits for an in-flight recovery transaction to compensate without wiping the predecessor on abort",
      async (startKind) => {
        joinRoom.mockResolvedValue({
          conn: { peer: "host-NEW" },
          peer: { id: "guest-peer", destroy: vi.fn() },
          closeConn: vi.fn(),
          destroyPeer: vi.fn(),
        });
        await startInstalledHost();
        const held = holdAfterImport();
        const recovering = recover();
        await held.reached;

        const controller = new AbortController();
        const waitingStart = startKind === "hostDraft"
          ? useMultiplayerDraftStore.getState().hostDraft({
              poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
              kind: "Premier",
              podSize: 8,
              hostDisplayName: "Aborted Start",
              tournamentFormat: "Swiss",
              podPolicy: "Competitive",
              persistenceId: "aborted-start",
              signal: controller.signal,
            })
          : useMultiplayerDraftStore.getState().joinDraft({
              kind: "new",
              roomCode: "NEWWW",
              displayName: "Guest",
              signal: controller.signal,
            });
        await Promise.resolve();
        controller.abort();

        held.release();
        await expect(recovering).resolves.toBe("superseded");
        await expect(waitingStart).resolves.toEqual({ status: "superseded" });

        // Predecessor A was never detached or wiped.
        expect(useMultiplayerDraftStore.getState()).toMatchObject({
          role: "host",
          hostPersistenceId: "installed-owner",
          pickInteractionLocked: false,
        });
        expect(isDraftPodSessionHeld(useMultiplayerDraftStore.getState())).toBe(true);

        // Positive leg: a non-aborted retire-first start waits and opens cleanly.
        const held2 = holdAfterImport();
        const recovering2 = recover();
        await held2.reached;
        const openingStart = startKind === "hostDraft"
          ? useMultiplayerDraftStore.getState().hostDraft({
              poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
              kind: "Premier",
              podSize: 8,
              hostDisplayName: "Opened Start",
              tournamentFormat: "Swiss",
              podPolicy: "Competitive",
              persistenceId: "opened-start",
            })
          : useMultiplayerDraftStore.getState().joinDraft({
              kind: "new",
              roomCode: "NEWWW",
              displayName: "Guest",
            });
        held2.release();
        await expect(recovering2).resolves.toBe("superseded");
        await expect(openingStart).resolves.toEqual({ status: "opened" });
        expect(useMultiplayerDraftStore.getState().role).toBe(startKind === "hostDraft" ? "host" : "guest");
      },
    );

    it.each(["hostDraft", "joinDraft"] as const)(
      "a newer %s started while leave waits on hostInstallationSettlement wakes the older leave and opens cleanly",
      async (startKind) => {
        joinRoom.mockResolvedValue({
          conn: { peer: "host-WAKE" },
          peer: { id: "guest-peer", destroy: vi.fn() },
          closeConn: vi.fn(),
          destroyPeer: vi.fn(),
        });
        await startInstalledHost();
        const held = holdAfterImport();
        const recovering = recover();
        await held.reached;

        const leaving = useMultiplayerDraftStore.getState().leave(false);
        const genDuringLeave = currentDraftOwnerGeneration();

        const newerStart = startKind === "hostDraft"
          ? useMultiplayerDraftStore.getState().hostDraft({
              poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
              kind: "Premier",
              podSize: 8,
              hostDisplayName: "Waker Host",
              tournamentFormat: "Swiss",
              podPolicy: "Competitive",
              persistenceId: "waker-host",
            })
          : useMultiplayerDraftStore.getState().joinDraft({
              kind: "new",
              roomCode: "WAKER",
              displayName: "Guest",
            });
        // Synchronous advanceDraftAdapterEpoch("replaced") moved draftOwnerGeneration before hostInstallationSettlement resolved.
        expect(currentDraftOwnerGeneration()).toBe(genDuringLeave + 1);

        // Older leave wakes immediately without waiting for held.release() and exits cleanly.
        await expect(leaving).resolves.toBeUndefined();

        held.release();
        await expect(recovering).resolves.toBe("superseded");
        await expect(newerStart).resolves.toEqual({ status: "opened" });
        if (startKind === "hostDraft") {
          expect(useMultiplayerDraftStore.getState()).toMatchObject({
            role: "host",
            hostPersistenceId: "waker-host",
          });
        } else {
          expect(useMultiplayerDraftStore.getState()).toMatchObject({
            role: "guest",
          });
        }
      },
    );

    const blockedOwnerResume = (id: string) => ({
      config: {
        poolInput: recoveredHost.poolInput,
        kind: recoveredHost.kind,
        podSize: recoveredHost.podSize,
        hostDisplayName: recoveredHost.hostDisplayName,
        tournamentFormat: recoveredHost.tournamentFormat,
        podPolicy: recoveredHost.podPolicy,
        persistenceId: id,
        preferredRoomCode: recoveredHost.roomCode,
        recovery: { session: { ...recoveredHost, persistenceId: id } },
      },
      isCurrent: () => true,
      routeSignal: new AbortController().signal,
    });

    // Installs a host owner over the recovered-host harness.
    async function installOwner() {
      vi.resetModules();
      const storeMod = await import("../multiplayerDraftStore");
      const hostMod = await import("../../adapter/p2p-draft-host");
      const store = storeMod.useMultiplayerDraftStore;
      idbState.store.clear();
      idbState.writes.length = 0;
      idbState.deletes.length = 0;
      idbState.store.set("phase-draft-host:recovered-b", structuredClone(recoveredHost));
      wasmState.sessionJson = null;
      wasmState.imports.length = 0;
      wasmState.importFailure = null;
      wasmState.afterImport = null;
      wasmState.importHook = null;
      checkRestorableSession.mockReturnValue({ type: "Admitted" });
      const started = vi.spyOn(hostMod.P2PDraftHost.prototype, "prepareInstallation");
      await expect(store.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        persistenceId: "installed-owner",
      })).resolves.toEqual({ status: "opened" });
      const hostA = started.mock.contexts[0] as InstanceType<typeof hostMod.P2PDraftHost>;
      const boundAdapter = Reflect.get(hostA, "boundAdapter") as DraftAdapter;
      await boundAdapter.importSession(installedSession, 2);
      Reflect.set(hostA, "draftStarted", true);
      await (Reflect.get(hostA, "persistSessionStrict") as () => Promise<void>).call(hostA);
      return { store, hostMod, hostA };
    }

    // Fails a replacement's compensation so the installed owner's host has its
    // installation blocked while it stays installed.
    async function blockInstalledOwner(arrange?: (installed: Awaited<ReturnType<typeof installOwner>>) => void) {
      const installed = await installOwner();
      arrange?.(installed);
      const { store } = installed;
      let restoreFailed = false;
      wasmState.importHook = (json, _difficulty, fallback) => {
        if (json === installedSession && !restoreFailed) {
          restoreFailed = true;
          throw new Error("engine restore corrupted");
        }
        return fallback();
      };
      hostRoom.mockImplementationOnce(async () => ({
        roomCode: "BBBBB",
        peerId: "host-BBBBB-block",
        peer: { destroy: vi.fn() } as never,
        onGuestConnected: vi.fn(() => {
          throw new Error("subscribe failed after import");
        }),
        destroy: vi.fn(),
      }));
      const outcome = await store.getState().resumeHostedDraft(blockedOwnerResume("recovered-b"));
      expect(restoreFailed).toBe(true);
      expect(outcome).toBe("initializationFailure");
      expect(store.getState()).toMatchObject({ role: "host", hostPersistenceId: "installed-owner", pickInteractionLocked: true });
      return installed;
    }

    // A write finds the owner race lost: the host's result is blocked while its
    // installation stays installed.
    async function loseStorageAuthority(arrange?: (installed: Awaited<ReturnType<typeof installOwner>>) => void) {
      const installed = await installOwner();
      arrange?.(installed);
      idbState.setHook = async () => {
        throw Object.assign(new Error("record lost"), { name: "DraftHostRecordConflictError" });
      };
      await expect(
        (Reflect.get(installed.hostA, "persistSessionStrict") as () => Promise<void>).call(installed.hostA),
      ).rejects.toThrow("record lost");
      idbState.setHook = null;
      expect(Reflect.get(installed.hostA, "resultState")).toMatchObject({ kind: "blocked" });
      return installed;
    }

    // The page's saved-host entry, as DraftPodPage calls it, against the
    // installed owner of the saved pod the locator names: refused, with the
    // recovery failure the page shows and retries, and nothing written.
    async function expectSavedHostEntryRefused(store: typeof useMultiplayerDraftStore, routeToken: number) {
      const podMod = await import("../draftPodStore");
      const pod = podMod.useDraftPodStore;
      expect(inspectActiveDraftPod()).toMatchObject({ type: "present", capture: { id: "installed-owner" } });
      const writesBefore = idbState.writes.length;
      await expect(pod.getState().resumeHostedPod({ entry: "host", routeToken })).resolves.toBe("initializationFailure");
      const failure = pod.getState().hostRecoveryFailure;
      expect(failure).toMatchObject({ kind: "initializationFailure", routeToken });
      expect(podMod.isHostedPodRecoveryFailureCurrent(failure, routeToken)).toBe(true);
      expect(pod.getState().configError).toBe(DRAFT_RECOVERY_CONNECTION_ERROR);
      // The failure's retry reads the same refusal.
      await expect(pod.getState().resumeHostedPod({ routeToken: routeToken + 1, expectedFailure: failure! }))
        .resolves.toBe("initializationFailure");
      expect(podMod.isHostedPodRecoveryFailureCurrent(pod.getState().hostRecoveryFailure, routeToken + 1)).toBe(true);
      expect(idbState.writes.length).toBe(writesBefore);
      // The blocked owner stays installed, and reads as held at the failure's exit.
      expect(store.getState()).toMatchObject({ role: "host", hostPersistenceId: "installed-owner" });
      expect(podMod.isDraftPodSessionHeld(store.getState())).toBe(true);
    }

    it("leaves a blocked installed owner without ending its draft, deleting its record, or touching its locator, and repeats", async () => {
      try {
        const { store, hostMod } = await blockInstalledOwner();
        await expectSavedHostEntryRefused(store, 40);
        const terminate = vi.spyOn(hostMod.P2PDraftHost.prototype, "terminateDraft");
        const locatorBefore = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
        idbState.deletes.length = 0;
        await expect(store.getState().leave(false)).resolves.toBeUndefined();
        expect(terminate).not.toHaveBeenCalled();
        expect(idbState.store.has("phase-draft-host:installed-owner")).toBe(true);
        expect(idbState.deletes.filter((key) => String(key).includes("installed-owner"))).toEqual([]);
        expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(locatorBefore);
        expect(store.getState()).toMatchObject({ role: null, phase: "idle", pickInteractionLocked: false });
        await expect(store.getState().leave(false)).resolves.toBeUndefined();
        expect(terminate).not.toHaveBeenCalled();
        expect(idbState.store.has("phase-draft-host:installed-owner")).toBe(true);
        wasmState.importHook = null;
        const refused = await store.getState().hostDraft({
          poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
          kind: "Premier",
          podSize: 8,
          hostDisplayName: "After Block",
          tournamentFormat: "Swiss",
          podPolicy: "Competitive",
          persistenceId: "after-block",
        });
        expect(refused).toMatchObject({ status: "failed" });
        expect(String(refused.status === "failed" ? refused.error : "")).toMatch(
          /Draft engine authority blocked|Draft engine installation is not ready/,
        );
      } finally {
        idbState.setHook = null;
        wasmState.importHook = null;
        vi.resetModules();
      }
    });

    it("refuses a same-owner resume while the installed owner is blocked, with and without a reset in between", async () => {
      try {
        const { store } = await blockInstalledOwner();
        await expect(store.getState().resumeHostedDraft(blockedOwnerResume("installed-owner"))).resolves.toBe("initializationFailure");
        // The page-facing entry reads the same predicate.
        await expectSavedHostEntryRefused(store, 50);
        // The lock is read through the store's own blocked predicate: a pick is ignored as busy.
        await expect(store.getState().submitPick("")).resolves.toMatchObject({ status: "ignored", reason: "busy" });
        store.getState().reset();
        await expect(store.getState().resumeHostedDraft(blockedOwnerResume("installed-owner"))).resolves.toBe("initializationFailure");
      } finally {
        wasmState.importHook = null;
        vi.resetModules();
      }
    });

    it("keeps refusing the same owner after a blocked Leave and a reset, because the engine itself stays blocked", async () => {
      try {
        const { store } = await blockInstalledOwner();
        await expect(store.getState().leave(false)).resolves.toBeUndefined();
        store.getState().reset();
        expect(store.getState()).toMatchObject({ role: null, pickInteractionLocked: false });
        await expect(store.getState().resumeHostedDraft(blockedOwnerResume("installed-owner"))).resolves.toBe("initializationFailure");
        // The cause is the blocked engine, not a leftover owner: a new host is refused the same way.
        wasmState.importHook = null;
        const refused = await store.getState().hostDraft({
          poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
          kind: "Premier", podSize: 8, hostDisplayName: "Again", tournamentFormat: "Swiss",
          podPolicy: "Competitive", persistenceId: "again",
        });
        expect(refused).toMatchObject({ status: "failed", error: "Draft engine authority blocked" });
      } finally {
        wasmState.importHook = null;
        vi.resetModules();
      }
    });

    it("treats a host whose write found its storage authority lost as blocked: Leave keeps the record, the lock and the resume refuse", async () => {
      try {
        const { store } = await loseStorageAuthority();
        await expect(store.getState().submitPick("")).resolves.toMatchObject({ status: "ignored", reason: "busy" });
        await expect(store.getState().resumeHostedDraft(blockedOwnerResume("installed-owner"))).resolves.toBe("initializationFailure");
        await expectSavedHostEntryRefused(store, 60);
        const locatorBefore = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
        idbState.deletes.length = 0;
        await expect(store.getState().leave(false)).resolves.toBeUndefined();
        expect(idbState.store.has("phase-draft-host:installed-owner")).toBe(true);
        expect(idbState.deletes.filter((key) => String(key).includes("installed-owner"))).toEqual([]);
        expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(locatorBefore);
        expect(store.getState().role).toBeNull();
      } finally {
        idbState.setHook = null;
        wasmState.importHook = null;
        vi.resetModules();
      }
    });

    it("clears an ownerless block when its draft is left, so a later pick reads the ordinary refusal", async () => {
      try {
        vi.resetModules();
        const ownerlessStoreMod = await import("../multiplayerDraftStore");
        const ownerless = ownerlessStoreMod.useMultiplayerDraftStore;
        idbState.store.clear();
        idbState.store.set("phase-draft-host:recovered-b", structuredClone(recoveredHost));
        wasmState.sessionJson = null;
        wasmState.importHook = null;
        storeLocatorOf(recoveredHost);
        const originalSetItem = localStorage.setItem.bind(localStorage);
        const publishThrows = vi.spyOn(localStorage, "setItem").mockImplementation((key: string, value: string) => {
          originalSetItem(key, value);
          if (key === ACTIVE_DRAFT_POD_KEY) throw new Error("locator quota after write");
        });
        const keepLocator = vi.spyOn(localStorage, "removeItem").mockImplementation(() => {});
        try {
          await expect(ownerless.getState().resumeHostedDraft(blockedOwnerResume("recovered-b"))).resolves.toBe("initializationFailure");
          await expect(ownerless.getState().submitPick("")).resolves.toMatchObject({ status: "ignored", reason: "busy" });
          // Leave is the exit here: no reset has run.
          await expect(ownerless.getState().leave(false)).resolves.toBeUndefined();
          expect(ownerless.getState().pickInteractionLocked).toBe(false);
          await expect(ownerless.getState().submitPick("")).resolves.toMatchObject({ status: "rejected", reason: "invalid-request" });
        } finally {
          keepLocator.mockRestore();
          publishThrows.mockRestore();
        }
      } finally {
        wasmState.importHook = null;
        vi.resetModules();
      }
    });

    it("still resumes an installed owner that is not blocked (reach control)", async () => {
      try {
        vi.resetModules();
        const storeMod = await import("../multiplayerDraftStore");
        const store = storeMod.useMultiplayerDraftStore;
        idbState.store.clear();
        wasmState.importHook = null;
        checkRestorableSession.mockReturnValue({ type: "Admitted" });
        await expect(store.getState().hostDraft({
          poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
          kind: "Premier", podSize: 8, hostDisplayName: "Host", tournamentFormat: "Swiss",
          podPolicy: "Competitive", persistenceId: "installed-owner",
        })).resolves.toEqual({ status: "opened" });
        await expect(store.getState().resumeHostedDraft(blockedOwnerResume("installed-owner"))).resolves.toBe("resumed");
        const pod = (await import("../draftPodStore")).useDraftPodStore;
        await expect(pod.getState().resumeHostedPod({ entry: "host", routeToken: 70 })).resolves.toBe("resumed");
        expect(pod.getState().hostRecoveryFailure).toBeNull();
      } finally {
        vi.resetModules();
      }
    });

    /** A Bo1 room launch for the host's own seat, as a pairing's match launch carries it. */
    function hostRoomLaunch(binding = {
      podId: "installed-owner", matchId: "r1-t0", round: 1, sessionKey: crypto.randomUUID(),
      lease: crypto.randomUUID(), nonce: crypto.randomUUID(), revision: 0, matchAuthoritySeat: 0,
    }) {
      const deck = { main_deck: Array<string>(40).fill("Forest"), sideboard: [], commander: [] };
      return {
        type: "HumanHost" as const, matchId: "r1-t0", round: 1, localSeat: 0, opponentSeat: 1,
        matchRoomCode: "MATCH", matchHostPeerId: "phase2-MATCH", opponentName: "Opponent",
        matchConfig: { match_type: "Bo1" as const }, binding,
        deckPayload: { player: deck, opponent: deck, ai_decks: [] },
        roomAdmission: {
          binding: {
            route: "OrdinaryLimited" as const, match: binding, roomCode: "MATCH",
            lifetime: crypto.randomUUID(), minimumDeckSize: 40,
            hostEndpoint: { roomId: `draft-endpoint-${crypto.randomUUID()}`, proofKey: crypto.randomUUID() },
            gameToPod: [0, 1] as [number, number],
            podToGame: { 0: 0 as const, 1: 1 as const },
          },
          guestVerifier: crypto.randomUUID(),
          registrations: [null, null] as [null, null],
        },
      };
    }
    // The host's own seat receives its launch through the host's seat send.
    const launchToHostSeat = (launch: ReturnType<typeof hostRoomLaunch>) => (installed: Awaited<ReturnType<typeof installOwner>>) => {
      (Reflect.get(installed.hostA, "sendToSeat") as (seat: number, msg: unknown) => unknown)
        .call(installed.hostA, 0, { type: "draft_match_start", launch });
      expect(installed.store.getState()).toMatchObject({ phase: "matchInProgress", matchPairing: { matchId: launch.matchId } });
    };
    const roomRequests = (launch: ReturnType<typeof hostRoomLaunch>) => hostRoom.mock.calls
      .filter(([, options]) => (options as { preferredRoomCode?: string } | undefined)?.preferredRoomCode === launch.roomAdmission.binding.hostEndpoint.roomId);

    it.each([
      ["a failed replacement", blockInstalledOwner],
      ["a write that found its storage authority lost", loseStorageAuthority],
    ] as const)("opens no match room for a host blocked by %s, from Start Match or its match route", async (_cause, block) => {
      try {
        const launch = hostRoomLaunch();
        const { store } = await block(launchToHostSeat(launch));
        expect(store.getState().matchPairing).toMatchObject({ matchId: launch.matchId });
        await expect(store.getState().startMatch(new AbortController().signal)).resolves.toBeNull();
        await expect(store.getState().recoverDraftMatch(draftMatchGameId(launch), new AbortController().signal))
          .resolves.toEqual({ status: "unavailable" });
        expect(roomRequests(launch)).toEqual([]);
      } finally {
        idbState.setHook = null;
        wasmState.importHook = null;
        vi.resetModules();
      }
    });

    it.each(["startMatch", "recoverDraftMatch"] as const)("still opens the match room of a host that is not blocked through %s (reach control)", async (entry) => {
      try {
        const launch = hostRoomLaunch();
        const installed = await installOwner();
        launchToHostSeat(launch)(installed);
        const route = new AbortController();
        const opening = entry === "startMatch"
          ? installed.store.getState().startMatch(route.signal)
          : installed.store.getState().recoverDraftMatch(draftMatchGameId(launch), route.signal);
        await vi.waitFor(() => expect(roomRequests(launch)).toHaveLength(1));
        route.abort();
        await opening.catch(() => undefined);
      } finally {
        vi.resetModules();
      }
    });

    /**
     * Another context starts hosting `persistenceId` over the stored locator and
     * stops right after its real locator publication, before its record lands,
     * until `release` settles (never, by default).
     */
    async function stopHostInstallationAfterPublication(
      persistenceId: string,
      release: Promise<void> = new Promise<never>(() => {}),
    ) {
      vi.resetModules();
      let published = false;
      let hosting!: ReturnType<ReturnType<typeof useMultiplayerDraftStore.getState>["hostDraft"]>;
      vi.doMock("../../services/draftPersistence", async (importOriginal) => {
        const real = await importOriginal<typeof import("../../services/draftPersistence")>();
        return {
          ...real,
          publishDraftHostLocator: async (...args: Parameters<typeof real.publishDraftHostLocator>) => {
            await real.publishDraftHostLocator(...args);
            published = true;
            await release;
          },
        };
      });
      try {
        const other = (await import("../multiplayerDraftStore")).useMultiplayerDraftStore;
        hosting = other.getState().hostDraft({
          poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
          kind: "Premier", podSize: 8, hostDisplayName: "Other", tournamentFormat: "Swiss",
          podPolicy: "Competitive", persistenceId,
        });
        await vi.waitFor(() => expect(published).toBe(true), { timeout: 2000 });
      } finally {
        vi.doUnmock("../../services/draftPersistence");
      }
      expect(loadActiveDraftPod()?.id).toBe(persistenceId);
      expect(idbState.store.has(`phase-draft-host:${persistenceId}`)).toBe(false);
      return { hosting };
    }

    it.each(["intact", "left by a newer installation that stopped after publishing it"] as const)(
      "opens the committed pod's host from its match route behind a locator %s",
      async (locator) => {
        try {
          const launch = hostRoomLaunch();
          const installed = await installOwner();
          await (Reflect.get(installed.hostA, "sendMatchLaunch") as (seat: number, sent: unknown) => Promise<void>)
            .call(installed.hostA, 0, launch);
          expect(installed.store.getState()).toMatchObject({ phase: "matchInProgress", matchPairing: { matchId: launch.matchId } });
          const record = idbState.store.get("phase-draft-host:installed-owner") as PersistedDraftHostSession | undefined;
          expect(record?.matchLaunches?.some(({ seat, launch: saved }) =>
            seat === 0 && draftMatchGameId(saved) === draftMatchGameId(launch))).toBe(true);
          const ownerRoom = loadActiveDraftPod()?.roomCode;
          expect(ownerRoom).toEqual(expect.any(String));
          if (locator !== "intact") await stopHostInstallationAfterPublication("pod-B");

          vi.resetModules();
          const fresh = (await import("../multiplayerDraftStore")).useMultiplayerDraftStore;
          const podRoomRequests = () => hostRoom.mock.calls
            .filter(([, options]) => (options as { preferredRoomCode?: string } | undefined)?.preferredRoomCode === ownerRoom)
            .length;
          const before = podRoomRequests();
          const route = new AbortController();
          const opening = fresh.getState().recoverDraftMatch(draftMatchGameId(launch), route.signal);
          let settled = false;
          void opening.then(() => { settled = true; }, () => { settled = true; });
          await vi.waitFor(() => expect(podRoomRequests() > before || settled).toBe(true));
          // The route reached the committed pod's host with its own id and room.
          expect(podRoomRequests() - before).toBe(1);
          route.abort();
          await opening.catch(() => undefined);
        } finally {
          vi.doUnmock("../../services/draftPersistence");
          vi.resetModules();
        }
      },
    );

    it("keeps a newer pod's locator when a match route that resolved to the committed pod publishes after the newer record landed", async () => {
      const route = new AbortController();
      try {
        const installed = await installOwner();
        // The host binds its round-1 pairing (match authority seat 0) before it launches the match.
        const binding = (Reflect.get(installed.hostA, "matchBindingFor") as (
          pairing: { match_id: string; round: number },
          matchAuthoritySeat: number,
        ) => ReturnType<typeof hostRoomLaunch>["binding"]).call(installed.hostA, { match_id: "r1-t0", round: 1 }, 0);
        const launch = hostRoomLaunch(binding);
        await (Reflect.get(installed.hostA, "sendMatchLaunch") as (seat: number, sent: unknown) => Promise<void>)
          .call(installed.hostA, 0, launch);
        const record = idbState.store.get("phase-draft-host:installed-owner") as PersistedDraftHostSession | undefined;
        expect(record?.matchLaunches?.some(({ seat, launch: saved }) =>
          seat === 0 && draftMatchGameId(saved) === draftMatchGameId(launch))).toBe(true);
        expect(record?.matchBindings).toEqual([binding]);
        let releaseB!: () => void;
        await stopHostInstallationAfterPublication("pod-B", new Promise<void>((resolve) => { releaseB = resolve; }));

        vi.resetModules();
        let releaseResolution!: () => void;
        const resolutionHeld = new Promise<void>((resolve) => { releaseResolution = resolve; });
        let resolutions = 0;
        const publications: Array<{ next: string }> = [];
        let publicationSettled: unknown = null;
        let storedAfterPublication: string | undefined;
        vi.doMock("../../services/draftPersistence", async (importOriginal) => {
          const real = await importOriginal<typeof import("../../services/draftPersistence")>();
          return {
            ...real,
            resolveActiveDraftPod: async (...args: Parameters<typeof real.resolveActiveDraftPod>) => {
              const result = await real.resolveActiveDraftPod(...args);
              resolutions += 1;
              if (resolutions === 1) await resolutionHeld;
              return result;
            },
            publishDraftHostLocator: async (...args: Parameters<typeof real.publishDraftHostLocator>) => {
              publications.push(args[0]);
              try {
                await real.publishDraftHostLocator(...args);
                publicationSettled = "resolved";
              } catch (error) {
                publicationSettled = error;
                throw error;
              } finally {
                storedAfterPublication = real.loadActiveDraftPod()?.id;
              }
            },
          };
        });
        let matchRoute: typeof useMultiplayerDraftStore;
        try {
          matchRoute = (await import("../multiplayerDraftStore")).useMultiplayerDraftStore;
        } finally {
          vi.doUnmock("../../services/draftPersistence");
        }
        const recovering = matchRoute.getState().recoverDraftMatch(draftMatchGameId(launch), route.signal);
        await vi.waitFor(() => expect(resolutions).toBe(1));
        releaseB();
        await vi.waitFor(() => {
          expect(idbState.store.has("phase-draft-host:pod-B")).toBe(true);
          const stored = JSON.parse(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)!) as Record<string, unknown>;
          expect(stored.id).toBe("pod-B");
          expect(stored).not.toHaveProperty("predecessor");
        }, { timeout: 30_000 });
        releaseResolution();
        await vi.waitFor(() => expect(publicationSettled).not.toBeNull(), { timeout: 20_000 });

        // Reach: the route got past its launch check and reached its installation's publication.
        expect(publications).toHaveLength(1);
        expect((JSON.parse(publications[0]!.next) as { id: string }).id).toBe("installed-owner");
        expect(storedAfterPublication).toBe("pod-B");
        expect(publicationSettled).toMatchObject({ message: "Draft host locator changed" });
        await expect(recovering).resolves.toEqual({ status: "unavailable" });
        expect(loadActiveDraftPod()?.id).toBe("pod-B");

        vi.resetModules();
        const reader = await import("../draftPodStore");
        await expect(reader.useDraftPodStore.getState().resumeHostedPod({ entry: "host", routeToken: 1 }))
          .resolves.toBe("resumed");
        expect((await import("../multiplayerDraftStore")).useMultiplayerDraftStore.getState().hostPersistenceId)
          .toBe("pod-B");
      } finally {
        route.abort();
        vi.doUnmock("../../services/draftPersistence");
        vi.resetModules();
      }
    }, 60_000);

    it("keeps a newer pod's landing out of a match route's locator publication held after reading its record and the landing mark", async () => {
      const route = new AbortController();
      let releaseRead!: () => void;
      const readReleased = new Promise<void>((resolve) => { releaseRead = resolve; });
      let releaseB!: () => void;
      try {
        const installed = await installOwner();
        const binding = (Reflect.get(installed.hostA, "matchBindingFor") as (
          pairing: { match_id: string; round: number },
          matchAuthoritySeat: number,
        ) => ReturnType<typeof hostRoomLaunch>["binding"]).call(installed.hostA, { match_id: "r1-t0", round: 1 }, 0);
        const launch = hostRoomLaunch(binding);
        await (Reflect.get(installed.hostA, "sendMatchLaunch") as (seat: number, sent: unknown) => Promise<void>)
          .call(installed.hostA, 0, launch);
        const locks = new FifoWebLocks();
        Object.defineProperty(globalThis.navigator, "locks", { configurable: true, value: locks });
        const { hosting: hostingB } = await stopHostInstallationAfterPublication(
          "pod-B",
          new Promise<void>((resolve) => { releaseB = resolve; }),
        );
        let startedB: unknown = null;
        void hostingB.then((outcome) => { startedB = outcome; }, (error: unknown) => { startedB = error; });

        vi.resetModules();
        let heldReads = 0;
        const publications: Array<{ next: string }> = [];
        let publicationSettled: unknown = null;
        vi.doMock("../../services/draftPersistence", async (importOriginal) => {
          const real = await importOriginal<typeof import("../../services/draftPersistence")>();
          return {
            ...real,
            publishDraftHostLocator: async (...args: Parameters<typeof real.publishDraftHostLocator>) => {
              publications.push(args[0]);
              // The guarded resolution reads the newer pod's record and the
              // landing mark, then the committed pod's record: that last read waits.
              let armed = true;
              idbState.getHook = async (key, fallback) => {
                if (armed && key === "phase-draft-host:installed-owner") {
                  armed = false;
                  heldReads += 1;
                  await readReleased;
                }
                return fallback();
              };
              try {
                await real.publishDraftHostLocator(...args);
                publicationSettled = "resolved";
              } catch (error) {
                publicationSettled = error;
                throw error;
              }
            },
          };
        });
        let matchRoute: typeof useMultiplayerDraftStore;
        try {
          matchRoute = (await import("../multiplayerDraftStore")).useMultiplayerDraftStore;
        } finally {
          vi.doUnmock("../../services/draftPersistence");
        }
        const recovering = matchRoute.getState().recoverDraftMatch(draftMatchGameId(launch), route.signal);
        await vi.waitFor(() => expect(heldReads).toBe(1), { timeout: 20_000 });
        releaseB();
        await vi.waitFor(async () => {
          const { pending } = await locks.query();
          expect(pending.some(({ name }) => name === "phase-active-draft-pod")).toBe(true);
        }, { timeout: 20_000 });
        // While the route's step is held, the newer pod's record has not landed
        // and its start has not returned.
        expect(idbState.store.has("phase-draft-host:pod-B")).toBe(false);
        expect(startedB).toBeNull();
        releaseRead();
        await vi.waitFor(() => expect(publicationSettled).not.toBeNull(), { timeout: 20_000 });
        await vi.waitFor(() => expect(startedB).not.toBeNull(), { timeout: 20_000 });
        await recovering.catch(() => undefined);

        // Reach: the route published the committed pod over the newer pod's locator.
        expect(publications).toHaveLength(1);
        expect((JSON.parse(publications[0]!.next) as { id: string }).id).toBe("installed-owner");
        const stored = loadActiveDraftPod();
        const recordB = idbState.store.has("phase-draft-host:pod-B");
        expect(recordB).toBe(stored?.id === "pod-B");
        expect(stored?.id).toBe("installed-owner");
        expect(startedB).toMatchObject({ status: "failed" });

        idbState.getHook = null;
        vi.resetModules();
        const reader = await import("../draftPodStore");
        await expect(reader.useDraftPodStore.getState().resumeHostedPod({ entry: "host", routeToken: 1 }))
          .resolves.toBe("resumed");
        expect((await import("../multiplayerDraftStore")).useMultiplayerDraftStore.getState().hostPersistenceId)
          .toBe(stored?.id);
      } finally {
        releaseRead();
        releaseB?.();
        route.abort();
        idbState.getHook = null;
        Reflect.deleteProperty(globalThis.navigator, "locks");
        vi.doUnmock("../../services/draftPersistence");
        vi.resetModules();
      }
    }, 60_000);

    it("refuses the saved-host entry whose locator leads back to a blocked installed owner", async () => {
      try {
        const { store } = await blockInstalledOwner();
        const podMod = await import("../draftPodStore");
        const pod = podMod.useDraftPodStore;
        await stopHostInstallationAfterPublication("pod-B");
        const locatorBefore = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
        const writesBefore = idbState.writes.length;
        const checksBefore = checkRestorableSession.mock.calls.length;

        const outcome = await pod.getState().resumeHostedPod({ entry: "host", routeToken: 90 });

        expect(checkRestorableSession.mock.calls.length).toBe(checksBefore);
        expect(outcome).toBe("initializationFailure");
        expect(podMod.isHostedPodRecoveryFailureCurrent(pod.getState().hostRecoveryFailure, 90)).toBe(true);
        expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(locatorBefore);
        expect(idbState.writes.length).toBe(writesBefore);
        expect(store.getState()).toMatchObject({ role: "host", hostPersistenceId: "installed-owner" });
      } finally {
        wasmState.importHook = null;
        vi.doUnmock("../../services/draftPersistence");
        vi.resetModules();
      }
    });

    it("keeps a blocked installed owner blocked when reset runs without a prior Leave, and clears an ownerless block on reset", async () => {
      try {
        const { store } = await blockInstalledOwner();
        store.getState().reset();
        expect(store.getState().role).toBeNull();
        // The state flag is clear after reset; the readers still refuse, because the host stays blocked.
        expect(store.getState().pickInteractionLocked).toBe(false);
        await expect(store.getState().submitPick("")).resolves.toMatchObject({ status: "ignored", reason: "busy" });
        await expect(store.getState().resumeHostedDraft(blockedOwnerResume("installed-owner"))).resolves.toBe("initializationFailure");

        vi.resetModules();
        const ownerlessStoreMod = await import("../multiplayerDraftStore");
        const ownerless = ownerlessStoreMod.useMultiplayerDraftStore;
        idbState.store.clear();
        idbState.store.set("phase-draft-host:recovered-b", structuredClone(recoveredHost));
        wasmState.sessionJson = null;
        wasmState.importHook = null;
        storeLocatorOf(recoveredHost);
        const originalSetItem = localStorage.setItem.bind(localStorage);
        const publishThrows = vi.spyOn(localStorage, "setItem").mockImplementation((key: string, value: string) => {
          originalSetItem(key, value);
          if (key === ACTIVE_DRAFT_POD_KEY) throw new Error("locator quota after write");
        });
        const keepLocator = vi.spyOn(localStorage, "removeItem").mockImplementation(() => {});
        try {
          await expect(ownerless.getState().resumeHostedDraft(blockedOwnerResume("recovered-b"))).resolves.toBe("initializationFailure");
          expect(ownerless.getState().pickInteractionLocked).toBe(true);
          // Reset is the only exit here: no Leave has run.
          await expect(ownerless.getState().submitPick("")).resolves.toMatchObject({ status: "ignored", reason: "busy" });
          ownerless.getState().reset();
          expect(ownerless.getState().pickInteractionLocked).toBe(false);
          await expect(ownerless.getState().submitPick("")).resolves.toMatchObject({ status: "rejected", reason: "invalid-request" });
        } finally {
          keepLocator.mockRestore();
          publishThrows.mockRestore();
        }
      } finally {
        wasmState.importHook = null;
        vi.resetModules();
      }
    });

    it("holds an uncommitted P2P host pick behind durable persistence across export and storage failures and blocks on uncompensated rollback", async () => {
      const card0 = {
        instance_id: "card-0", name: "Opt", set_code: "TST", collector_number: "0",
        rarity: "common", colors: ["U"], cmc: 1, type_line: "Instant",
      };
      const card1 = {
        instance_id: "card-1", name: "Consider", set_code: "TST", collector_number: "1",
        rarity: "common", colors: ["U"], cmc: 1, type_line: "Instant",
      };
      const card2 = {
        instance_id: "card-2", name: "Ponder", set_code: "TST", collector_number: "2",
        rarity: "common", colors: ["U"], cmc: 1, type_line: "Sorcery",
      };

      const initialized = vi.spyOn(DraftPodHostAdapter.prototype, "initialize");
      const opened = await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 2,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Casual",
        persistenceId: "store-durability-pod",
      });
      expect(opened).toMatchObject({ status: "opened" });

      wasmMock.create_multiplayer_draft.mockImplementationOnce(() => {
        wasmState.sessionJson = JSON.stringify({
          status: "Drafting",
          pool: [],
          current_pack: [card0, card1, card2],
        });
        return { owner: 1, view: viewFromSessionJson(wasmState.sessionJson) };
      });
      await useMultiplayerDraftStore.getState().startDraft(true);

      const hostAdapter = initialized.mock.contexts[0] as DraftPodHostAdapter;
      const host = Reflect.get(hostAdapter, "host") as P2PDraftHost;

      // Positive control: a healthy pick writes to owned storage and updates the store view.
      await expect(useMultiplayerDraftStore.getState().submitPick("card-0", "deck"))
        .resolves.toEqual({ status: "acknowledged" });
      expect(useMultiplayerDraftStore.getState().view?.pool.map((c) => c.instance_id)).toEqual(["card-0"]);
      expect(idbState.store.has("phase-draft-host:store-durability-pod")).toBe(true);

      // Export failure: pick stays dirty, store view does NOT publish card-1, synchronous getter refuses.
      wasmMock.submit_pick_for_seat.mockClear();
      wasmState.submitPickHook = (_seat, _ids, fallback) => {
        wasmState.submitPickHook = null;
        const result = fallback();
        wasmState.exportFailure = new Error("export offline");
        return result;
      };
      await expect(useMultiplayerDraftStore.getState().submitPick("card-1", "deck"))
        .resolves.toEqual({ status: "rejected", reason: "adapter" });
      expect(wasmMock.submit_pick_for_seat).toHaveBeenCalledOnce();
      expect(useMultiplayerDraftStore.getState().view?.pool.map((c) => c.instance_id)).toEqual(["card-0"]);
      expect(() => host.isStarted).toThrow("awaiting durability");

      // Clearing exportFailure and reading host view flushes card-1 without re-reducing.
      wasmState.exportFailure = null;
      const recoveredAfterExport = await host.getHostView();
      await Reflect.get(host, "mutationQueue");
      expect(recoveredAfterExport.pool.map((c) => c.instance_id)).toEqual(["card-0", "card-1"]);
      expect(wasmMock.submit_pick_for_seat).toHaveBeenCalledOnce();
      expect(useMultiplayerDraftStore.getState().view?.pool.map((c) => c.instance_id)).toEqual(["card-0", "card-1"]);
      const savedAfterExport = idbState.store.get("phase-draft-host:store-durability-pod") as {
        draftSessionJson?: string;
      };
      expect(savedAfterExport.draftSessionJson).toContain("card-1");

      // Storage save failure: snapshot captured once, store view does NOT publish card-2 until retry.
      let blockWrites = false;
      let exportsAtRecoveredSave = -1;
      wasmState.submitPickHook = (_seat, _ids, fallback) => {
        wasmState.submitPickHook = null;
        wasmMock.export_multiplayer_session.mockClear();
        blockWrites = true;
        return fallback();
      };
      idbState.setHook = async (_key, _value, fallback) => {
        if (blockWrites) {
          throw new Error("storage offline");
        }
        if (exportsAtRecoveredSave === -1) {
          exportsAtRecoveredSave = wasmMock.export_multiplayer_session.mock.calls.length;
        }
        await fallback();
      };
      await expect(useMultiplayerDraftStore.getState().submitPick("card-2", "deck"))
        .resolves.toEqual({ status: "rejected", reason: "adapter" });
      await Reflect.get(host, "mutationQueue");
      expect(wasmMock.export_multiplayer_session).toHaveBeenCalledOnce();
      expect(useMultiplayerDraftStore.getState().view?.pool.map((c) => c.instance_id)).toEqual(["card-0", "card-1"]);

      blockWrites = false;
      const recoveredAfterSave = await host.getHostView();
      await Reflect.get(host, "mutationQueue");
      idbState.setHook = null;
      expect(recoveredAfterSave.pool.map((c) => c.instance_id)).toEqual(["card-0", "card-1", "card-2"]);
      expect(exportsAtRecoveredSave).toBe(1);
      expect(useMultiplayerDraftStore.getState().view?.pool.map((c) => c.instance_id)).toEqual(["card-0", "card-1", "card-2"]);

      // Uncompensated leave engine rollback transitions host to blocked and refuses reads & picks.
      const priv = host as unknown as {
        guestSessions: Map<number, unknown>;
        seatTokens: Map<number, string>;
        seatNames: Map<number, string>;
        handleGuestMessage: (seat: number, msg: unknown, session: unknown) => Promise<void>;
      };
      const guestSession = {
        onDisconnect: vi.fn(() => vi.fn()),
        send: vi.fn(async () => {}),
        close: vi.fn(),
      };
      priv.guestSessions.set(1, guestSession);
      priv.seatTokens.set(1, "seat-1-leave-token");
      priv.seatNames.set(1, "Guest");

      idbState.setHook = async () => {
        throw new Error("leave save failed");
      };
      wasmMock.set_seat_connected
        .mockImplementationOnce(() => viewFromSessionJson(wasmState.sessionJson))
        .mockImplementationOnce(() => {
          throw new Error("engine reconnect rollback failed");
        });

      await expect(priv.handleGuestMessage(1, {
        type: "draft_leave",
        draftProtocolVersion: 30,
        draftToken: "seat-1-leave-token",
      }, guestSession)).rejects.toThrow("leave save failed");

      idbState.setHook = null;
      await expect(host.getHostView()).rejects.toThrow("Leave engine compensation failed");
      await expect(useMultiplayerDraftStore.getState().submitPick("card-0", "deck"))
        .resolves.toEqual({ status: "ignored", reason: "busy" });
    });
  });

  describe("a recovery past its decision to install", () => {
    const hostKey = "phase-draft-host:recovered-b";

    beforeEach(() => {
      idbState.store.set(hostKey, structuredClone(recoveredHost));
      installImportSpy();
    });

    afterEach(() => {
      vi.restoreAllMocks();
    });

    /** Holds the promotion's write, which is the first write to the record. */
    function holdPromotionWrite() {
      let reached!: () => void;
      let release!: () => void;
      const entered = new Promise<void>((resolve) => { reached = resolve; });
      const gate = new Promise<void>((resolve) => { release = resolve; });
      idbState.setHook = async (key, _value, fallback) => {
        if (key === hostKey) {
          reached();
          await gate;
        }
        await fallback();
      };
      return { entered, release: registerHold(release) };
    }

    function recoverWith(options: {
      attempt?: AbortController;
      route?: AbortController;
      onCommitted?: () => void;
      isCurrent?: () => boolean;
      withoutRoute?: boolean;
    }) {
      const attempt = options.attempt ?? new AbortController();
      const route = options.route ?? new AbortController();
      const stored = storeLocatorOf(recoveredHost);
      const outcome = useMultiplayerDraftStore.getState().resumeHostedDraft({
        config: {
          poolInput: recoveredHost.poolInput,
          kind: recoveredHost.kind,
          podSize: recoveredHost.podSize,
          hostDisplayName: recoveredHost.hostDisplayName,
          tournamentFormat: recoveredHost.tournamentFormat,
          podPolicy: recoveredHost.podPolicy,
          persistenceId: recoveredHost.persistenceId,
          preferredRoomCode: recoveredHost.roomCode,
          signal: attempt.signal,
          recovery: { session: recoveredHost },
        },
        // As the pod store's: the attempt is current only until the recovery's
        // own locator has been published.
        isCurrent: options.isCurrent ?? (() => localStorage.getItem(ACTIVE_DRAFT_POD_KEY) === stored),
        ...(options.withoutRoute ? {} : { routeSignal: route.signal }),
        ...(options.onCommitted ? { onCommitted: options.onCommitted } : {}),
      });
      return { outcome, attempt, route };
    }

    const roomResult = async (index = 0) => (await hostRoom.mock.results[index]!.value) as { destroy: ReturnType<typeof vi.fn> };
    const idleState = { role: null, phase: "idle" } as const;

    it("resumes and leaves the host running when nothing arrives in the gap", async () => {
      const { entered, release } = holdPromotionWrite();
      const { outcome } = recoverWith({});
      await entered;
      release();
      await expect(outcome).resolves.toBe("resumed");
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", phase: "drafting" });
      expect((await roomResult()).destroy).not.toHaveBeenCalled();
      expect(idbState.store.get(hostKey)).toMatchObject({ generation: 1 });
    });

    it.each([
      ["route abort", "aborted"],
      ["attempt abort", "aborted"],
      ["leave", "superseded"],
      ["reset", "superseded"],
    ] as const)("ends the host it installs when a %s arrives after the decision and before the handover", async (trigger, expected) => {
      const adapterDispose = vi.spyOn(DraftPodHostAdapter.prototype, "dispose");
      const { entered, release } = holdPromotionWrite();
      const { outcome, attempt, route } = recoverWith({});
      await entered;
      // Nothing has torn the provisional host down in the gap.
      let leaving: Promise<void> | null = null;
      if (trigger === "route abort") route.abort();
      else if (trigger === "attempt abort") attempt.abort();
      else if (trigger === "reset") useMultiplayerDraftStore.getState().reset();
      else leaving = useMultiplayerDraftStore.getState().leave(true);
      await Promise.resolve();
      await Promise.resolve();
      expect((await roomResult()).destroy).not.toHaveBeenCalled();
      expect(adapterDispose).not.toHaveBeenCalled();

      release();
      await expect(outcome).resolves.toBe(expected);
      await leaving;
      expect(useMultiplayerDraftStore.getState()).toMatchObject(idleState);
      // The host was committed, so the record is the promoted one and the host is ended once.
      expect(idbState.store.get(hostKey)).toMatchObject({ generation: 1 });
      await vi.waitFor(async () => {
        expect((await roomResult()).destroy).toHaveBeenCalledTimes(1);
      });
    });

    it("ends the host a recovery installs when its attempt aborts in the gap and no route signal is held", async () => {
      // The shape `recoverDraftMatch` recovers with: an attempt signal alone, and
      // a currency that stays true after the recovery's locator is published.
      const { entered, release } = holdPromotionWrite();
      const { outcome, attempt } = recoverWith({ withoutRoute: true, isCurrent: () => true });
      await entered;
      attempt.abort();
      await Promise.resolve();
      await Promise.resolve();
      expect((await roomResult()).destroy).not.toHaveBeenCalled();

      release();
      await expect(outcome).resolves.toBe("aborted");
      expect(useMultiplayerDraftStore.getState()).toMatchObject(idleState);
      await vi.waitFor(async () => {
        expect((await roomResult()).destroy).toHaveBeenCalledTimes(1);
      });
    });

    it("still reports a left pod as ending when the start that overtook its Leave waits for a recovery's installation", async () => {
      const store = () => useMultiplayerDraftStore.getState();
      const pod = (persistenceId: string) => ({
        poolInput: { type: "Set" as const, data: { pools: [{ code: "TST" }], sequence: ["TST"] } }, kind: "Premier" as const,
        podSize: 8, hostDisplayName: "Host", tournamentFormat: "Swiss" as const, podPolicy: "Competitive" as const, persistenceId,
      });
      await store().hostDraft(pod("pod-a"));
      const left = structuredClone(idbState.store.get("phase-draft-host:pod-a")) as PersistedDraftHostSession;
      const { entered, release } = holdPromotionWrite();
      const { outcome } = recoverWith({ isCurrent: () => true });
      await entered;
      const leaving = store().leave(false);
      const replacement = store().hostDraft(pod("pod-c"));
      await leaving;

      // Reach: the overtaken Leave has settled and its pod is still the installed one.
      expect(store().hostPersistenceId).toBe("pod-a");
      expect(currentOwnerResumeOutcome()).toBe("ending");
      await expect(store().resumeHostedDraft({
        config: { ...pod("pod-a"), preferredRoomCode: left.roomCode, recovery: { session: left } }, isCurrent: () => true,
      })).resolves.toBe("ending");

      release();
      await outcome;
      await expect(replacement).resolves.toEqual({ status: "opened" });
      expect(store().hostPersistenceId).toBe("pod-c");
      expect(currentOwnerResumeOutcome()).toBe("resumed");
      await store().leave(true);
    });

    describe("a start that overtook a pod's Leave and gives up while it waits for a recovery's installation", () => {
      const LEFT = "phase-draft-host:pod-a";
      const store = () => useMultiplayerDraftStore.getState();
      const pod = (persistenceId: string, signal?: AbortSignal) => ({
        poolInput: { type: "Set" as const, data: { pools: [{ code: "TST" }], sequence: ["TST"] } }, kind: "Premier" as const,
        podSize: 8, hostDisplayName: "Host", tournamentFormat: "Swiss" as const, podPolicy: "Competitive" as const, persistenceId, signal,
      });
      const STARTS = [
        ["hostDraft", (signal: AbortSignal) => store().hostDraft(pod("pod-c", signal))],
        ["joinDraft", (signal: AbortSignal) => store().joinDraft({ kind: "new", roomCode: "OTHER", displayName: "Guest", signal })],
        ["joinNativeDraft", (signal: AbortSignal) => store().joinNativeDraft({
          endpoint: "ws://127.0.0.1:9374/ws", draftCode: "OTHER", displayName: "Guest", signal,
        })],
      ] as const;
      const GIVES_UP = [
        ["is cancelled", (start: AbortController) => start.abort(), { status: "superseded" }, null],
        ["goes offline", () => useConnectivityStore.getState().setForcedOffline(true), { status: "failed" }, DRAFT_OFFLINE_ERROR],
      ] as const;
      const flush = () => new Promise<void>((resolve) => { setTimeout(resolve, 0); });
      /** The left pod has ended. */
      const podEnded = () => vi.waitFor(() => expect(store()).toMatchObject(idleState));

      /** Holds a recovery at its second read of its record, which is before its decision to install. */
      function holdBeforeDecision() {
        let reached!: () => void;
        let release!: () => void;
        let reads = 0;
        const entered = new Promise<void>((resolve) => { reached = resolve; });
        const gate = new Promise<void>((resolve) => { release = registerHold(() => resolve()); });
        idbState.getHook = async (key, fallback) => {
          if (key === hostKey && ++reads === 2) {
            reached();
            await gate;
          }
          return fallback();
        };
        return { entered, release };
      }

      /** Pod A is installed, and recovery B holds its installation, by default after its decision to install. */
      async function recoveryBesidePod(hold: () => ReturnType<typeof holdPromotionWrite> = holdPromotionWrite) {
        await expect(store().hostDraft(pod("pod-a"))).resolves.toEqual({ status: "opened" });
        const held = hold();
        const { outcome } = recoverWith({ isCurrent: () => true });
        await held.entered;
        return { outcome, release: held.release };
      }

      afterEach(() => useConnectivityStore.getState().setForcedOffline(false));

      it.each(STARTS.flatMap(([entry, start]) => GIVES_UP.map(([moment, giveUp, settled, error]) => (
        { entry, start, moment, giveUp, settled, error }
      ))))("finishes the Leave when a $entry $moment", async ({ start, giveUp, settled, error }) => {
        const { outcome, release } = await recoveryBesidePod();
        const leaving = store().leave(false);
        const controller = new AbortController();
        const replacement = start(controller.signal);
        await leaving;
        await store().startDraft();
        // Reach: the left pod is installed and refused as closing while the start still waits.
        expect(store()).toMatchObject({ hostPersistenceId: "pod-a", error: DRAFT_ENDING_ERROR });

        giveUp(controller);
        release();
        await outcome;
        await expect(replacement).resolves.toMatchObject(settled);
        await podEnded();
        expect(store().error).toBe(error);
        expect(currentOwnerResumeOutcome()).toBe("resumed");
        expect((await roomResult(0)).destroy).toHaveBeenCalledOnce();

        // The recovery had landed, so the saved draft is its own, and opens. It
        // had also retired the left pod's host, which can then delete nothing.
        useConnectivityStore.getState().setForcedOffline(false);
        expect(loadActiveDraftPod()?.id).toBe(recoveredHost.persistenceId);
        expect(idbState.store.has(LEFT)).toBe(true);
        const saved = structuredClone(idbState.store.get(hostKey)) as PersistedDraftHostSession;
        await expect(store().resumeHostedDraft({
          config: { ...pod(saved.persistenceId), kind: saved.kind, podSize: saved.podSize, preferredRoomCode: saved.roomCode, recovery: { session: saved } },
          isCurrent: () => true,
        })).resolves.toBe("resumed");
        expect(store()).toMatchObject({ role: "host", hostPersistenceId: saved.persistenceId });
      });

      it("deletes the left pod's record when the recovery had not landed", async () => {
        const { outcome, release } = await recoveryBesidePod(holdBeforeDecision);
        const leaving = store().leave(false);
        const controller = new AbortController();
        const replacement = store().hostDraft(pod("pod-c", controller.signal));
        await leaving;
        controller.abort();
        expect(currentOwnerResumeOutcome()).toBe("ending");
        release();
        await expect(outcome).resolves.toBe("superseded");
        await expect(replacement).resolves.toEqual({ status: "superseded" });
        await podEnded();
        expect(idbState.store.has(LEFT)).toBe(false);
        expect(idbState.store.has("phase-draft-host:pod-c")).toBe(false);
        expect(idbState.store.has(hostKey)).toBe(true);
      });

      it("keeps the record when the overtaken Leave only set the pod down", async () => {
        const { outcome, release } = await recoveryBesidePod(holdBeforeDecision);
        const leaving = store().leave(true);
        const controller = new AbortController();
        const replacement = store().hostDraft(pod("pod-c", controller.signal));
        await leaving;
        controller.abort();
        release();
        await outcome;
        await replacement;
        await podEnded();
        expect(idbState.store.has(LEFT)).toBe(true);
      });

      it("waits for the later of two starts", async () => {
        const { outcome, release } = await recoveryBesidePod(holdBeforeDecision);
        const leaving = store().leave(false);
        const first = new AbortController();
        const superseded = store().hostDraft(pod("pod-c", first.signal));
        const replacement = store().hostDraft(pod("pod-d"));
        await leaving;
        first.abort();
        release();
        await outcome;
        await expect(superseded).resolves.toEqual({ status: "superseded" });
        await expect(replacement).resolves.toEqual({ status: "opened" });
        await flush();
        expect(store()).toMatchObject({ role: "host", hostPersistenceId: "pod-d" });
        // The start that took the pod over ended it as its Leave asked.
        expect(idbState.store.has(LEFT)).toBe(false);
      });

      it.each([
        ["lets that recovery land", true],
        ["finishes the Leave once that recovery gives up too", false],
      ] as const)("leaves the pod to a recovery that ended the start, and %s", async (_end, lands) => {
        const { outcome, release } = await recoveryBesidePod(holdBeforeDecision);
        const leaving = store().leave(false);
        const replacement = store().hostDraft(pod("pod-c"));
        await leaving;
        let openRoom!: () => void;
        const gate = new Promise<void>((resolve) => { openRoom = registerHold(() => resolve()); });
        const rooms = hostRoom.getMockImplementation()!;
        hostRoom.mockImplementationOnce(async (...args: unknown[]) => { await gate; return rooms(...args); });
        // It has no saved session to check, so it does not queue behind the held installation.
        const attempt = new AbortController();
        const later = store().resumeHostedDraft({ config: pod("recovered-d", attempt.signal), isCurrent: () => true });
        await vi.waitFor(() => expect(hostRoom).toHaveBeenCalledTimes(3));
        release();
        await outcome;
        await expect(replacement).resolves.toEqual({ status: "superseded" });
        await flush();
        // The start has given up, but the recovery that ended it is still to replace the pod.
        expect(store().hostPersistenceId).toBe("pod-a");
        expect(currentOwnerResumeOutcome()).toBe("ending");
        if (!lands) attempt.abort();
        openRoom();
        await expect(later).resolves.toBe(lands ? "resumed" : "aborted");
        await flush();
        expect(store()).toMatchObject(lands ? { role: "host", hostPersistenceId: "recovered-d" } : idleState);
        expect(currentOwnerResumeOutcome()).toBe("resumed");
      });

      it("finishes the Leave when the start gave up before the Leave itself settled", async () => {
        const { outcome, release } = await recoveryBesidePod(holdBeforeDecision);
        let endGame!: () => void;
        const ended = new Promise<void>((resolve) => { endGame = registerHold(() => resolve()); });
        useMultiplayerDraftStore.setState({
          matchAdapter: { terminateGame: () => ended, dispose: vi.fn() } as never,
          matchPairing: { type: "HumanHost", roomAdmission: { binding: {} } } as never,
        });
        const leaving = store().leave(false);
        const controller = new AbortController();
        const replacement = store().hostDraft(pod("pod-c", controller.signal));
        controller.abort();
        release();
        await outcome;
        await expect(replacement).resolves.toEqual({ status: "superseded" });
        await flush();
        // The Leave still waits for the game, so the pod is still closing.
        expect(store().hostPersistenceId).toBe("pod-a");
        expect(currentOwnerResumeOutcome()).toBe("ending");

        endGame();
        await leaving;
        await podEnded();
        expect(store().matchAdapter).toBeNull();
        expect(idbState.store.has(LEFT)).toBe(false);
      });

      it("finishes a Leave that a reset cut off", async () => {
        const { outcome, release } = await recoveryBesidePod(holdBeforeDecision);
        const leaving = store().leave(false);
        store().reset();
        release();
        await outcome;
        await leaving;
        await vi.waitFor(() => expect(idbState.store.has(LEFT)).toBe(false));
        await flush();
        expect(currentOwnerResumeOutcome()).toBe("resumed");
        expect(store()).toMatchObject(idleState);
      });
    });

    it("leaves a committed recovered host running when its attempt aborts after the handover", async () => {
      const attempt = new AbortController();
      const route = new AbortController();
      const { outcome } = recoverWith({ attempt, route });
      await expect(outcome).resolves.toBe("resumed");
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", phase: "drafting" });

      attempt.abort();
      await Promise.resolve();
      await Promise.resolve();
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", phase: "drafting" });
      expect((await roomResult()).destroy).not.toHaveBeenCalled();

      // Reach: the route's end still ends the committed host.
      route.abort();
      expect(useMultiplayerDraftStore.getState()).toMatchObject(idleState);
      await vi.waitFor(async () => {
        expect((await roomResult()).destroy).toHaveBeenCalledTimes(1);
      });
    });

    it("keeps a committed recovered host when its attempt aborts from the committed notification", async () => {
      const attempt = new AbortController();
      const { outcome } = recoverWith({ attempt, onCommitted: () => attempt.abort() });
      await expect(outcome).resolves.toBe("resumed");
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", phase: "drafting" });
      expect((await roomResult()).destroy).not.toHaveBeenCalled();
    });

    it.each(["attempt", "route"] as const)(
      "declines a recovery whose %s ends before the decision and leaves the record as it was",
      async (which) => {
        const before = structuredClone(idbState.store.get(hostKey));
        let hostReads = 0;
        let reached!: () => void;
        let release!: () => void;
        const entered = new Promise<void>((resolve) => { reached = resolve; });
        const gate = new Promise<void>((resolve) => { release = registerHold(() => resolve()); });
        // The second read of the record is the promotion's own (the first is the checkpoint).
        idbState.getHook = async (key, fallback) => {
          if (key === hostKey && ++hostReads === 2) {
            reached();
            await gate;
          }
          return fallback();
        };
        const { outcome, attempt, route } = recoverWith({});
        await entered;
        (which === "attempt" ? attempt : route).abort();
        release();
        await expect(outcome).resolves.toBe("aborted");
        expect(idbState.store.get(hostKey)).toEqual(before);
        expect(idbState.writes.filter((write) => write.key === hostKey)).toHaveLength(0);
        expect(useMultiplayerDraftStore.getState()).toMatchObject(idleState);
        expect((await roomResult()).destroy).toHaveBeenCalledTimes(1);
      },
    );
  });

  describe("a host start whose installation is past its decision to install", () => {
    const hostKey = "phase-draft-host:shared-recovery";
    const config = {
      poolInput: { type: "Set" as const, data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier" as const,
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss" as const,
      podPolicy: "Competitive" as const,
      persistenceId: "shared-recovery",
    };

    afterEach(() => {
      idbState.setHook = null;
    });

    /** Holds the first write to the record: the promotion's, between the decision and the handover. */
    function holdFirstHostWrite() {
      let reached!: () => void;
      let release!: () => void;
      let held = false;
      const entered = new Promise<void>((resolve) => { reached = resolve; });
      const gate = new Promise<void>((resolve) => { release = resolve; });
      idbState.setHook = async (key, _value, fallback) => {
        if (key === hostKey && !held) {
          held = true;
          reached();
          await gate;
        }
        await fallback();
      };
      return { entered, release: registerHold(release) };
    }

    /** Lets every queued continuation run, so a waiting call has reached its wait. */
    async function flush() {
      await new Promise<void>((resolve) => { setTimeout(resolve, 0); });
    }

    const roomResult = async (index: number) =>
      (await hostRoom.mock.results[index]!.value) as { destroy: ReturnType<typeof vi.fn> };

    /**
     * A recovery of the same host, as a replacement start. It carries no saved
     * draft session to check, so its preflight does not queue behind the held
     * installation's engine operation and it reaches its wait for that turn.
     */
    function resumeReplacement() {
      return useMultiplayerDraftStore.getState().resumeHostedDraft({
        config: { ...config, hostDisplayName: "Replacement" },
        isCurrent: () => true,
        routeSignal: new AbortController().signal,
      });
    }

    it.each([
      ["aborts in the gap", true],
      ["has nothing arrive in the gap but the replacement", false],
    ] as const)("opens a replacement hostDraft after the ended host's teardown when the stale start %s", async (_name, abort) => {
      // The ended host's draft host closes only when released, so a replacement
      // that built its host before that settled would show as a second hostRoom call.
      let settleDispose!: () => void;
      const disposed = new Promise<void>((resolve) => { settleDispose = registerHold(() => resolve()); });
      const originalDispose = P2PDraftHost.prototype.dispose;
      let disposeCalls = 0;
      const disposeSpy = vi.spyOn(P2PDraftHost.prototype, "dispose").mockImplementation(async function (this: P2PDraftHost) {
        const drain = originalDispose.call(this);
        if (++disposeCalls === 1) await disposed;
        return drain;
      });
      try {
        const { entered, release } = holdFirstHostWrite();
        const controller = new AbortController();
        const stale = useMultiplayerDraftStore.getState().hostDraft({ ...config, signal: controller.signal });
        await entered;
        if (abort) controller.abort();
        const replacement = useMultiplayerDraftStore.getState().hostDraft({ ...config, hostDisplayName: "Replacement" });
        await flush();
        expect(hostRoom).toHaveBeenCalledOnce();

        release();
        await vi.waitFor(() => { expect(disposeCalls).toBe(1); });
        await flush();
        expect((await roomResult(0)).destroy).not.toHaveBeenCalled();
        expect(hostRoom).toHaveBeenCalledOnce();

        settleDispose();
        await expect(stale).resolves.toEqual({ status: "superseded" });
        await expect(replacement).resolves.toEqual({ status: "opened" });
        expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", phase: "lobby" });
        expect(hostRoom).toHaveBeenCalledTimes(2);
        expect((await roomResult(0)).destroy).toHaveBeenCalledTimes(1);
        expect((await roomResult(1)).destroy).not.toHaveBeenCalled();
        expect(inspectActiveDraftPod()).toMatchObject({
          type: "present",
          meta: expect.objectContaining({ hostDisplayName: "Replacement" }),
        });
        expect(idbState.store.get(hostKey)).toMatchObject({ hostDisplayName: "Replacement" });
      } finally {
        settleDispose();
        disposeSpy.mockRestore();
      }
    });

    it("resumes a replacement recovery after the ended host's teardown when the stale start aborts in the gap", async () => {
      const { entered, release } = holdFirstHostWrite();
      const controller = new AbortController();
      const stale = useMultiplayerDraftStore.getState().hostDraft({ ...config, signal: controller.signal });
      await entered;
      controller.abort();
      const replacement = resumeReplacement();
      await flush();

      release();
      await expect(stale).resolves.toEqual({ status: "superseded" });
      await expect(replacement).resolves.toBe("resumed");
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host" });
      expect(hostRoom).toHaveBeenCalledTimes(2);
      expect((await roomResult(0)).destroy).toHaveBeenCalledTimes(1);
      expect((await roomResult(1)).destroy).not.toHaveBeenCalled();
    });

    it("supersedes a replacement hostDraft that waits when a leave arrives in the gap", async () => {
      const { entered, release } = holdFirstHostWrite();
      const stale = useMultiplayerDraftStore.getState().hostDraft({ ...config });
      await entered;
      const replacement = useMultiplayerDraftStore.getState().hostDraft({ ...config, hostDisplayName: "Replacement" });
      await flush();
      const leaving = useMultiplayerDraftStore.getState().leave(true);
      await flush();
      expect(hostRoom).toHaveBeenCalledOnce();

      release();
      await expect(stale).resolves.toEqual({ status: "superseded" });
      await expect(replacement).resolves.toEqual({ status: "superseded" });
      await leaving;
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle" });
      expect(hostRoom).toHaveBeenCalledOnce();
      await vi.waitFor(async () => {
        expect((await roomResult(0)).destroy).toHaveBeenCalledTimes(1);
      });
    });

    it.each([
      ["route abort"],
      ["leave"],
    ] as const)("ends the host a hostDraft installs when a %s arrives after the decision and before the handover", async (trigger) => {
      const { entered, release } = holdFirstHostWrite();
      const controller = new AbortController();
      const outcome = useMultiplayerDraftStore.getState().hostDraft({ ...config, signal: controller.signal });
      await entered;
      let leaving: Promise<void> | null = null;
      if (trigger === "route abort") controller.abort();
      else leaving = useMultiplayerDraftStore.getState().leave(true);
      await flush();
      // Nothing has torn the provisional host down in the gap.
      expect((await roomResult(0)).destroy).not.toHaveBeenCalled();

      release();
      await expect(outcome).resolves.toEqual({ status: "superseded" });
      await leaving;
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle" });
      expect(hostRoom).toHaveBeenCalledOnce();
      await vi.waitFor(async () => {
        expect((await roomResult(0)).destroy).toHaveBeenCalledTimes(1);
      });
    });
  });

  describe("a left host whose record could not be deleted at once", () => {
    const RECORD = "phase-draft-host:left-pod";
    const pod = (persistenceId: string, options: { signal?: AbortSignal; preferredRoomCode?: string } = {}) => ({
      poolInput: { type: "Set" as const, data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier" as const,
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss" as const,
      podPolicy: "Competitive" as const,
      persistenceId,
      ...options,
    });
    const store = () => useMultiplayerDraftStore.getState();
    const locatorId = () => loadActiveDraftPod()?.id ?? null;
    /** The room of the call-th host opened. */
    const room = async (call: number) => (await hostRoom.mock.results[call]!.value) as { destroy: ReturnType<typeof vi.fn> };

    /** Opens the pod and leaves it while its record's delete is refused `refusals` times. `onLeave` runs once the Leave has begun. */
    async function refusedLeave(refusals: number, onRefusal?: () => void, onLeave?: () => void) {
      const route = new AbortController();
      await expect(store().hostDraft(pod("left-pod", { signal: route.signal }))).resolves.toEqual({ status: "opened" });
      expect(locatorId()).toBe("left-pod");
      let left = refusals;
      idbState.delHook = async (_key, fallback) => {
        if (left-- > 0) {
          onRefusal?.();
          throw new Error("delete failed");
        }
        await fallback();
      };
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      // The Leave's caller hears of the failure at once.
      const leaving = store().leave(false);
      onLeave?.();
      await expect(leaving).rejects.toThrow("delete failed");
      expect(idbState.store.has(RECORD)).toBe(true);
      expect(store().role).toBe("host");
      return { route };
    }

    /** What a guest's command cut off by the end does to the host's result. */
    const cutOffGuestCommand = () => {
      const host = vi.mocked(P2PDraftHost.prototype.terminateDraft).mock.contexts[0] as P2PDraftHost;
      (Reflect.get(host, "blockUncompensatedResult") as (reason: string) => void).call(host, "guest command cut off");
    };

    const savedRecord = (id: string) =>
      structuredClone(idbState.store.get(`phase-draft-host:${id}`)) as PersistedDraftHostSession;

    /** The public resumes of a saved pod. `retry` is the page's retry of the failure it shows, which only the pod store has. */
    const RESUMES = [
      ["the pod store", (_saved: PersistedDraftHostSession, retry = false) => useDraftPodStore.getState().resumeHostedPod(
        retry ? { expectedFailure: useDraftPodStore.getState().hostRecoveryFailure! } : { entry: "host" },
      )],
      ["the lifecycle store", (saved: PersistedDraftHostSession) => store().resumeHostedDraft({
        config: { ...pod(saved.persistenceId, { preferredRoomCode: saved.roomCode }), recovery: { session: saved } },
        isCurrent: () => true,
        routeSignal: new AbortController().signal,
      })],
    ] as const;

    /** Holds the record's next delete once it is reached. */
    function holdDelete() {
      let reach!: () => void;
      let open!: () => void;
      const reached = new Promise<void>((resolve) => { reach = resolve; });
      const gate = new Promise<void>((resolve) => { open = resolve; });
      idbState.delHook = async (_key, fallback) => {
        reach();
        await gate;
        await fallback();
      };
      return { reached, release: registerHold(open) };
    }

    /** What a Leave can be doing while its host is still installed; each entry returns what lets it delete the record. */
    const UNFINISHED_LEAVES = [
      ["waits for the pod's match to end", async () => {
        await store().hostDraft(pod("left-pod"));
        let endGame!: () => void;
        useMultiplayerDraftStore.setState({
          matchAdapter: { terminateGame: () => new Promise<void>((resolve) => { endGame = resolve; }), dispose: vi.fn() } as never,
          matchPairing: { type: "HumanHost", roomAdmission: { binding: {} } } as never,
        });
        const leaving = store().leave(false);
        return async () => { endGame(); await leaving; };
      }],
      ["deletes the record", async () => {
        await store().hostDraft(pod("left-pod"));
        const held = holdDelete();
        const leaving = store().leave(false);
        await held.reached;
        return async () => { held.release(); await leaving; };
      }],
      ["was refused and the next try is due", async () => {
        await refusedLeave(1);
        return async () => { await vi.advanceTimersByTimeAsync(1_000); };
      }],
      ["was refused after it cut off a guest's command", async () => {
        await refusedLeave(1, cutOffGuestCommand);
        return async () => { await vi.advanceTimersByTimeAsync(1_000); };
      }],
      ["was refused and the next try runs", async () => {
        await refusedLeave(1);
        const held = holdDelete();
        await vi.advanceTimersByTimeAsync(1_000);
        await held.reached;
        return async () => { held.release(); await vi.advanceTimersByTimeAsync(0); };
      }],
      ["was refused and another Leave runs", async () => {
        await refusedLeave(1);
        const held = holdDelete();
        const leaving = store().leave(false);
        await held.reached;
        return async () => { held.release(); await leaving; };
      }],
    ] as const;

    beforeEach(() => {
      vi.spyOn(P2PDraftHost.prototype, "terminateDraft");
    });

    afterEach(() => {
      vi.useRealTimers();
      vi.restoreAllMocks();
    });

    it.each(["", " after it cut off a guest's command"] as const)(
      "ends the pod once the host's own next try deletes the record%s",
      async (cutOff) => {
        await refusedLeave(1, cutOff ? cutOffGuestCommand : undefined);
        // A game the pod still runs ends with it.
        const game = { dispose: vi.fn() };
        useMultiplayerDraftStore.setState({ matchAdapter: game as never });
        await vi.advanceTimersByTimeAsync(1_000);

        expect(idbState.store.has(RECORD)).toBe(false);
        expect(game.dispose).toHaveBeenCalledOnce();
        expect(locatorId()).toBeNull();
        expect(store()).toMatchObject({ role: null, phase: "idle" });
        expect((await room(0)).destroy).toHaveBeenCalledOnce();
        // The ended pod has nothing left for another Leave to delete.
        await store().leave(false);
        expect(P2PDraftHost.prototype.terminateDraft).toHaveBeenCalledTimes(2);
        expect(idbState.deletes.filter((key) => key === RECORD)).toHaveLength(1);
      },
    );

    const launchCommander = () => {
      useMultiplayerDraftStore.setState({
        pickInteractionLocked: false,
        seatIndex: 0,
        view: { status: "Complete", launch_capability: "CommanderMultiplayer", seats: [{}, {}] } as never,
      });
      return store().launchCommanderGame(vi.fn());
    };

    it("says the pod is being closed when a Leave cuts off a draft start already under way", async () => {
      await store().hostDraft(pod("left-pod"));
      let cutOff!: (reason: Error) => void;
      vi.spyOn(DraftPodHostAdapter.prototype, "startDraft").mockImplementationOnce(() => new Promise<never>((_resolve, reject) => { cutOff = reject; }));
      const starting = store().startDraft();
      const held = holdDelete();
      const leaving = store().leave(false);
      await held.reached;
      cutOff(new Error("Draft host is closed"));
      await starting;
      const { error } = store();
      held.release();
      await leaving;

      expect(error).toBe(DRAFT_ENDING_ERROR);
      expect(store()).toMatchObject({ role: null, phase: "idle", error: null });
    });

    it("refuses a Commander launch pressed as the Leave begins", async () => {
      let launching: Promise<void> | undefined;
      let error: string | null = null;
      await refusedLeave(1, undefined, () => {
        launching = launchCommander();
        ({ error } = store());
      });
      await launching;
      await vi.advanceTimersByTimeAsync(1_000);

      expect(error).toBe(DRAFT_ENDING_ERROR);
      expect(hostRoom).toHaveBeenCalledOnce();
      expect(store()).toMatchObject({ role: null, phase: "idle", error: null });
    });

    it("tears the pod down once however many Leaves were refused before a try deletes the record", async () => {
      const dispose = vi.spyOn(DraftPodHostAdapter.prototype, "dispose");
      await refusedLeave(2);
      await expect(store().leave(false)).rejects.toThrow("delete failed");
      expect(dispose).toHaveBeenCalledTimes(2);

      await vi.advanceTimersByTimeAsync(1_000);

      expect(idbState.store.has(RECORD)).toBe(false);
      expect(store()).toMatchObject({ role: null, phase: "idle" });
      expect(locatorId()).toBeNull();
      expect(dispose).toHaveBeenCalledTimes(3);
    });

    it("lets a second Leave that deletes the record end the pod itself", async () => {
      const dispose = vi.spyOn(DraftPodHostAdapter.prototype, "dispose");
      await refusedLeave(1);
      const { interactionGeneration } = store();

      await store().leave(false);
      await vi.advanceTimersByTimeAsync(1_000);

      expect(idbState.store.has(RECORD)).toBe(false);
      expect(store()).toMatchObject({ role: null, phase: "idle" });
      expect(locatorId()).toBeNull();
      expect(dispose).toHaveBeenCalledTimes(2);
      // The Leave ran to its own end instead of being superseded by the first one's outcome.
      expect(store().interactionGeneration).toBeGreaterThan(interactionGeneration);
    });

    it("clears the locator of a pod whose page was left before the next try", async () => {
      const { route } = await refusedLeave(1);
      route.abort();
      await vi.advanceTimersByTimeAsync(0);
      // Antecedent: the page's end set the pod down and kept its recovery.
      expect(store().role).toBeNull();
      expect(locatorId()).toBe("left-pod");

      await vi.advanceTimersByTimeAsync(1_000);

      expect(idbState.store.has(RECORD)).toBe(false);
      expect(locatorId()).toBeNull();
    });

    it("leaves a pod opened since then alone when the next try deletes the record", async () => {
      await refusedLeave(1);
      await expect(store().hostDraft(pod("next-pod"))).resolves.toEqual({ status: "opened" });
      const locator = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
      const record = JSON.stringify(idbState.store.get("phase-draft-host:next-pod"));
      expect(idbState.store.has(RECORD)).toBe(true);

      await vi.advanceTimersByTimeAsync(1_000);

      expect(idbState.store.has(RECORD)).toBe(false);
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(locator);
      expect(JSON.stringify(idbState.store.get("phase-draft-host:next-pod"))).toBe(record);
      expect(store()).toMatchObject({ role: "host", phase: "lobby", hostPersistenceId: "next-pod" });
      expect((await room(1)).destroy).not.toHaveBeenCalled();
    });

    it("does not disturb a pod being opened when the next try deletes the record", async () => {
      await refusedLeave(1);
      let reads = 0;
      idbState.getHook = async (key, fallback) => {
        // The second read is the installation's own, after it read the stored locator.
        if (key === "phase-draft-host:next-pod" && ++reads === 2) {
          await vi.advanceTimersByTimeAsync(1_000);
          expect(idbState.store.has(RECORD)).toBe(false);
        }
        return fallback();
      };

      await expect(store().hostDraft(pod("next-pod"))).resolves.toEqual({ status: "opened" });

      expect(reads).toBeGreaterThanOrEqual(2);
      await vi.advanceTimersByTimeAsync(0);
      expect(locatorId()).toBe("next-pod");
      expect(store()).toMatchObject({ role: "host", phase: "lobby", hostPersistenceId: "next-pod" });
      expect((await room(1)).destroy).not.toHaveBeenCalled();
    });

    it.each([
      ["a try deletes the record", 1, 0, 2],
      ["every try has failed", Number.POSITIVE_INFINITY, 60_000, 7],
    ] as const)("does not end a guest seat's resume beside the pod when %s", async (_when, refusals, before, tries) => {
      joinRoom.mockResolvedValue({
        conn: { peer: "phase2-HACKS" },
        peer: { id: "guest-peer", destroy: vi.fn() },
        closeConn: vi.fn(),
        destroyPeer: vi.fn(),
      });
      const seat = {
        roomCode: "HACKS", displayName: "Guest", hostPeerId: "phase2-HACKS", capabilityId: "seat", timestamp: Date.now(),
      };
      localStorage.setItem(ACTIVE_DRAFT_GUEST_KEY, JSON.stringify(seat));
      idbState.store.set("phase-draft-guest:phase2-HACKS", { ...seat, draftToken: "token", draftCode: "", seatIndex: 1 });
      await refusedLeave(refusals);
      await vi.advanceTimersByTimeAsync(before);
      expect(store().role).toBe("host");
      idbState.getHook = async (key, fallback) => {
        if (key === "phase-draft-guest:phase2-HACKS") {
          idbState.getHook = null;
          // The pod's outcome settles while the resume reads its seat.
          await vi.advanceTimersByTimeAsync(1_000);
        }
        return fallback();
      };

      await expect(store().resumeDraft()).resolves.toBe("resumed");

      expect(P2PDraftHost.prototype.terminateDraft).toHaveBeenCalledTimes(tries);
      expect(store()).toMatchObject({ role: "guest", phase: "lobby" });
      expect((await room(0)).destroy).toHaveBeenCalledOnce();
    });

    it.each(["", " after it cut off a guest's command"] as const)(
      "lets the pod be opened again on the same page once every try has failed%s",
      async (cutOff) => {
        await refusedLeave(Number.POSITIVE_INFINITY, cutOff ? cutOffGuestCommand : undefined);
        await vi.advanceTimersByTimeAsync(60_000);
        // Antecedent: a try is still due, so the pod is still the left one.
        expect(store().role).toBe("host");

        await vi.advanceTimersByTimeAsync(1_000);
        vi.useRealTimers();

        expect(store()).toMatchObject({ role: null, phase: "idle" });
        expect((await room(0)).destroy).toHaveBeenCalledOnce();
        const saved = idbState.store.get(RECORD) as PersistedDraftHostSession;
        expect(loadActiveDraftPod()).toMatchObject({ id: "left-pod", roomCode: saved.roomCode });
        await expect(store().resumeHostedDraft({
          config: { ...pod("left-pod", { preferredRoomCode: saved.roomCode }), recovery: { session: saved } },
          isCurrent: () => true,
          routeSignal: new AbortController().signal,
        })).resolves.toBe("resumed");
        expect(hostRoom).toHaveBeenCalledTimes(2);
        expect(store()).toMatchObject({ role: "host", phase: "lobby", roomCode: saved.roomCode });
      },
    );

    it.each(RESUMES.flatMap(([entry, resume]) => UNFINISHED_LEAVES.map(([moment, begin]) => ({ entry, resume, moment, begin }))))(
      "does not report the pod resumed through $entry while its Leave $moment",
      async ({ entry, resume, begin }) => {
        const finish = await begin();
        const saved = savedRecord("left-pod");
        const during = { outcome: await resume(saved), role: store().role };
        // The end is let through before anything is compared, so a failure here
        // leaves no left pod to the next case.
        await finish();
        vi.useRealTimers();

        expect(during).toEqual({ outcome: "ending", role: "host" });
        expect(idbState.store.has(RECORD)).toBe(false);
        expect(store()).toMatchObject({ role: null, phase: "idle" });
        expect(locatorId()).toBeNull();
        // The ended pod is gone for a later resume too.
        await expect(resume(saved)).resolves.toBe(entry === "the pod store" ? "absent" : "initializationFailure");
        expect(store().role).toBeNull();
      },
    );

    it.each(RESUMES)("opens the kept record again through %s once the last try has failed", async (_entry, resume) => {
      await refusedLeave(Number.POSITIVE_INFINITY);
      await vi.advanceTimersByTimeAsync(60_000);
      const saved = savedRecord("left-pod");
      const during = await resume(saved);
      await vi.advanceTimersByTimeAsync(1_000);
      vi.useRealTimers();

      expect(during).toBe("ending");
      await expect(resume(saved, true)).resolves.toBe("resumed");
      expect(hostRoom).toHaveBeenCalledTimes(2);
      expect(store()).toMatchObject({ role: "host", phase: "lobby", roomCode: saved.roomCode });
      expect(locatorId()).toBe("left-pod");
      // The opened pod is an ordinary one again.
      await expect(resume(saved)).resolves.toBe("resumed");
      expect(hostRoom).toHaveBeenCalledTimes(2);
    });

    it("does not report the pod resumed while its last failed try ends it", async () => {
      await refusedLeave(Number.POSITIVE_INFINITY);
      const refuse = idbState.delHook!;
      const reported = new Set<string>();
      idbState.delHook = (key, fallback) => {
        void (async () => {
          for (let turn = 0; turn < 200 && store().role === "host"; turn++) {
            reported.add(currentOwnerResumeOutcome());
            await Promise.resolve();
          }
        })();
        return refuse(key, fallback);
      };
      await vi.advanceTimersByTimeAsync(61_000);

      expect(store().role).toBeNull();
      expect([...reported]).toEqual(["ending"]);
    });

    /** What a refused Leave can be doing when its pod's page is left; each entry leaves the page and never deletes the record. */
    const LEFT_PAGES = [
      ["waits for the next try", async () => {
        const { route } = await refusedLeave(Number.POSITIVE_INFINITY);
        route.abort();
      }],
      ["waits for the next try after it cut off a guest's command", async () => {
        const { route } = await refusedLeave(Number.POSITIVE_INFINITY, cutOffGuestCommand);
        route.abort();
      }],
      ["makes its first try", async () => {
        const route = new AbortController();
        await store().hostDraft(pod("left-pod", { signal: route.signal }));
        idbState.delHook = async () => { throw new Error("delete failed"); };
        vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
        void store().leave(false).catch(() => undefined);
        await vi.waitFor(() => { expect(P2PDraftHost.prototype.terminateDraft).toHaveBeenCalledOnce(); });
        route.abort();
      }],
    ] as const;

    it.each(RESUMES.flatMap(([entry, resume]) => LEFT_PAGES.map(([moment, leavePage]) => ({ entry, resume, moment, leavePage }))))(
      "reports the end through $entry when the page was left while the Leave $moment, and opens the kept record afterwards",
      async ({ resume, leavePage }) => {
        await leavePage();
        const saved = savedRecord("left-pod");
        const { role } = store();
        const during = [await resume(saved)];
        await vi.advanceTimersByTimeAsync(60_000);
        during.push(await resume(saved));
        const rooms = hostRoom.mock.calls.length;
        await vi.advanceTimersByTimeAsync(1_000);
        vi.useRealTimers();

        expect(role).toBeNull();
        expect(during).toEqual(["ending", "ending"]);
        expect(rooms).toBe(1);
        await expect(resume(saved, true)).resolves.toBe("resumed");
        expect(store()).toMatchObject({ role: "host", phase: "lobby", roomCode: saved.roomCode });
      },
    );

    it("drops the shown end of a pod whose page was left once a later try deletes the record", async () => {
      const { route } = await refusedLeave(1);
      route.abort();
      const pods = useDraftPodStore.getState;
      const during = await pods().resumeHostedPod({ entry: "host" });
      const shown = pods().hostRecoveryFailure;
      await vi.advanceTimersByTimeAsync(1_000);
      vi.useRealTimers();

      expect(during).toBe("ending");
      expect(shown).toMatchObject({ kind: "ending" });
      expect(idbState.store.has(RECORD)).toBe(false);
      expect(locatorId()).toBeNull();
      await vi.waitFor(() => { expect(pods().hostRecoveryFailure).toBeNull(); });
      expect(pods().configError).toBeNull();
    });

    it.each(RESUMES)("does not report a pod being set down as resumed through %s, and opens it afterwards", async (_entry, resume) => {
      await store().hostDraft(pod("left-pod"));
      const saved = savedRecord("left-pod");
      let settle!: () => void;
      const closed = new Promise<void>((resolve) => { settle = registerHold(() => resolve()); });
      const dispose = P2PDraftHost.prototype.dispose;
      const closing = vi.spyOn(P2PDraftHost.prototype, "dispose").mockImplementationOnce(async function (this: P2PDraftHost) {
        await dispose.call(this);
        await closed;
      });
      const leaving = store().leave(true);
      await vi.waitFor(() => { expect(closing).toHaveBeenCalledOnce(); });
      const during = await resume(saved);
      settle();
      await leaving;

      expect(during).toBe("ending");
      expect(store()).toMatchObject({ role: null, phase: "idle" });
      await expect(resume(saved)).resolves.toBe("resumed");
      expect(hostRoom).toHaveBeenCalledTimes(2);
    });

    /** A pairing whose reserved room this host opens. */
    function hostedMatch(matchId: string) {
      const binding = { podId: "left-pod", matchId, round: 1, sessionKey: "s", lease: "l", nonce: "n", revision: 0, matchAuthoritySeat: 0 };
      const deck = { main_deck: [], sideboard: [], commander: [] };
      return {
        type: "HumanHost" as const, matchId, round: 1, localSeat: 0, opponentSeat: 1, matchRoomCode: "MATCH",
        matchHostPeerId: "phase2-MATCH", opponentName: "Opponent", matchConfig: { match_type: "Bo1" as const }, binding,
        deckPayload: { player: deck, opponent: deck, ai_decks: [] },
        roomAdmission: {
          binding: {
            route: "OrdinaryLimited" as const, match: binding, roomCode: "MATCH", lifetime: crypto.randomUUID(), minimumDeckSize: 40,
            hostEndpoint: { roomId: `draft-endpoint-${crypto.randomUUID()}`, proofKey: crypto.randomUUID() },
            gameToPod: [0, 1] as [number, number], podToGame: { 0: 0 as const, 1: 1 as const },
          },
          guestVerifier: crypto.randomUUID(),
          registrations: [null, null] as [null, null],
        },
      };
    }

    /** `UNFINISHED_LEAVES`, and a Leave whose host's own end has not begun and which no running game shows. */
    const CLOSING_PODS = [
      ...UNFINISHED_LEAVES,
      ["waits for an earlier match start to end", async () => {
        await store().hostDraft(pod("left-pod"));
        // A saved room needs no new deck, which the faked engine could not prepare.
        vi.spyOn(gamePersistence, "loadDraftRoomHostSessionStrict").mockResolvedValueOnce({} as never);
        // Imported as the store does, which loads it only now.
        const { P2PHostAdapter } = await import("../../adapter/p2p-adapter");
        let endStart!: () => void;
        const parked = vi.spyOn(P2PHostAdapter.prototype, "initialize").mockImplementationOnce(() => new Promise<void>((resolve) => {
          endStart = registerHold(() => resolve());
        }));
        let endGame!: () => void;
        const terminated = vi.spyOn(P2PHostAdapter.prototype, "terminateGame").mockImplementationOnce(() => new Promise<void>((resolve) => {
          endGame = registerHold(() => resolve());
        }));
        useMultiplayerDraftStore.setState({ phase: "matchInProgress", seatIndex: 0, matchPairing: hostedMatch("r1-t0") });
        const starting = store().startMatch();
        await vi.waitFor(() => { expect(parked).toHaveBeenCalledOnce(); });
        const leaving = store().leave(false);
        expect(terminated).toHaveBeenCalledOnce();
        endStart();
        await starting;
        return async () => { endGame(); await leaving; };
      }],
    ] as const;

    /** Every way to start a draft or a game on an installed host, with what a refusal answers. */
    const STARTS = [
      ["startDraft", undefined],
      ["launchCommanderGame", undefined],
      ["startMatch", null],
      ["recoverDraftMatch", { status: "unavailable" }],
    ] as const;

    it.each(STARTS.flatMap(([entry, refused]) => CLOSING_PODS.map(([moment, leavePod]) => ({ entry, refused, moment, leavePod }))))(
      "starts nothing through $entry while the Leave $moment, and says the pod is being closed",
      async ({ entry, refused, leavePod }) => {
        const finish = await leavePod();
        const launch = hostedMatch("r1-t1");
        const route = new AbortController();
        const starts = {
          startDraft: () => store().startDraft(),
          startMatch: () => store().startMatch(route.signal),
          recoverDraftMatch: () => store().recoverDraftMatch(draftMatchGameId(launch), route.signal),
          launchCommanderGame: launchCommander,
        };
        if (entry === "startMatch" || entry === "recoverDraftMatch") {
          useMultiplayerDraftStore.setState({ phase: "matchInProgress", seatIndex: 0, matchPairing: launch });
        }
        const drafts = vi.spyOn(P2PDraftHost.prototype, "startDraft");
        const opened = hostRoom.mock.calls.length;
        let answer: unknown = "none yet";
        const opening = starts[entry]().then((value: unknown) => { answer = value; }, (reason: unknown) => { answer = reason; });
        // Polled off the clock, which the Leave's next try waits on.
        for (let turn = 0; turn < 2_000 && answer === "none yet" && hostRoom.mock.calls.length === opened; turn++) {
          await new Promise((resolve) => setImmediate(resolve));
        }
        const during = { answer, rooms: hostRoom.mock.calls.length - opened, drafts: drafts.mock.calls.length, error: store().error };
        route.abort();
        await finish();
        await opening;

        expect(during).toEqual({ answer: refused, rooms: 0, drafts: 0, error: DRAFT_ENDING_ERROR });
        expect(store()).toMatchObject({ role: null, phase: "idle", error: null });
      },
    );

    it("still dials another seat's match from its game page while a refused Leave tries again", async () => {
      joinRoom.mockResolvedValue({
        conn: { peer: "phase2-HACKS" },
        peer: { id: "guest-peer", destroy: vi.fn() },
        closeConn: vi.fn(),
        destroyPeer: vi.fn(),
      });
      const seat = {
        roomCode: "HACKS", displayName: "Guest", hostPeerId: "phase2-HACKS", capabilityId: "seat", timestamp: Date.now(),
      };
      localStorage.setItem(ACTIVE_DRAFT_GUEST_KEY, JSON.stringify(seat));
      idbState.store.set("phase-draft-guest:phase2-HACKS", { ...seat, draftToken: "token", draftCode: "", seatIndex: 1 });
      await refusedLeave(1);
      // Antecedent: the installed pod is the left one, and it is still being closed.
      expect(currentOwnerResumeOutcome()).toBe("ending");
      const route = new AbortController();

      const recovering = store().recoverDraftMatch("draft-match-other", route.signal);
      // Polled off the clock, which the Leave's next try waits on.
      for (const limit = performance.now() + 2_000; store().role !== "guest" && performance.now() < limit;) {
        await new Promise((resolve) => setImmediate(resolve));
      }
      const during = { role: store().role, error: store().error, dials: joinRoom.mock.calls.length };
      route.abort();
      await vi.advanceTimersByTimeAsync(1_000);

      await expect(recovering).resolves.toEqual({ status: "unavailable" });
      expect(during).toEqual({ role: "guest", error: null, dials: 1 });
      expect(idbState.store.has(RECORD)).toBe(false);
    });

    it("drops the shown end of a pod left twice only once its locator is gone too", async () => {
      const { route } = await refusedLeave(2);
      await expect(store().leave(false)).rejects.toThrow("delete failed");
      route.abort();
      const pods = useDraftPodStore.getState;
      const during = await pods().resumeHostedPod({ entry: "host" });
      const shown = pods().hostRecoveryFailure;
      // The first Leave carries the outcome out, and its teardown takes a while.
      let finish!: () => void;
      const held = new Promise<void>((resolve) => { finish = registerHold(() => resolve()); });
      const dispose = DraftPodHostAdapter.prototype.dispose;
      vi.spyOn(DraftPodHostAdapter.prototype, "dispose").mockImplementationOnce(async function (this: DraftPodHostAdapter, options) {
        await dispose.call(this, options);
        await held;
      });
      await vi.advanceTimersByTimeAsync(1_000);
      const locatorBefore = locatorId();
      finish();
      vi.useRealTimers();

      expect(during).toBe("ending");
      expect(shown).toMatchObject({ kind: "ending" });
      expect(idbState.store.has(RECORD)).toBe(false);
      expect(locatorBefore).toBe("left-pod");
      await vi.waitFor(() => { expect(locatorId()).toBeNull(); });
      await vi.waitFor(() => { expect(pods().hostRecoveryFailure).toBeNull(); });
    });

    it.each(RESUMES)("reports the end through %s when it waited, its page left, for the first try to be refused", async (_entry, resume) => {
      const route = new AbortController();
      await store().hostDraft(pod("left-pod", { signal: route.signal }));
      let reach!: () => void;
      let refuse!: () => void;
      const reached = new Promise<void>((resolve) => { reach = resolve; });
      const refused = new Promise<void>((resolve) => { refuse = registerHold(() => resolve()); });
      idbState.delHook = async () => {
        reach();
        await refused;
        throw new Error("delete failed");
      };
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      const leaving = store().leave(false).catch(() => undefined);
      await reached;
      route.abort();
      let answered = false;
      const waiting = resume(savedRecord("left-pod")).finally(() => { answered = true; });
      await vi.advanceTimersByTimeAsync(0);
      const early = answered;
      refuse();
      const during = await waiting;
      await leaving;
      // Every try fails, so no left pod reaches the next case.
      await vi.advanceTimersByTimeAsync(61_000);
      vi.useRealTimers();

      expect(early).toBe(false);
      expect(during).toBe("ending");
      expect(hostRoom).toHaveBeenCalledOnce();
    });

    it("keeps the shown end of a pod whose page was left, with its retry, once the last try has failed", async () => {
      const { route } = await refusedLeave(Number.POSITIVE_INFINITY);
      route.abort();
      const pods = useDraftPodStore.getState;
      const during = await pods().resumeHostedPod({ entry: "host" });
      const shown = pods().hostRecoveryFailure;
      await vi.advanceTimersByTimeAsync(61_000);
      vi.useRealTimers();

      expect(during).toBe("ending");
      expect(shown).toMatchObject({ kind: "ending" });
      expect(pods().hostRecoveryFailure).toBe(shown);
      await expect(pods().resumeHostedPod({ expectedFailure: shown! })).resolves.toBe("resumed");
    });

    it("leaves a newer failure shown when the end that an earlier resume reported is over", async () => {
      const { route } = await refusedLeave(Number.POSITIVE_INFINITY);
      route.abort();
      const pods = useDraftPodStore.getState;
      const during = await pods().resumeHostedPod({ entry: "host" });
      idbState.getHook = async () => { throw new Error("read failed"); };
      const next = await pods().resumeHostedPod({ entry: "host" });
      idbState.getHook = null;
      const shown = pods().hostRecoveryFailure;
      await vi.advanceTimersByTimeAsync(61_000);
      vi.useRealTimers();

      expect([during, next]).toEqual(["ending", "readFailure"]);
      expect(shown).toMatchObject({ kind: "readFailure" });
      expect(pods().hostRecoveryFailure).toBe(shown);
    });

    it("lets a second Leave that was still waiting at the last failed try report that the record was kept", async () => {
      await refusedLeave(Number.POSITIVE_INFINITY);
      await vi.advanceTimersByTimeAsync(60_000);
      let endGame!: () => void;
      const terminateGame = vi.fn(() => new Promise<void>((resolve) => { endGame = resolve; }));
      useMultiplayerDraftStore.setState({
        matchAdapter: { terminateGame, dispose: vi.fn() } as never,
        matchPairing: { type: "HumanHost", roomAdmission: { binding: {} } } as never,
      });
      // It first ends the match the pod still plays, and the last try fails meanwhile.
      const second = store().leave(false).then(() => "left", (error: Error) => error.message);
      expect(terminateGame).toHaveBeenCalledOnce();
      await vi.advanceTimersByTimeAsync(1_000);
      endGame();

      await expect(second).resolves.toBe("Persistent draft host lacks storage rights");
      await vi.advanceTimersByTimeAsync(0);

      expect(store()).toMatchObject({ role: null, phase: "idle" });
      expect((await room(0)).destroy).toHaveBeenCalledOnce();
      expect(idbState.store.has(RECORD)).toBe(true);
      expect(locatorId()).toBe("left-pod");
    });

    it("says the pod is being closed while a refused Leave tries again, and no longer once another tab took the record", async () => {
      // Its record stays blocked in this tab, so no other case may use this id.
      const record = "phase-draft-host:retaken-pod";
      await expect(store().hostDraft(pod("retaken-pod"))).resolves.toEqual({ status: "opened" });
      idbState.delHook = async () => { throw new Error("delete failed"); };
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
      const leaving = store().leave(false);
      const refused = expect(leaving).rejects.toThrow("delete failed");
      await store().launchCommanderGame(vi.fn());
      await refused;
      // The host still tries, so a start stays refused and its message stays true.
      expect(currentOwnerResumeOutcome()).toBe("ending");
      expect(store().error).toBe(DRAFT_ENDING_ERROR);

      idbState.delHook = null;
      idbState.store.set(record, { ...(idbState.store.get(record) as PersistedDraftHostSession), generation: 99 });
      await vi.advanceTimersByTimeAsync(1_000);

      expect(store().role).toBe("host");
      expect(currentOwnerResumeOutcome()).toBe("initializationFailure");
      expect(store().error).toBeNull();
      await store().leave(false);
    });

    it("keeps a pod whose record another tab took as its refused Leave left it", async () => {
      // Its record stays blocked in this tab, so no other case may use this id.
      const record = "phase-draft-host:taken-pod";
      await expect(store().hostDraft(pod("taken-pod"))).resolves.toEqual({ status: "opened" });
      const taken = { ...(idbState.store.get(record) as PersistedDraftHostSession), generation: 99 };
      idbState.store.set(record, taken);
      vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });

      const leaving = store().leave(false);
      await Promise.all([
        expect(leaving).rejects.toThrow("changed since it was last committed"),
        store().startMatchAttempt().then(() => store().launchCommanderGame(vi.fn())).then(() => {
          // Reach: a start pressed during the Leave was told the pod is closing.
          expect(store().error).toBe(DRAFT_ENDING_ERROR);
        }),
      ]);
      // The pod stays, so the message does not.
      expect(store().error).toBeNull();
      await vi.advanceTimersByTimeAsync(120_000);
      expect(store().error).toBeNull();

      expect(P2PDraftHost.prototype.terminateDraft).toHaveBeenCalledOnce();
      expect(idbState.store.get(record)).toEqual(taken);
      expect(locatorId()).toBe("taken-pod");
      expect(store().role).toBe("host");
      for (const [, resume] of RESUMES) {
        await expect(resume(savedRecord("taken-pod"))).resolves.toBe("initializationFailure");
      }
      // The next Leave only sets the pod down.
      await store().leave(false);
      expect(store().role).toBeNull();
      expect(idbState.store.get(record)).toEqual(taken);
      expect(locatorId()).toBe("taken-pod");
    });
  });

  describe("a host whose publication gate is shut", () => {
    const pairing = {
      round: 2, table: 0, seat_a: 0, name_a: "Host", seat_b: 1, name_b: "Guest", match_id: "m-owed",
      status: "Pending", winner_seat: null, score_a: null, score_b: null,
    };

    async function attachedHost() {
      const initialized = vi.spyOn(DraftPodHostAdapter.prototype, "initialize");
      const opened = await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 2,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Casual",
        persistenceId: "store-owed-pod",
      });
      expect(opened).toMatchObject({ status: "opened" });
      wasmMock.create_multiplayer_draft.mockImplementationOnce(() => {
        wasmState.sessionJson = JSON.stringify({ status: "Drafting", pool: [], current_pack: [] });
        return { owner: 1, view: viewFromSessionJson(wasmState.sessionJson) };
      });
      await useMultiplayerDraftStore.getState().startDraft(true);
      const hostAdapter = initialized.mock.contexts[0] as DraftPodHostAdapter;
      return Reflect.get(hostAdapter, "host") as P2PDraftHost;
    }

    type GatedHost = {
      emit: (event: unknown) => void;
      broadcastViews: () => Promise<void>;
      persistSessionStrict: () => Promise<void>;
      mutationQueue: Promise<void>;
      owed: Map<string, unknown>;
    };

    async function shutGate(host: P2PDraftHost) {
      let release!: () => void;
      const held = new Promise<void>((resolve) => { release = registerHold(() => resolve()); });
      idbState.setHook = async (_key, _value, fallback) => {
        idbState.setHook = null;
        await held;
        await fallback();
      };
      const overlap = (host as unknown as GatedHost).persistSessionStrict();
      return async () => {
        release();
        await overlap;
        await (host as unknown as GatedHost).mutationQueue;
      };
    }

    it("installs the round and pairings of a dropped host event from the owed host view", async () => {
      const host = await attachedHost();
      const gated = host as unknown as GatedHost;
      const reopen = await shutGate(host);
      wasmState.sessionJson = JSON.stringify({ status: "Drafting", pool: [], current_round: 2, pairings: [pairing] });
      gated.emit({ type: "pairingsGenerated", round: 2, pairings: [pairing] });
      const broadcast = gated.broadcastViews();
      await Promise.resolve();
      // Nothing reached the store while the gate was shut.
      expect(useMultiplayerDraftStore.getState().currentRound).toBe(0);
      expect(useMultiplayerDraftStore.getState().pairings).toEqual([]);
      await reopen();
      await broadcast;
      await vi.waitFor(() => expect(useMultiplayerDraftStore.getState().currentRound).toBe(2));
      expect(useMultiplayerDraftStore.getState().pairings).toEqual([pairing]);
    });

    it("installs the current view when a dropped start announcement drains after a host pick", async () => {
      const host = await attachedHost();
      const gated = host as unknown as GatedHost;
      const card = (id: string) => ({
        instance_id: id, name: id, set_code: "TST", collector_number: "1", rarity: "common",
        colors: [], cmc: 1, type_line: "Creature",
      });
      const opening = JSON.stringify({ status: "Drafting", pool: [], current_pack: [card("a"), card("b")] });
      wasmState.sessionJson = opening;
      const reopen = await shutGate(host);
      gated.emit({ type: "draftStarted", view: viewFromSessionJson(opening) });
      const picking = useMultiplayerDraftStore.getState().submitPick("a", "deck");
      await Promise.resolve();
      expect(useMultiplayerDraftStore.getState().view?.pool ?? []).toHaveLength(0);
      expect(gated.owed.has("event:draftStarted")).toBe(true);
      await reopen();
      await picking;
      await vi.waitFor(() => expect(gated.owed.size).toBe(0));
      expect(useMultiplayerDraftStore.getState().view?.pool).toHaveLength(1);
      expect(loadActiveDraftPod()?.pickCount).toBe(1);
    });

    it("leaves the store's state alone for every informational host event", async () => {
      const host = await attachedHost();
      const gated = host as unknown as GatedHost;
      const noop = [
        { type: "seatJoined", seat: 1, name: "Guest" },
        { type: "seatReconnected", seat: 1, name: "Guest" },
        { type: "seatDisconnected", seat: 1, name: "Guest" },
        { type: "seatKicked", seat: 1, name: "Guest" },
        { type: "pickReceived", seat: 1 },
        { type: "deckSubmitted", seat: 1 },
        { type: "allDecksSubmitted" },
        { type: "lobbyFull" },
        { type: "matchResultReceived", matchId: "m", winnerSeat: 0 },
      ];
      const snapshot = () => {
        const { view, phase, pairings, seats, timerRemainingMs, currentRound } = useMultiplayerDraftStore.getState();
        return structuredClone({ view, phase, pairings, seats, timerRemainingMs, currentRound });
      };
      const before = snapshot();
      for (const event of noop) {
        gated.emit(event);
        expect(snapshot()).toEqual(before);
      }
      // A twin event on the same host does change the state.
      gated.emit({ type: "timerTick", remainingMs: 4_000 });
      expect(useMultiplayerDraftStore.getState().timerRemainingMs).toBe(4_000);
    });
  });
});
