import { beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { projectWorkspaceMainDeck } from "../../components/draft/workspace/workspaceProjection";
import type {
  ActiveDraftPointerTxn,
  loadDraftGuestCapability,
  withActiveDraftPointer,
} from "../../services/draftPersistence";

const persistenceMocks = vi.hoisted(() => ({
  saveDraftHostSession: vi.fn(async () => {}),
  clearDraftHostSession: vi.fn(async () => {}),
  saveDraftGuestSession: vi.fn(async () => {}),
  loadDraftDeckSubmission: vi.fn(async () => null),
  saveDraftDeckSubmission: vi.fn(async () => {}),
  clearDraftDeckSubmission: vi.fn(async () => {}),
  clearDraftGuestRecovery: vi.fn(async () => {}),
  // No stored record owns this token unless a test answers otherwise.
  loadDraftGuestCapability: vi.fn<typeof loadDraftGuestCapability>(async () => null),
  // With no lock manager the real transaction runs its body at the call.
  withActiveDraftPointer: vi.fn<typeof withActiveDraftPointer>(
    async (body) => ({ status: "committed", value: body({} as ActiveDraftPointerTxn) }),
  ),
}));

vi.mock("../../services/draftPersistence", () => persistenceMocks);
vi.mock("../draft-adapter", async (importOriginal) => ({
  // draft-core's workspace operations: contract-faithful fakes.
  ...(await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports,
  DRAFT_KINDS: (await importOriginal<typeof import("../draft-adapter")>()).DRAFT_KINDS,
  draftViewPresentation: (await importOriginal<typeof import("../draft-adapter")>()).draftViewPresentation,
  isSharedStackDistribution: (await importOriginal<typeof import("../draft-adapter")>()).isSharedStackDistribution,
  DraftAdapter: vi.fn().mockImplementation(function () {
    return { boosterPackPoolForGame: vi.fn(async () => null) };
  }),
  EMPTY_DRAFT_POOL_GROUPS: {
    color_groups: [],
    type_groups: [],
    cmc_groups: [],
    rarity_groups: [],
    type_filter_options: [],
    color_filter_options: [],
    color_counts: { white: 0, blue: 0, black: 0, red: 0, green: 0 },
    workspace_capabilities: { rarity_group_order: null },
    workspace_row_classification: {
      creature_instance_ids: [],
      noncreature_instance_ids: [],
    },
  },
}));

import type { DraftPlayerView } from "../draft-adapter";
import { P2PDraftGuest } from "../p2p-draft-guest";
import { P2PDraftHost } from "../p2p-draft-host";
import { DRAFT_PROTOCOL_VERSION, decodeDraftWireMessage, encodeDraftWireMessage, type DraftP2PMessage } from "../../network/draftProtocol";
import { FakeDraftDataConnection } from "../../network/__tests__/fakeDraftDataConnection";
import type { PersistedDraftHostSession } from "../../services/draftPersistence";
import type { DraftWorkspaceState } from "../../components/draft/workspace/types";

function card(instanceId: string) {
  return {
    instance_id: instanceId,
    name: `Card ${instanceId}`,
    set_code: "TST",
    collector_number: "1",
    rarity: "common",
    colors: [],
    cmc: 1,
    type_line: "Creature",
  };
}

function view(...instanceIds: string[]): DraftPlayerView {
  // `distribution` is required from v30 on: the draft protocol is compared
  // for EXACT equality at the handshake, so a frame without it is malformed
  // rather than old, and `normalizeDraftPlayerView` now refuses it.
  return {
    launch_capability: "None",
    commanders_required: 0,
    distribution: "PickAndPass",
    // Required at the decoder as every engine view publishes it (empty here).
    addable_cards: [],
    pool: instanceIds.map(card),
  } as unknown as DraftPlayerView;
}

function workspace(
  placements: DraftWorkspaceState["placements"] = {},
  virtualBasics: DraftWorkspaceState["virtualBasics"] = [],
): DraftWorkspaceState {
  return { schemaVersion: 1, placements, virtualBasics };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (reason?: unknown) => void;
  const promise = new Promise<T>((resolvePromise, rejectPromise) => {
    resolve = resolvePromise;
    reject = rejectPromise;
  });
  return { promise, resolve, reject };
}

function makeHost(persistenceId?: string): P2PDraftHost {
  const host = new P2PDraftHost(
    { id: "host" } as never,
    () => () => {},
    { type: "Set", data: { set_pool_json: "{}" } } as never,
    "Premier",
    8,
    "Host",
    "Swiss",
    "Competitive",
    60_000,
    persistenceId,
    "ABCDE",
  );
  const hostInternals = host as unknown as { procedure: unknown; lobbyMetadata: unknown };
  hostInternals.procedure = {
    launch_capability: "None",
    distribution: "PickAndPass",
    commanders_required: 0,
    pick_selection_mode: "Direct",
    packs_per_player: 3,
    min_deck_size: 40,
    post_draft_play: "TournamentPairings",
    match_config: { match_type: "Bo1" },
  };
  hostInternals.lobbyMetadata = {
    source: { type: "Set", data: { layout: { UniformByRound: { codes: ["TST"] } } } },
    pack_count: 3,
    pack_set_codes: ["TST", "TST", "TST"],
    pick_clock: "Timed",
  };
  return host;
}

function persisted(
  snapshots: Record<number, DraftWorkspaceState>,
): PersistedDraftHostSession {
  return {
    persistenceId: "persisted",
    roomCode: "ABCDE",
    kind: "Premier",
    podSize: 8,
    hostDisplayName: "Host",
    tournamentFormat: "Swiss",
    podPolicy: "Competitive",
    seatTokens: {},
    seatNames: { 0: "Host" },
    kickedTokens: [],
    draftStarted: true,
    draftCode: "draft-code",
    draftSessionJson: "{}",
    poolInput: { type: "Set", data: { set_pool_json: "{}" } } as never,
    perSeatWorkspaceSnapshots: snapshots,
  };
}

type PrivateHost = {
  adapter: {
    getViewForSeat: (seat: number) => Promise<DraftPlayerView>;
    importSession?: (json: string, version: number) => Promise<DraftPlayerView>;
    setSeatConnected?: (seat: number, connected: boolean) => Promise<void>;
  };
  perSeatWorkspaceSnapshots: Map<number, DraftWorkspaceState>;
  mutationQueue: Promise<void>;
  persistQueue: Promise<void>;
  persistSessionStrict: () => Promise<void>;
  runDetachedMutation: (label: string, operation: () => Promise<unknown>) => void;
  handleGuestSessionMessage: (seat: number, message: DraftP2PMessage, session: SessionStub) => void;
  recoverSettlementOutbox: (view: DraftPlayerView) => Promise<void>;
  procedure: unknown;
  handleGuestMessage: (seat: number, message: DraftP2PMessage) => Promise<void>;
  handleNewGuest: (session: SessionStub, displayName: string) => Promise<void>;
  handleReconnect: (session: SessionStub, token: string) => Promise<void>;
  seatTokens: Map<number, string>;
  disconnectedSeats: Map<number, { deadlineAt: number; timer: ReturnType<typeof setTimeout> | null }>;
  draftStarted: boolean;
  guestSessions: Map<number, SessionStub>;
};

type SessionStub = {
  send: (message: DraftP2PMessage) => Promise<void>;
  onMessage: (listener: (message: DraftP2PMessage) => void) => () => void;
  onDisconnect: (listener: () => void) => () => void;
  close: () => void;
};

describe("P2P draft workspace persistence", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    // `clearAllMocks` clears calls, not queued once-answers.
    persistenceMocks.loadDraftGuestCapability.mockReset();
    persistenceMocks.loadDraftGuestCapability.mockResolvedValue(null);
  });

  it("serializes guest and host workspace updates with the authoritative mutation queue", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost;
    const firstView = deferred<DraftPlayerView>();
    const lookupOrder: number[] = [];
    privateHost.adapter = {
      getViewForSeat: vi.fn(async (seat) => {
        lookupOrder.push(seat);
        return seat === 1 ? firstView.promise : view("host-card");
      }),
    };
    privateHost.persistSessionStrict = vi.fn(async () => {});
    privateHost.guestSessions.set(1, {
      send: vi.fn(async () => {}), onMessage: () => () => {}, onDisconnect: () => () => {}, close: () => {},
    });

    privateHost.runDetachedMutation("guest message", () => privateHost.handleGuestMessage(1, {
      type: "draft_workspace_update",
      workspaceState: workspace(),
    }));
    await Promise.resolve();
    const hostUpdate = host.updateHostWorkspace(workspace());
    await Promise.resolve();
    expect(lookupOrder).toEqual([1]);

    firstView.resolve(view("guest-card"));
    await hostUpdate;

    expect(lookupOrder).toEqual([1, 0]);
    expect(privateHost.perSeatWorkspaceSnapshots.get(1)?.placements).toHaveProperty("guest-card");
    expect(privateHost.perSeatWorkspaceSnapshots.get(0)?.placements).toHaveProperty("host-card");
    expect(privateHost.persistSessionStrict).toHaveBeenCalledTimes(2);
  });

  it("keeps a later pick behind an in-flight guest workspace update", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost & {
      adapter: PrivateHost["adapter"] & {
        submitPickForSeat: (seat: number, cardInstanceIds: string[]) => Promise<DraftPlayerView>;
        allPicksSubmitted: () => Promise<boolean>;
      };
    };
    const workspaceView = deferred<DraftPlayerView>();
    const order: string[] = [];
    privateHost.draftStarted = true;
    privateHost.adapter = {
      getViewForSeat: vi.fn(async (seat) => {
        if (seat === 1) {
          order.push("workspace-view");
          return workspaceView.promise;
        }
        return { ...view("host"), status: "Drafting" as const, seats: [] };
      }),
      submitPickForSeat: vi.fn(async () => {
        order.push("pick");
        return view("picked");
      }),
      allPicksSubmitted: vi.fn(async () => false),
    };
    privateHost.persistSessionStrict = vi.fn(async () => { order.push("persist-workspace"); });
    privateHost.guestSessions.set(1, {
      send: vi.fn(async () => {}), onMessage: () => () => {}, onDisconnect: () => () => {}, close: () => {},
    });

    privateHost.runDetachedMutation("guest message", () => privateHost.handleGuestMessage(1, {
      type: "draft_workspace_update",
      workspaceState: workspace(),
    }));
    await Promise.resolve();
    const pick = host.submitHostPick(["picked"]);
    await Promise.resolve();

    expect(order).toEqual(["workspace-view"]);

    workspaceView.resolve(view("guest"));
    await pick;

    expect(order.indexOf("persist-workspace")).toBeLessThan(order.indexOf("pick"));
  });

  it("propagates host operation error without poisoning later work", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost;
    privateHost.adapter = {
      getViewForSeat: vi.fn()
        .mockRejectedValueOnce(new Error("view failed"))
        .mockResolvedValue(view("later")),
    };
    privateHost.persistSessionStrict = vi.fn(async () => {});

    await expect(host.updateHostWorkspace(workspace())).rejects.toThrow("view failed");
    expect(privateHost.perSeatWorkspaceSnapshots.size).toBe(0);
    expect(privateHost.persistSessionStrict).not.toHaveBeenCalled();

    await host.updateHostWorkspace(workspace());
    expect(privateHost.perSeatWorkspaceSnapshots.get(0)?.placements).toHaveProperty("later");
    expect(privateHost.persistSessionStrict).toHaveBeenCalledOnce();
  });

  it("derives a seat's suggestion from its reconciled retained main deck", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost & {
      adapter: PrivateHost["adapter"] & {
        suggestLandsForSeat: (seat: number, spells: string[]) => Promise<Record<string, number>>;
      };
    };
    const freshView = { ...view("guest-card"), status: "Deckbuilding" as const };
    privateHost.adapter = {
      getViewForSeat: vi.fn(async () => freshView),
      suggestLandsForSeat: vi.fn(async () => ({ Mountain: 17 })),
    };
    privateHost.persistSessionStrict = vi.fn(async () => {});
    privateHost.perSeatWorkspaceSnapshots.set(1, workspace({
      "guest-card": { zone: "deck", row: 0, column: 0, order: 0 },
      stale: { zone: "deck", row: 0, column: 0, order: 1 },
    }));

    await expect(host.suggestLandsForSeat(1)).resolves.toEqual({ Mountain: 17 });
    expect(privateHost.adapter.suggestLandsForSeat).toHaveBeenCalledWith(1, ["Card guest-card"]);
    expect(privateHost.persistSessionStrict).toHaveBeenCalledOnce();
  });

  it("refuses host-local suggestions outside deckbuilding before wasm", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost & {
      adapter: PrivateHost["adapter"] & {
        suggestLandsForSeat: (seat: number, spells: string[]) => Promise<Record<string, number>>;
      };
    };
    privateHost.adapter = {
      getViewForSeat: vi.fn(async () => ({ ...view("guest-card"), status: "Drafting" as const })),
      suggestLandsForSeat: vi.fn(async () => ({})),
    };

    await expect(host.suggestLandsForSeat(0)).rejects.toThrow("only during deckbuilding");
    expect(privateHost.adapter.suggestLandsForSeat).not.toHaveBeenCalled();
  });

  it("bounds guest land suggestions before the authoritative queue and releases the live reservation", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost & {
      adapter: PrivateHost["adapter"] & {
        suggestLandsForSeat: (seat: number, spells: string[]) => Promise<Record<string, number>>;
        submitDeckForSeat: (seat: number, mainDeck: string[], commanders: string[]) => Promise<DraftPlayerView>;
      };
    };
    const firstView = deferred<DraftPlayerView>();
    const sent: DraftP2PMessage[] = [];
    const operationOrder: string[] = [];
    const session: SessionStub = {
      send: vi.fn(async (message) => { sent.push(message); }),
      onMessage: () => () => {}, onDisconnect: () => () => {}, close: () => {},
    };
    privateHost.guestSessions.set(1, session);
    privateHost.perSeatWorkspaceSnapshots.set(1, workspace({
      "guest-card": { zone: "deck", row: 0, column: 0, order: 0 },
    }));
    privateHost.adapter = {
      getViewForSeat: vi.fn()
        .mockResolvedValueOnce(firstView.promise)
        .mockImplementation(async (seat) => seat === 0
          ? {
            ...view("host-card"),
            seats: [{ has_submitted_deck: false }],
          } as DraftPlayerView
          : { ...view("guest-card"), status: "Deckbuilding" }),
      suggestLandsForSeat: vi.fn(async () => {
        operationOrder.push("suggestion");
        return { Mountain: 17 };
      }),
      submitDeckForSeat: vi.fn(async () => {
        operationOrder.push("deck");
        return {
          ...view("host-card"),
          seats: [{ has_submitted_deck: false }],
        } as DraftPlayerView;
      }),
    };
    privateHost.persistSessionStrict = vi.fn(async () => {});
    privateHost.draftStarted = true;

    privateHost.handleGuestSessionMessage(1, { type: "draft_suggest_lands", requestId: "first" }, session);
    await Promise.resolve();
    privateHost.handleGuestSessionMessage(1, { type: "draft_suggest_lands", requestId: "first" }, session);
    privateHost.handleGuestSessionMessage(1, { type: "draft_suggest_lands", requestId: "second" }, session);

    expect(privateHost.adapter.getViewForSeat).toHaveBeenCalledTimes(1);
    expect(sent).toEqual([{
      type: "draft_suggest_lands_rejected",
      requestId: "second",
      reason: "A land suggestion is already in progress",
    }]);

    const deckSubmission = host.submitHostDeck([], []);
    await Promise.resolve();
    expect(operationOrder).toEqual([]);

    firstView.resolve({ ...view("guest-card"), status: "Deckbuilding" });
    await deckSubmission;
    expect(privateHost.adapter.suggestLandsForSeat).toHaveBeenCalledTimes(1);
    expect(operationOrder).toEqual(["suggestion", "deck"]);
    expect(sent).toContainEqual({ type: "draft_suggest_lands_result", requestId: "first", lands: { Mountain: 17 } });

    privateHost.handleGuestSessionMessage(1, { type: "draft_suggest_lands", requestId: "third" }, session);
    await privateHost.mutationQueue;
    expect(privateHost.adapter.suggestLandsForSeat).toHaveBeenCalledTimes(2);
  });

  it("enforces guest land-suggestion admission through the production session callback", async () => {
    let acceptConnection: ((connection: unknown) => void) | undefined;
    const host = new P2PDraftHost(
      { id: "host" } as never,
      (handler) => {
        acceptConnection = handler as (connection: unknown) => void;
        return () => {};
      },
      { type: "Set", data: { set_pool_json: "{}" } } as never,
      "Premier",
      8,
      "Host",
      "Swiss",
      "Competitive",
    );
    const privateHost = host as unknown as PrivateHost & {
      adapter: PrivateHost["adapter"] & {
        draftProcedure: () => Promise<{ packs_per_player: number; min_deck_size: number; launch_capability: "None"; commanders_required: number; pick_selection_mode: "Direct"; match_config: { match_type: "Bo1" } }>;
        suggestLandsForSeat: (seat: number, spells: string[]) => Promise<Record<string, number>>;
        submitDeckForSeat: (seat: number, mainDeck: string[], commanders: string[]) => Promise<DraftPlayerView>;
      };
    };
    const firstView = deferred<DraftPlayerView>();
    const operationOrder: string[] = [];
    privateHost.adapter.draftProcedure = vi.fn(async () => ({
      packs_per_player: 3,
      min_deck_size: 40,
      launch_capability: "None",
      distribution: "PickAndPass",
      commanders_required: 0,
      pick_selection_mode: "Direct",
      post_draft_play: "TournamentPairings",
      match_config: { match_type: "Bo1" },
    } as const));
    (privateHost.adapter as unknown as Record<string, unknown>).draftLobbyMetadata = vi.fn(async () => ({
      source: { type: "Set", data: { layout: { UniformByRound: { codes: ["TST"] } } } },
      pack_count: 3,
      pack_set_codes: ["TST", "TST", "TST"],
      pick_clock: "Timed",
    }));
    privateHost.adapter.getViewForSeat = vi.fn()
      .mockResolvedValueOnce(firstView.promise)
      .mockImplementation(async (seat) => seat === 0
        ? { ...view("host-card"), seats: [{ has_submitted_deck: false }] } as DraftPlayerView
        : { ...view("guest-card"), status: "Deckbuilding" });
    privateHost.adapter.suggestLandsForSeat = vi.fn(async () => {
      operationOrder.push("suggestion");
      return { Mountain: 17 };
    });
    privateHost.adapter.submitDeckForSeat = vi.fn(async () => {
      operationOrder.push("deck");
      return { ...view("host-card"), seats: [{ has_submitted_deck: false }] } as DraftPlayerView;
    });
    privateHost.persistSessionStrict = vi.fn(async () => {});
    const connection = new FakeDraftDataConnection();

    await host.initialize();
    if (!acceptConnection) throw new Error("Host did not install a guest connection handler");
    acceptConnection(connection);
    await connection.receiveRaw(await encodeDraftWireMessage({
      type: "draft_join",
      draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      displayName: "Guest",
    }));
    await privateHost.mutationQueue;
    privateHost.draftStarted = true;
    privateHost.perSeatWorkspaceSnapshots.set(1, workspace({
      "guest-card": { zone: "deck", row: 0, column: 0, order: 0 },
    }));
    connection.sentRaw.length = 0;

    await connection.receiveRaw(await encodeDraftWireMessage({ type: "draft_suggest_lands", requestId: "first" }));
    await connection.receiveRaw(await encodeDraftWireMessage({ type: "draft_suggest_lands", requestId: "first" }));
    await connection.receiveRaw(await encodeDraftWireMessage({ type: "draft_suggest_lands", requestId: "second" }));
    const deckSubmission = host.submitHostDeck([], []);
    await Promise.resolve();

    expect(privateHost.adapter.getViewForSeat).toHaveBeenCalledTimes(1);
    expect(operationOrder).toEqual([]);
    await vi.waitFor(async () => expect(await Promise.all(connection.sentRaw.map(decodeDraftWireMessage))).toContainEqual({
      type: "draft_suggest_lands_rejected",
      requestId: "second",
      reason: "A land suggestion is already in progress",
    }));

    firstView.resolve({ ...view("guest-card"), status: "Deckbuilding" });
    await deckSubmission;
    expect(operationOrder).toEqual(["suggestion", "deck"]);
    expect(await Promise.all(connection.sentRaw.map(decodeDraftWireMessage))).toContainEqual({
      type: "draft_suggest_lands_result",
      requestId: "first",
      lands: { Mountain: 17 },
    });
  });

  it("ignores old-session land suggestions without replacing a reconnect reservation", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost & {
      adapter: PrivateHost["adapter"] & {
        suggestLandsForSeat: (seat: number, spells: string[]) => Promise<Record<string, number>>;
      };
    };
    const blockedView = deferred<DraftPlayerView>();
    const oldSession: SessionStub = {
      send: vi.fn(async () => {}), onMessage: () => () => {}, onDisconnect: () => () => {}, close: () => {},
    };
    const replacementSession: SessionStub = {
      send: vi.fn(async () => {}), onMessage: () => () => {}, onDisconnect: () => () => {}, close: () => {},
    };
    privateHost.perSeatWorkspaceSnapshots.set(1, workspace({
      "guest-card": { zone: "deck", row: 0, column: 0, order: 0 },
    }));
    privateHost.adapter = {
      getViewForSeat: vi.fn(() => blockedView.promise),
      suggestLandsForSeat: vi.fn(async () => ({ Island: 17 })),
    };
    privateHost.guestSessions.set(1, oldSession);
    privateHost.handleGuestSessionMessage(1, { type: "draft_suggest_lands", requestId: "old" }, oldSession);
    await Promise.resolve();
    privateHost.guestSessions.set(1, replacementSession);
    privateHost.handleGuestSessionMessage(1, { type: "draft_suggest_lands", requestId: "replacement" }, replacementSession);
    privateHost.handleGuestSessionMessage(1, { type: "draft_suggest_lands", requestId: "stale" }, oldSession);

    expect(privateHost.adapter.getViewForSeat).toHaveBeenCalledTimes(1);
    expect(oldSession.send).not.toHaveBeenCalled();
    expect(replacementSession.send).not.toHaveBeenCalled();

    blockedView.resolve({ ...view("guest-card"), status: "Deckbuilding" });
    await privateHost.mutationQueue;
    expect(privateHost.adapter.suggestLandsForSeat).toHaveBeenCalledTimes(1);
    expect(oldSession.send).not.toHaveBeenCalled();
    expect(replacementSession.send).toHaveBeenCalledWith(expect.objectContaining({
      type: "draft_suggest_lands_result",
      requestId: "replacement",
    }));
  });

  it("reports guest validation error and processes the next update", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost;
    const sent: DraftP2PMessage[] = [];
    privateHost.adapter = { getViewForSeat: vi.fn(async () => view("valid")) };
    privateHost.persistSessionStrict = vi.fn(async () => {});
    privateHost.guestSessions.set(1, {
      send: vi.fn(async (message) => { sent.push(message); }),
      onMessage: () => () => {}, onDisconnect: () => () => {},
      close: () => {},
    });

    privateHost.runDetachedMutation("guest message", () => privateHost.handleGuestMessage(1, {
      type: "draft_workspace_update",
      workspaceState: workspace({ bad: { zone: "deck", row: 2, column: 0, order: 0 } }),
    }));
    privateHost.runDetachedMutation("guest message", () => privateHost.handleGuestMessage(1, {
      type: "draft_workspace_update",
      workspaceState: workspace(),
    }));
    await privateHost.mutationQueue;

    expect(sent).toEqual([{ type: "draft_error", reason: "placement bad has an invalid row" }]);
    expect(privateHost.perSeatWorkspaceSnapshots.get(1)?.placements).toHaveProperty("valid");
    expect(privateHost.persistSessionStrict).toHaveBeenCalledOnce();
  });

  it("rejects an unknown-placement flood before snapshotting or persisting", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost;
    const sent: DraftP2PMessage[] = [];
    privateHost.adapter = { getViewForSeat: vi.fn(async () => view("only-card")) };
    privateHost.persistSessionStrict = vi.fn(async () => {});
    privateHost.guestSessions.set(1, {
      send: vi.fn(async (message) => { sent.push(message); }),
      onMessage: () => () => {}, onDisconnect: () => () => {}, close: () => {},
    });
    const placements = Object.fromEntries(
      Array.from({ length: 1002 }, (_, index) => [
        `unknown-${index}`,
        { zone: "deck" as const, row: 0, column: 0, order: index },
      ]),
    );

    privateHost.runDetachedMutation("guest message", () => privateHost.handleGuestMessage(1, {
      type: "draft_workspace_update",
      workspaceState: workspace(placements),
    }));
    await privateHost.mutationQueue;

    expect(sent).toEqual([{ type: "draft_error", reason: "placements cannot exceed 1001 entries" }]);
    expect(privateHost.perSeatWorkspaceSnapshots.has(1)).toBe(false);
    expect(privateHost.persistSessionStrict).not.toHaveBeenCalled();
  });

  it("rechecks the source session after a workspace view await", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost & {
      applyWorkspaceUpdate: (
        seat: number,
        state: DraftWorkspaceState,
        sourceSession?: SessionStub,
      ) => Promise<void>;
    };
    const blockedView = deferred<DraftPlayerView>();
    privateHost.adapter = {
      getViewForSeat: vi.fn()
        .mockResolvedValueOnce(blockedView.promise)
        .mockResolvedValue(view("later")),
    };
    privateHost.persistSessionStrict = vi.fn(async () => {});
    const oldSession: SessionStub = {
      send: vi.fn(async () => {}), onMessage: () => () => {}, onDisconnect: () => () => {}, close: () => {},
    };
    const newSession: SessionStub = {
      send: vi.fn(async () => {}), onMessage: () => () => {}, onDisconnect: () => () => {}, close: () => {},
    };
    privateHost.guestSessions.set(1, oldSession);
    const stale = privateHost.applyWorkspaceUpdate(1, workspace(), oldSession);
    privateHost.guestSessions.set(1, newSession);
    blockedView.resolve(view("stale"));
    await stale;
    expect(privateHost.perSeatWorkspaceSnapshots.has(1)).toBe(false);
    expect(privateHost.persistSessionStrict).not.toHaveBeenCalled();

    await privateHost.applyWorkspaceUpdate(1, workspace(), newSession);
    expect(privateHost.perSeatWorkspaceSnapshots.get(1)?.placements).toHaveProperty("later");
    expect(privateHost.persistSessionStrict).toHaveBeenCalledOnce();
  });

  it("normalizes stale, missing, and collision identities without error", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost;
    privateHost.adapter = { getViewForSeat: vi.fn(async () => view("kept", "missing", "collision")) };
    privateHost.persistSessionStrict = vi.fn(async () => {});

    await host.updateHostWorkspace(workspace(
      {
        kept: { zone: "sideboard", row: 1, column: 4, order: 7 },
        stale: { zone: "deck", row: 0, column: 0, order: 2 },
        collision: { zone: "deck", row: 0, column: 0, order: 3 },
      },
      [
        { instanceId: "virtual", name: "Island" },
        { instanceId: "collision", name: "Plains" },
      ],
    ));

    expect(host.getHostWorkspaceState()).toEqual(workspace(
      {
        kept: { zone: "sideboard", row: 1, column: 4, order: 7 },
        collision: { zone: "deck", row: 0, column: 0, order: 3 },
        missing: { zone: "sideboard", row: 0, column: 0, order: 0 },
        virtual: { zone: "deck", row: 0, column: 0, order: 4 },
      },
      [{ instanceId: "virtual", name: "Island" }],
    ));
    expect(privateHost.persistSessionStrict).toHaveBeenCalledOnce();
  });

  it("restores and reconciles seat zero before returning the view", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost;
    const importedView = deferred<DraftPlayerView>();
    privateHost.adapter = { importSession: vi.fn(() => importedView.promise), getViewForSeat: vi.fn() };
    privateHost.persistSessionStrict = vi.fn(async () => {});
    privateHost.recoverSettlementOutbox = vi.fn(async () => {});
    const recordedSortLayouts = { deck: { sort: "color", columnCount: 2, columns: { colorless: 1 } } } as const;
    const restore = host.restoreFromPersisted(persisted({
      0: {
        ...workspace({ stale: { zone: "deck", row: 0, column: 0, order: 0 } }),
        recordedSortLayouts,
      },
      1: workspace(),
    }));

    expect(host.getHostWorkspaceState()?.placements).toHaveProperty("stale");
    importedView.resolve(view("fresh"));
    await expect(restore).resolves.toBeDefined();
    expect(host.getHostWorkspaceState()?.placements).toEqual({
      fresh: { zone: "sideboard", row: 0, column: 0, order: 0 },
    });
    expect(host.getHostWorkspaceState()?.recordedSortLayouts).toEqual(recordedSortLayouts);
    expect(privateHost.perSeatWorkspaceSnapshots.has(1)).toBe(true);
    expect(privateHost.persistSessionStrict).toHaveBeenCalledOnce();
  });

  it("repairs a retained Pool grant without moving its same-name physical copy", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost;
    const piper = "The Prismatic Piper";
    const initial = view("drafted");
    const imported = {
      ...initial,
      pool: initial.pool.map((card) => ({ ...card, name: piper })),
      grantable_commander_fillers: [{ card_name: piper, max_copies: 2 }],
    };
    privateHost.adapter = { importSession: vi.fn(async () => imported), getViewForSeat: vi.fn() };
    privateHost.persistSessionStrict = vi.fn(async () => {});
    privateHost.recoverSettlementOutbox = vi.fn(async () => {});
    const drafted = { zone: "sideboard", row: 1, column: 3, order: 7 } as const;
    const kept = { zone: "deck", row: 0, column: 0, order: 0 } as const;

    await host.restoreFromPersisted(persisted({ 0: workspace({
      drafted, displaced: { ...drafted, order: 8 }, kept,
    }, [{ instanceId: "displaced", name: piper }, { instanceId: "kept", name: piper }]) }));
    expect(host.getHostWorkspaceState()).toEqual(workspace({ drafted, kept }, [{ instanceId: "kept", name: piper }]));
    expect(privateHost.persistSessionStrict).toHaveBeenCalledOnce();
  });

  it("leaves unchanged and missing seat-zero restores unpersisted", async () => {
    const cases: Array<Record<number, DraftWorkspaceState>> = [
      { 0: workspace({ kept: { zone: "deck", row: 0, column: 0, order: 0 } }) },
      {},
    ];
    for (const snapshots of cases) {
      const host = makeHost();
      const privateHost = host as unknown as PrivateHost;
      privateHost.adapter = {
        importSession: vi.fn(async () => view(...("0" in snapshots ? ["kept"] : []))),
        getViewForSeat: vi.fn(),
      };
      privateHost.persistSessionStrict = vi.fn(async () => {});
      privateHost.recoverSettlementOutbox = vi.fn(async () => {});

      await host.restoreFromPersisted(persisted(snapshots));
      expect(privateHost.persistSessionStrict).not.toHaveBeenCalled();
      expect(host.getHostWorkspaceState()).toEqual("0" in snapshots ? snapshots[0] : null);
    }
  });

  it("drops only a corrupt seat-zero restore before returning", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost;
    privateHost.adapter = {
      importSession: vi.fn(async () => view()),
      getViewForSeat: vi.fn(),
    };
    privateHost.persistSessionStrict = vi.fn(async () => {});
    privateHost.recoverSettlementOutbox = vi.fn(async () => {});

    await host.restoreFromPersisted(persisted({
      0: workspace({ bad: { zone: "deck", row: 2, column: 0, order: 0 } }),
      1: workspace(),
    }));

    expect(host.getHostWorkspaceState()).toBeNull();
    expect(privateHost.perSeatWorkspaceSnapshots.has(1)).toBe(true);
    expect(privateHost.persistSessionStrict).toHaveBeenCalledOnce();
  });

  it("persists the complete per-seat snapshot map", async () => {
    const host = makeHost("persisted");
    const privateHost = host as unknown as PrivateHost;
    privateHost.adapter = {
      getViewForSeat: vi.fn(async (seat) => view(`card-${seat}`)),
    };
    privateHost.perSeatWorkspaceSnapshots.set(1, workspace());

    await host.updateHostWorkspace(workspace());
    await privateHost.persistQueue;

    expect(persistenceMocks.saveDraftHostSession).toHaveBeenCalledWith(
      "persisted",
      expect.objectContaining({
        perSeatWorkspaceSnapshots: {
          0: expect.objectContaining({ placements: expect.objectContaining({ "card-0": expect.anything() }) }),
          1: workspace(),
        },
      }),
    );
  });

  it("sends explicit null to a new guest", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost;
    const sent: DraftP2PMessage[] = [];
    const session: SessionStub = {
      send: vi.fn(async (message) => { sent.push(message); }),
      onMessage: () => () => {}, onDisconnect: () => () => {},
      close: () => {},
    };

    await privateHost.handleNewGuest(session, "Guest");

    expect(sent[0]).toMatchObject({
      type: "draft_welcome",
      draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      workspaceState: null,
    });
  });

  it("reconnects with only the authenticated seat snapshot", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost;
    const acknowledgement = deferred<DraftP2PMessage>();
    const lookups: number[] = [];
    privateHost.draftStarted = true;
    privateHost.seatTokens.set(1, "seat-1-token");
    privateHost.disconnectedSeats.set(1, { deadlineAt: Date.now() + 60_000, timer: null });
    privateHost.perSeatWorkspaceSnapshots = new Map([
      [0, workspace({ host: { zone: "deck", row: 0, column: 0, order: 0 } })],
      [1, workspace({ own: { zone: "deck", row: 0, column: 0, order: 0 } })],
      [2, workspace({ other: { zone: "deck", row: 0, column: 0, order: 0 } })],
    ]);
    privateHost.adapter = {
      setSeatConnected: vi.fn(async () => {}),
      getViewForSeat: vi.fn(async (seat) => {
        lookups.push(seat);
        return view("own");
      }),
    };
    const session: SessionStub = {
      send: vi.fn(async (message) => {
        if (message.type === "draft_reconnect_ack") acknowledgement.resolve(message);
      }),
      onMessage: () => () => {}, onDisconnect: () => () => {},
      close: () => {},
    };

    void privateHost.handleReconnect(session, "seat-1-token");
    const message = await acknowledgement.promise;

    expect(lookups[0]).toBe(1);
    expect(message).toMatchObject({
      type: "draft_reconnect_ack",
      seatIndex: 1,
      workspaceState: privateHost.perSeatWorkspaceSnapshots.get(1),
    });
    expect(JSON.stringify(message)).not.toContain("host");
    expect(JSON.stringify(message)).not.toContain("other");
  });

  it("guest validates before the session guard and sends complete state", async () => {
    const guest = new P2PDraftGuest(
      {} as never, "host", {} as never, { kind: "new", roomCode: "ABCDE", displayName: "Guest" },
    );
    const invalid = workspace({ bad: { zone: "deck", row: 2, column: 0, order: 0 } });
    await expect(guest.updateWorkspace(invalid)).rejects.toThrow("invalid row");
    await expect(guest.updateWorkspace(workspace())).rejects.toThrow("Not connected");

    const send = vi.fn(async () => {});
    (guest as unknown as { session: { send: typeof send } }).session = { send };
    await guest.updateWorkspace(workspace());
    expect(send).toHaveBeenCalledWith({
      type: "draft_workspace_update",
      workspaceState: workspace(),
    });
    send.mockRejectedValueOnce(new Error("send failed"));
    await expect(guest.updateWorkspace(workspace())).rejects.toThrow("send failed");
  });

  it.each(["new", "reconnect"] as const)("guest resolves persistence before restoration, lifecycle, view, and outbox events (%s)", async (kind) => {
    const conn = new FakeDraftDataConnection();
    const guest = new P2PDraftGuest(
      {} as never, "host", conn as never,
      kind === "new"
        ? { kind, roomCode: "ABCDE", displayName: "Guest" }
        : { kind, roomCode: "ABCDE", displayName: "Guest", draftToken: "token" },
    );
    const events: string[] = [];
    guest.onEvent((event) => events.push(`${event.type}:${"workspaceState" in event ? String(event.workspaceState === null) : ""}`));
    const saved = deferred<void>();
    persistenceMocks.saveDraftGuestSession.mockReturnValueOnce(saved.promise);
    let eventsAtReplay: string[] = [];
    persistenceMocks.loadDraftDeckSubmission.mockImplementationOnce(async () => {
      eventsAtReplay = [...events];
      return null;
    });
    const restored = workspace({ two: { zone: "sideboard", row: 1, column: 2, order: 0 } });
    const fields = {
      draftProtocolVersion: DRAFT_PROTOCOL_VERSION,
      seatIndex: 1,
      view: view(kind === "new" ? "one" : "two"),
      draftCode: "code",
      workspaceState: kind === "new" ? null : restored,
    };
    const message: DraftP2PMessage = kind === "new"
      ? { type: "draft_welcome", draftToken: "token", ...fields }
      : { type: "draft_reconnect_ack", ...fields };
    const initialized = guest.initialize();
    const received = conn.receiveRaw(await encodeDraftWireMessage(message));
    await vi.waitFor(() => expect(persistenceMocks.saveDraftGuestSession).toHaveBeenCalledOnce());
    expect(events).toEqual([]);
    expect(persistenceMocks.loadDraftDeckSubmission).not.toHaveBeenCalled();

    saved.resolve();
    await Promise.all([received, initialized]);

    expect(events).toEqual(kind === "new"
      ? ["recoveryCommitted:", "workspaceRestored:true", "joined:", "viewUpdated:"]
      : ["recoveryCommitted:", "workspaceRestored:false", "reconnected:", "viewUpdated:"]);
    expect(eventsAtReplay).toEqual(events);
    guest.dispose();
  });

  it("restores an exact host-owned update through reconnect to the guest", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost;
    const initial = workspace({
      card: { zone: "sideboard", row: 1, column: 5, order: 0 },
    });
    const state: DraftWorkspaceState = {
      ...initial,
      recordedSortLayouts: { deck: { sort: "color", columnCount: 2, columns: { colorless: 1 } } },
    };
    privateHost.adapter = {
      setSeatConnected: vi.fn(async () => {}),
      getViewForSeat: vi.fn(async () => view("card")),
    };
    privateHost.persistSessionStrict = vi.fn(async () => {});
    await host.updateHostWorkspace(initial);
    expect(host.getHostWorkspaceState()).toEqual(initial);
    expect(projectWorkspaceMainDeck(initial, view("card").pool)).toEqual([]);
    await privateHost.handleGuestMessage(1, {
      type: "draft_workspace_update",
      workspaceState: initial,
    });
    await privateHost.handleGuestMessage(1, {
      type: "draft_workspace_update",
      workspaceState: state,
    });
    await privateHost.mutationQueue;
    expect(privateHost.persistSessionStrict).toHaveBeenCalledTimes(3);
    privateHost.draftStarted = true;
    privateHost.seatTokens.set(1, "seat-1-token");
    privateHost.disconnectedSeats.set(1, { deadlineAt: Date.now() + 60_000, timer: null });
    const acknowledgement = deferred<DraftP2PMessage>();
    const session: SessionStub = {
      send: vi.fn(async (message) => {
        if (message.type === "draft_reconnect_ack") acknowledgement.resolve(message);
      }),
      onMessage: () => () => {}, onDisconnect: () => () => {},
      close: () => {},
    };
    void privateHost.handleReconnect(session, "seat-1-token");

    const message = await acknowledgement.promise;
    expect(message).toMatchObject({ workspaceState: state });
    const conn = new FakeDraftDataConnection();
    const guest = new P2PDraftGuest(
      {} as never,
      "host",
      conn as never,
      { kind: "reconnect", roomCode: "ABCDE", displayName: "Guest", draftToken: "seat-1-token" },
    );
    const restored = deferred<DraftWorkspaceState | null>();
    guest.onEvent((event) => {
      if (event.type === "workspaceRestored") restored.resolve(event.workspaceState);
    });
    const initialized = guest.initialize();
    await conn.receiveRaw(await encodeDraftWireMessage(message));
    await initialized;
    await expect(restored.promise).resolves.toEqual(state);
    expect(projectWorkspaceMainDeck((await restored.promise)!, view("card").pool)).toEqual([]);
    guest.dispose();
  });

  it("reconnect defensively drops only a corrupt bound entry", async () => {
    const host = makeHost();
    const privateHost = host as unknown as PrivateHost;
    const acknowledgement = deferred<DraftP2PMessage>();
    privateHost.draftStarted = true;
    privateHost.seatTokens.set(1, "seat-1-token");
    privateHost.disconnectedSeats.set(1, { deadlineAt: Date.now() + 60_000, timer: null });
    privateHost.perSeatWorkspaceSnapshots = new Map([
      [1, workspace({ bad: { zone: "deck", row: 2, column: 0, order: 0 } })],
      [2, workspace()],
    ]);
    privateHost.adapter = {
      setSeatConnected: vi.fn(async () => {}),
      getViewForSeat: vi.fn(async () => view()),
    };
    privateHost.persistSessionStrict = vi.fn(async () => {});
    const session: SessionStub = {
      send: vi.fn(async (message) => {
        if (message.type === "draft_reconnect_ack") acknowledgement.resolve(message);
      }),
      onMessage: () => () => {}, onDisconnect: () => () => {},
      close: () => {},
    };

    void privateHost.handleReconnect(session, "seat-1-token");
    await expect(acknowledgement.promise).resolves.toMatchObject({ workspaceState: null });
    expect(privateHost.perSeatWorkspaceSnapshots.has(1)).toBe(false);
    expect(privateHost.perSeatWorkspaceSnapshots.has(2)).toBe(true);
    // The reconnect durably records the handoff before persisting removal of
    // the corrupt workspace entry.
    expect(privateHost.persistSessionStrict).toHaveBeenCalledTimes(3);
  });

  describe("a land suggestion the authoritative queue refuses", () => {
    type SuggestionHost = PrivateHost & {
      guestLandSuggestionReservations: Map<number, unknown>;
      blockUncompensatedResult: (reason: string) => void;
      adapter: PrivateHost["adapter"] & {
        suggestLandsForSeat: (seat: number, spells: string[]) => Promise<Record<string, number>>;
        exportSession: () => Promise<string>;
      };
    };

    function stubSession(sent: DraftP2PMessage[]): SessionStub {
      return {
        send: vi.fn(async (message) => { sent.push(message); }),
        onMessage: () => () => {}, onDisconnect: () => () => {}, close: () => {},
      };
    }

    function suggestionHost(persistenceId: string, session: SessionStub): SuggestionHost {
      const privateHost = makeHost(persistenceId) as unknown as SuggestionHost;
      privateHost.guestSessions.set(1, session);
      privateHost.perSeatWorkspaceSnapshots.set(1, workspace({
        "guest-card": { zone: "deck", row: 0, column: 0, order: 0 },
      }));
      privateHost.adapter = {
        getViewForSeat: vi.fn(async () => ({ ...view("guest-card"), status: "Deckbuilding" }) as DraftPlayerView),
        suggestLandsForSeat: vi.fn(async () => ({ Island: 17 })),
        exportSession: vi.fn(async () => "{}"),
      };
      privateHost.draftStarted = true;
      return privateHost;
    }

    /** Leaves the host with a result whose snapshot write failed, so the next queued operation's pre-flush fails too. */
    async function leaveResultPending(privateHost: SuggestionHost): Promise<void> {
      persistenceMocks.saveDraftHostSession.mockRejectedValueOnce(new Error("disk unavailable"));
      await expect(privateHost.persistSessionStrict()).rejects.toThrow("disk unavailable");
    }

    it("answers the request with its own id and lets the same connection ask again once storage recovers", async () => {
      onTestFinished(() => {
        persistenceMocks.saveDraftHostSession.mockReset();
        persistenceMocks.saveDraftHostSession.mockResolvedValue(undefined);
      });
      const sent: DraftP2PMessage[] = [];
      const session = stubSession(sent);
      const privateHost = suggestionHost("pod-land-refused", session);
      await leaveResultPending(privateHost);
      persistenceMocks.saveDraftHostSession.mockRejectedValueOnce(new Error("disk unavailable"));

      privateHost.handleGuestSessionMessage(1, { type: "draft_suggest_lands", requestId: "first" }, session);
      await vi.waitFor(() => expect(sent).toContainEqual({
        type: "draft_suggest_lands_rejected", requestId: "first", reason: "disk unavailable",
      }));
      // The pre-flush ran (the failed save and the refused one) and no suggestion was computed.
      expect(persistenceMocks.saveDraftHostSession).toHaveBeenCalledTimes(2);
      expect(privateHost.adapter.suggestLandsForSeat).not.toHaveBeenCalled();
      await vi.waitFor(() => expect(privateHost.guestLandSuggestionReservations.size).toBe(0));

      sent.length = 0;
      privateHost.handleGuestSessionMessage(1, { type: "draft_suggest_lands", requestId: "second" }, session);
      await vi.waitFor(() => expect(sent).toContainEqual({
        type: "draft_suggest_lands_result", requestId: "second", lands: { Island: 17 },
      }));
      expect(sent).not.toContainEqual(expect.objectContaining({ type: "draft_suggest_lands_rejected" }));
      expect(privateHost.adapter.suggestLandsForSeat).toHaveBeenCalledOnce();
    });

    it("answers a blocked host's refusal and releases the reservation for the next request", async () => {
      const sent: DraftP2PMessage[] = [];
      const session = stubSession(sent);
      const privateHost = suggestionHost("pod-land-blocked", session);
      privateHost.blockUncompensatedResult("storage lost");

      for (const requestId of ["first", "second"]) {
        privateHost.handleGuestSessionMessage(1, { type: "draft_suggest_lands", requestId }, session);
        await vi.waitFor(() => expect(sent).toContainEqual({
          type: "draft_suggest_lands_rejected", requestId, reason: "storage lost",
        }));
        await vi.waitFor(() => expect(privateHost.guestLandSuggestionReservations.size).toBe(0));
      }
      expect(privateHost.adapter.suggestLandsForSeat).not.toHaveBeenCalled();
    });

    it("leaves a replacement session's reservation alone and tells the replaced session nothing", async () => {
      const heldSave = deferred<void>();
      onTestFinished(() => {
        heldSave.resolve();
        persistenceMocks.saveDraftHostSession.mockReset();
        persistenceMocks.saveDraftHostSession.mockResolvedValue(undefined);
      });
      const oldSent: DraftP2PMessage[] = [];
      const newSent: DraftP2PMessage[] = [];
      const oldSession = stubSession(oldSent);
      const newSession = stubSession(newSent);
      const privateHost = suggestionHost("pod-land-replaced", oldSession);
      await leaveResultPending(privateHost);
      persistenceMocks.saveDraftHostSession.mockImplementationOnce(() => heldSave.promise);

      privateHost.handleGuestSessionMessage(1, { type: "draft_suggest_lands", requestId: "old" }, oldSession);
      await vi.waitFor(() => expect(persistenceMocks.saveDraftHostSession).toHaveBeenCalledTimes(2));
      privateHost.guestSessions.set(1, newSession);
      privateHost.handleGuestSessionMessage(1, { type: "draft_suggest_lands", requestId: "new" }, newSession);
      expect(privateHost.guestLandSuggestionReservations.size).toBe(1);
      heldSave.reject(new Error("disk unavailable"));

      await vi.waitFor(() => expect(newSent).toContainEqual({
        type: "draft_suggest_lands_result", requestId: "new", lands: { Island: 17 },
      }));
      expect(oldSent).toEqual([]);
      expect(privateHost.adapter.suggestLandsForSeat).toHaveBeenCalledOnce();
      await vi.waitFor(() => expect(privateHost.guestLandSuggestionReservations.size).toBe(0));
    });

    it("sends nothing and keeps no reservation when the host is retired while the request waits", async () => {
      const heldSave = deferred<void>();
      onTestFinished(() => {
        heldSave.resolve();
        persistenceMocks.saveDraftHostSession.mockReset();
        persistenceMocks.saveDraftHostSession.mockResolvedValue(undefined);
      });
      const sent: DraftP2PMessage[] = [];
      const session = stubSession(sent);
      const privateHost = suggestionHost("pod-land-retired", session);
      await leaveResultPending(privateHost);
      persistenceMocks.saveDraftHostSession.mockImplementationOnce(() => heldSave.promise);

      privateHost.handleGuestSessionMessage(1, { type: "draft_suggest_lands", requestId: "queued" }, session);
      await vi.waitFor(() => expect(persistenceMocks.saveDraftHostSession).toHaveBeenCalledTimes(2));
      expect(privateHost.guestLandSuggestionReservations.size).toBe(1);
      (privateHost as unknown as P2PDraftHost).retireInstallation();
      heldSave.reject(new Error("disk unavailable"));
      await privateHost.mutationQueue;
      await vi.waitFor(() => expect(privateHost.guestLandSuggestionReservations.size).toBe(0));
      expect(sent).toEqual([]);
      expect(privateHost.adapter.suggestLandsForSeat).not.toHaveBeenCalled();
    });
  });
});
