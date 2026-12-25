/**
 * Tests for DraftPodHostAdapter and DraftPodGuestAdapter.
 *
 * Verifies the lifecycle wrapper layer: event mapping, status transitions,
 * and clean delegation to P2PDraftHost/P2PDraftGuest. The underlying
 * PeerJS and WASM layers are mocked — protocol-level tests live in
 * `draftProtocol.test.ts` and `draftPersistence.test.ts`.
 */

import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";

import { DraftPodHostAdapter } from "../draftPodHostAdapter";
import type {
  DraftPodHostConfig,
  DraftPodHostEvent,
  DraftPodHostInstallation,
  DraftPodListing,
} from "../draftPodHostAdapter";
import { DraftPodGuestAdapter } from "../draftPodGuestAdapter";
import type { DraftPodGuestEvent } from "../draftPodGuestAdapter";
import type { DraftPlayerView, RestorableDraftSessionVerdict } from "../draft-adapter";
import { classifyDraft27Compatibility } from "../draft-compatibility";
import {
  loadDraftHostSession,
  type DraftHostSessionLoadResult,
  type PersistedDraftHostSession,
} from "../../services/draftPersistence";
import type { ActiveDraftPointerTxn } from "../../services/draftPersistence";
import type { DraftWorkspaceState } from "../../components/draft/workspace/types";
import type { BrokerClient } from "../../services/brokerClient";

// ── Mocks ──────────────────────────────────────────────────────────────

// Mock the draft-adapter module — vitest cannot resolve the lazy
// `@wasm/draft` import that DraftAdapter's `ensureDraftWasm` performs.
// The host adapter uses DraftAdapter to populate the cube CARD_DB, which the
// Set-mode tests below never exercise, and to check a recovered session with
// the draft engine, whose answer `mockCheckRestorableSession` gives.
vi.mock("../draft-adapter", async (importOriginal) => ({
  draftViewPresentation: (await importOriginal<typeof import("../draft-adapter")>()).draftViewPresentation,
  DraftAdapter: vi.fn().mockImplementation(function () {
    return {
      loadCardDatabase: vi.fn(async () => 0),
      checkRestorableSession: mockCheckRestorableSession,
    };
  }),
  withDraftEngineOperation: vi.fn(async <T,>(run: (lease: unknown) => Promise<T> | T): Promise<T> => run({
    currentOwner: () => null,
    beginInstallation: () => ({
      assertReady: () => {},
      commit: () => {},
      restore: () => null,
      block: () => {},
    }),
  })),
}));

// Mock the connection module
vi.mock("../../network/connection", () => ({
  hostRoom: vi.fn(),
  joinRoom: vi.fn(),
}));

// Mock persistence
vi.mock("../../services/draftPersistence", () => ({
  loadDraftHostSession: vi.fn(async () => ({ type: "absent" })),
  loadDraftGuestSession: vi.fn(async () => null),
  reserveDraftHostSession: vi.fn((id: string) => ({ id })),
  prepareDraftHostSessionTransfer: vi.fn(async (reservation: { id: string }) => {
    const checkpointResult = await loadDraftHostSession(reservation.id);
    return {
      checkpoint: () => checkpointResult,
      save: vi.fn(async () => {}),
      assertReady: () => {},
      commit: () => ({ id: reservation.id }),
      promote: async (beforeLand: () => void) => {
        beforeLand();
      },
      prepareRollback: async () => ({ commit: () => null, block: () => {} }),
    };
  }),
  releaseDraftHostSession: vi.fn(),
  publishDraftHostLocator: vi.fn(),
  restoreDraftHostLocator: vi.fn(),
}));

function makeTestInstallation(
  overrides: Partial<DraftPodHostInstallation> = {},
): DraftPodHostInstallation {
  return {
    predecessor: null,
    isPreparingCurrent: () => true,
    enter: async () => () => {},
    prepare: () => ({ locator: null, commit: () => () => {} }),
    isPublishedCurrent: () => true,
    beginCommit: () => {},
    block: () => {},
    ...overrides,
  };
}

const mockCheckRestorableSession = vi.fn(
  async (_json: string): Promise<RestorableDraftSessionVerdict> => ({ type: "Admitted" }),
);

// Mock P2PDraftHost
const mockHostOnEvent = vi.fn((_handler: (event: Record<string, unknown>) => void) => vi.fn());
const mockHostInitialize = vi.fn(async () => {});
const mockHostPublishInstallation = vi.fn();
const mockHostStartDraft = vi.fn(async () => {});
const mockHostSubmitHostPick = vi.fn(async () => mockView("Drafting"));
const mockHostSubmitHostPickWithDraftEffect = vi.fn(async () => mockView("Drafting"));
const mockHostSubmitHostDeck = vi.fn(async () => mockView("Deckbuilding"));
const mockHostGetHostView = vi.fn(async () => mockView("Lobby"));
const mockHostKickPlayer = vi.fn();
const mockHostRequestPause = vi.fn();
const mockHostRequestResume = vi.fn();
const mockHostDispose = vi.fn();
const mockHostTerminateDraft = vi.fn(async () => {});
const mockHostRestoreFromPersisted = vi.fn(
  async (_session?: PersistedDraftHostSession): Promise<DraftPlayerView | null> => null,
);
const mockHostUpdateWorkspace = vi.fn(async () => {});
const mockHostGetWorkspaceState = vi.fn((): DraftWorkspaceState | null => null);

vi.mock("../p2p-draft-host", () => ({
  P2PDraftHost: vi.fn().mockImplementation(function () {
    return {
      onEvent: mockHostOnEvent,
      prepareProcedure: vi.fn(async () => {}),
      quiesceInstallation: vi.fn(async () => {}),
      captureInstallation: vi.fn(async () => {}),
      prepareInstallation: vi.fn(async (_lease: unknown, _transfer: unknown, session: PersistedDraftHostSession | null) => {
        const disposeBefore = mockHostDispose.mock.calls.length;
        const view = session ? await mockHostRestoreFromPersisted(session) : null;
        if (mockHostDispose.mock.calls.length > disposeBefore) {
          return null;
        }
        await mockHostInitialize();
        return view;
      }),
      activateInstallation: vi.fn(),
      publishInstallation: mockHostPublishInstallation,
      resumeInstallation: vi.fn(),
      retireInstallation: vi.fn(),
      blockInstallation: vi.fn(),
      installedStorageOwner: null,
      storageId: null,
      canResumeInstallation: true,
      initialize: mockHostInitialize,
      startDraft: mockHostStartDraft,
      submitHostPick: mockHostSubmitHostPick,
      submitHostPickWithDraftEffect: mockHostSubmitHostPickWithDraftEffect,
      submitHostDeck: mockHostSubmitHostDeck,
      getHostView: mockHostGetHostView,
      kickPlayer: mockHostKickPlayer,
      requestPause: mockHostRequestPause,
      requestResume: mockHostRequestResume,
      dispose: mockHostDispose,
      terminateDraft: mockHostTerminateDraft,
      restoreFromPersisted: mockHostRestoreFromPersisted,
      updateHostWorkspace: mockHostUpdateWorkspace,
      getHostWorkspaceState: mockHostGetWorkspaceState,
      isFull: false,
      isStarted: false,
      isPaused: false,
    };
  }),
}));

// Mock P2PDraftGuest
const mockGuestOnEvent = vi.fn((_handler: (event: Record<string, unknown>) => void) => vi.fn());
const mockGuestInitialize = vi.fn(async () => {});
const mockGuestSubmitPick = vi.fn(async () => {});
const mockGuestSubmitPickWithDraftEffect = vi.fn(async () => {});
const mockGuestSubmitDeck = vi.fn(async () => {});
const mockGuestUpdateWorkspace = vi.fn(async () => {});
const mockGuestLeave = vi.fn(async () => {});
const mockGuestDispose = vi.fn();
let mockGuestRecoveryRevoked = false;
let mockGuestHasNoLeaveSession = false;

vi.mock("../p2p-draft-guest", () => ({
  P2PDraftGuest: vi.fn().mockImplementation(function () {
    return {
      onEvent: mockGuestOnEvent,
      initialize: mockGuestInitialize,
      submitPick: mockGuestSubmitPick,
      submitPickWithDraftEffect: mockGuestSubmitPickWithDraftEffect,
      submitDeck: mockGuestSubmitDeck,
      updateWorkspace: mockGuestUpdateWorkspace,
      leave: mockGuestLeave,
      dispose: mockGuestDispose,
      get isRecoveryRevoked() { return mockGuestRecoveryRevoked; },
      get hasNoLeaveSession() { return mockGuestHasNoLeaveSession; },
      view: null,
      seat: null,
      token: null,
    };
  }),
}));

// ── Helpers ────────────────────────────────────────────────────────────

function mockView(status: string): DraftPlayerView {
  return {
    status: status as DraftPlayerView["status"],
    kind: "Premier",
    launch_capability: "None",
    distribution: "PickAndPass",
    commanders_required: 0,
    current_pack_number: 1,
    pick_number: 1,
    pass_direction: "Left",
    current_pack: null,
    // Premier (CR 905.1a) with no pending pack.
    required_pick_count: 0,
    pick_selection_mode: "Direct",
    pool: [],
    draft_effects: [],
    pool_groups: {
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
  };
}

function admittedHostSession(session: PersistedDraftHostSession): DraftHostSessionLoadResult {
  return { type: "admitted", session };
}

/**
 * A saved draft session from the fixture draft-wasm's own test checks:
 * draft-core's serialization of a session, and the draft engine's answer to the
 * saved-session check.
 */
function savedSession(name: string): { text: string; verdict: RestorableDraftSessionVerdict } {
  const fixture = JSON.parse(readFileSync(resolve(
    dirname(fileURLToPath(import.meta.url)),
    "../../../../fixtures/draft-contract/fifo_legacy_admission.json",
  ), "utf8")) as { saved_sessions: Record<string, { verdict: RestorableDraftSessionVerdict; session: unknown }> };
  const saved = fixture.saved_sessions[name];
  if (!saved) throw new Error(`The fixture has no saved session named ${name}`);
  return { text: JSON.stringify(saved.session), verdict: saved.verdict };
}

const restoredWorkspace: DraftWorkspaceState = {
  schemaVersion: 1,
  placements: { card: { zone: "deck", row: 0, column: 1, order: 0 } },
  virtualBasics: [],
};

function mockHostResult() {
  return {
    roomCode: "ABCDE",
    peerId: "phase2-ABCDE",
    peer: { destroy: vi.fn() } as unknown,
    onGuestConnected: vi.fn(() => vi.fn()),
    destroy: vi.fn(),
  };
}

function mockJoinResult() {
  return {
    conn: { peer: "phase2-ABCDE" } as unknown,
    peer: { id: "guest-peer-id", destroy: vi.fn() } as unknown,
    closeConn: vi.fn(),
    destroyPeer: vi.fn(),
  };
}

// ── DraftPodHostAdapter Tests ──────────────────────────────────────────

describe("DraftPodHostAdapter", () => {
  let adapter: DraftPodHostAdapter;
  let events: DraftPodHostEvent[];

  beforeEach(async () => {
    vi.clearAllMocks();
    const { hostRoom } = await import("../../network/connection");
    (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValue(mockHostResult());

    adapter = new DraftPodHostAdapter();
    events = [];
    adapter.onEvent((e) => events.push(e));
  });

  afterEach(async () => {
    vi.useRealTimers();
    await adapter.dispose();
    vi.unstubAllGlobals();
  });

  /**
   * `initialize()`'s card-data gate is
   * `config.poolInput.type === "Cube" || config.kind === "CommanderDraft"`, and
   * it performs a REAL `fetch(__CARD_DATA_URL__)` whose `!resp.ok` branch
   * throws. This suite's own header notes its Set-mode tests never exercise
   * that path — a `kind: "CommanderDraft"` row does, so it must stub the fetch
   * or it reds on a network error rather than on its claim.
   */
  function stubCardDataFetch() {
    vi.stubGlobal(
      "fetch",
      vi.fn(async () => new Response("{}", { status: 200 })),
    );
  }

  it("starts in idle status", () => {
    expect(adapter.status).toBe("idle");
    expect(adapter.roomCode).toBeNull();
  });

  it.each([
    ["FIFO flow", "fifo_drafting"],
    ["Review", "legacy_review"],
    ["residual FIFO", "legacy_carrying_fifo"],
  ] as const)("refuses recovered %s before hostRoom, broker, CardDB, or host allocation", async (_label, name) => {
    const { hostRoom } = await import("../../network/connection");
    const saved = savedSession(name);
    const session = {
      persistenceId: "draft-1",
      roomCode: "ABCDE",
      kind: "Premier" as const,
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss" as const,
      podPolicy: "Competitive" as const,
      seatTokens: { 0: "host" },
      seatNames: { 0: "Host" },
      kickedTokens: [],
      draftStarted: true,
      draftCode: "draft-1",
      draftSessionJson: saved.text,
      poolInput: { type: "Set" as const, data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
    };
    // The draft engine's recorded answer for this session, for this row alone.
    mockCheckRestorableSession.mockResolvedValue(saved.verdict);
    onTestFinished(() => {
      mockCheckRestorableSession.mockReset();
    });

    await expect(adapter.initialize({
      poolInput: session.poolInput,
      kind: session.kind,
      podSize: session.podSize,
      hostDisplayName: session.hostDisplayName,
      tournamentFormat: session.tournamentFormat,
      podPolicy: session.podPolicy,
      persistenceId: session.persistenceId,
      recovery: { session },
    }, makeTestInstallation())).rejects.toMatchObject({ name: "Draft27IncompatibilityError" });

    expect(hostRoom).not.toHaveBeenCalled();
    expect(mockHostOnEvent).not.toHaveBeenCalled();
    expect(mockHostInitialize).not.toHaveBeenCalled();
  });

  it("releases a superseded provisional recovery before peer allocation or publication", async () => {
    const { hostRoom } = await import("../../network/connection");
    const session: PersistedDraftHostSession = {
      persistenceId: "draft-1",
      roomCode: "ABCDE",
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      seatTokens: { 0: "host" },
      seatNames: { 0: "Host" },
      kickedTokens: [],
      draftStarted: false,
      draftCode: "",
      draftSessionJson: null,
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
    };

    await expect(adapter.initialize({
      poolInput: session.poolInput,
      kind: session.kind,
      podSize: session.podSize,
      hostDisplayName: session.hostDisplayName,
      tournamentFormat: session.tournamentFormat,
      podPolicy: session.podPolicy,
      persistenceId: session.persistenceId,
      recovery: { session, isCurrent: () => false },
    }, makeTestInstallation())).rejects.toThrow("initialization aborted");

    expect(hostRoom).not.toHaveBeenCalled();
    expect(mockHostOnEvent).not.toHaveBeenCalled();
    expect(events).not.toContainEqual({ type: "roomCreated", roomCode: "ABCDE" });
  });

  describe("a started recovery the draft engine checks", () => {
    const session: PersistedDraftHostSession = {
      persistenceId: "draft-1",
      roomCode: "ABCDE",
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      seatTokens: { 0: "host" },
      seatNames: { 0: "Host" },
      kickedTokens: [],
      draftStarted: true,
      draftCode: "draft-1",
      draftSessionJson: JSON.stringify({ status: "Drafting", config: { rng_seed: 7 } }),
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
    };
    const recovering = (signal?: AbortSignal): DraftPodHostConfig => ({
      poolInput: session.poolInput,
      kind: session.kind,
      podSize: session.podSize,
      hostDisplayName: session.hostDisplayName,
      tournamentFormat: session.tournamentFormat,
      podPolicy: session.podPolicy,
      persistenceId: session.persistenceId,
      recovery: { session },
      signal,
    });

    it("refuses a recovery the engine refuses before hostRoom or host allocation", async () => {
      const { hostRoom } = await import("../../network/connection");
      // Reach: the client's top-level check admits the saved session.
      expect(classifyDraft27Compatibility(session).ok).toBe(true);
      mockCheckRestorableSession.mockResolvedValueOnce({ type: "Incompatible" });

      await expect(adapter.initialize(recovering(), makeTestInstallation())).rejects.toMatchObject({
        name: "Draft27IncompatibilityError",
        code: "engine_refusal",
      });

      expect(adapter.status).toBe("error");
      expect(mockCheckRestorableSession).toHaveBeenCalledWith(session.draftSessionJson);
      expect(hostRoom).not.toHaveBeenCalled();
      expect(mockHostOnEvent).not.toHaveBeenCalled();
    });

    it("rejects with the check's own error before hostRoom when the engine cannot answer", async () => {
      const { hostRoom } = await import("../../network/connection");
      // Reach: the client's top-level check admits the saved session.
      expect(classifyDraft27Compatibility(session).ok).toBe(true);
      mockCheckRestorableSession.mockRejectedValueOnce(new Error("draft engine unavailable"));

      await expect(adapter.initialize(recovering(), makeTestInstallation())).rejects.toThrow("draft engine unavailable");

      expect(adapter.status).toBe("error");
      expect(hostRoom).not.toHaveBeenCalled();
      expect(mockHostOnEvent).not.toHaveBeenCalled();
    });

    it.each(["an abort", "a dispose"] as const)("does not call hostRoom when %s arrives while its engine check is pending", async (ending) => {
      const { hostRoom } = await import("../../network/connection");
      let answer: ((verdict: RestorableDraftSessionVerdict) => void) | undefined;
      mockCheckRestorableSession.mockImplementationOnce(() => new Promise((resolve) => {
        answer = resolve;
      }));
      const controller = new AbortController();
      const initializing = adapter.initialize(recovering(controller.signal), makeTestInstallation());
      // Reach: initialization began.
      expect(events).toContainEqual({ type: "statusChanged", status: "connecting" });

      if (ending === "an abort") controller.abort();
      else await adapter.dispose();
      answer?.({ type: "Admitted" });

      await expect(initializing).rejects.toThrow("initialization aborted");
      expect(hostRoom).not.toHaveBeenCalled();
      expect(mockHostOnEvent).not.toHaveBeenCalled();
    });
  });

  it("transitions to lobby after initialization", async () => {
    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());

    expect(adapter.status).toBe("lobby");
    expect(adapter.roomCode).toBe("ABCDE");

    const statusEvents = events.filter((e) => e.type === "statusChanged");
    expect(statusEvents).toContainEqual({ type: "statusChanged", status: "connecting" });
    expect(statusEvents).toContainEqual({ type: "statusChanged", status: "lobby" });
    expect(events).toContainEqual({ type: "roomCreated", roomCode: "ABCDE" });
  });

  it("passes the configured backup endpoint to the production P2P host", async () => {
    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      backupEndpoint: "https://phase.example",
    }, makeTestInstallation());

    const { P2PDraftHost } = await import("../p2p-draft-host");
    expect(P2PDraftHost).toHaveBeenCalledWith(
      expect.anything(),
      expect.any(Function),
      expect.anything(),
      "Premier",
      8,
      "Host",
      "Swiss",
      "Competitive",
      undefined,
      undefined,
      "ABCDE",
      "https://phase.example",
    );
  });

  it("clones config.draftSettings before hostRoom resolves and forwards the snapshot as the 13th P2PDraftHost argument", async () => {
    const { hostRoom } = await import("../../network/connection");
    let releaseHostRoom!: () => void;
    const hostRoomMock = vi.mocked(hostRoom);
    const baseImpl = hostRoomMock.getMockImplementation();
    hostRoomMock.mockImplementationOnce(
      (signal, options) =>
        new Promise((resolve) => {
          releaseHostRoom = () => {
            if (!baseImpl) throw new Error("hostRoom mock missing base implementation");
            resolve(baseImpl(signal, options));
          };
        }),
    );

    const draftSettings = {
      selection_policy: { burns_per_pick: 0, discard_threshold: 0 },
      review_seconds: 0,
    };
    const initPromise = adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      backupEndpoint: "https://phase.example",
      draftSettings,
    }, makeTestInstallation());

    await vi.waitFor(() => expect(releaseHostRoom).toBeTypeOf("function"));
    draftSettings.selection_policy.burns_per_pick = 7;
    draftSettings.review_seconds = 9;
    releaseHostRoom();
    await initPromise;

    const { P2PDraftHost } = await import("../p2p-draft-host");
    expect(P2PDraftHost).toHaveBeenCalledWith(
      expect.anything(),
      expect.any(Function),
      expect.anything(),
      "Premier",
      8,
      "Host",
      "Swiss",
      "Competitive",
      undefined,
      undefined,
      "ABCDE",
      "https://phase.example",
      {
        selection_policy: { burns_per_pick: 0, discard_threshold: 0 },
        review_seconds: 0,
      },
    );
  });

  it("can suspend without terminating the persisted host draft", async () => {
    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());

    await adapter.dispose({ preserveSession: true });

    expect(mockHostDispose).toHaveBeenCalledTimes(1);
    expect(mockHostTerminateDraft).not.toHaveBeenCalled();
  });

  it("emits error on connection failure", async () => {
    const { hostRoom } = await import("../../network/connection");
    (hostRoom as ReturnType<typeof vi.fn>).mockRejectedValue(new Error("signaling down"));

    await expect(
      adapter.initialize({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      }, makeTestInstallation()),
    ).rejects.toThrow("signaling down");

    expect(adapter.status).toBe("error");
    expect(events).toContainEqual({ type: "error", message: "signaling down" });
  });

  it("delegates startDraft to P2PDraftHost", async () => {
    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());

    await adapter.startDraft();
    expect(mockHostStartDraft).toHaveBeenCalledOnce();
  });

  it("restores MatchInProgress host sessions without falling back to drafting", async () => {
    vi.mocked(loadDraftHostSession).mockResolvedValue(admittedHostSession({
      persistenceId: "draft-1",
      roomCode: "ABCDE",
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      seatTokens: { 0: "host" },
      seatNames: { 0: "Host" },
      kickedTokens: [],
      draftStarted: true,
      draftCode: "ABCDE",
      draftSessionJson: "{}",
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
    }));
    const restoredView = mockView("MatchInProgress");
    mockHostRestoreFromPersisted.mockResolvedValue(restoredView);
    mockHostGetWorkspaceState.mockReturnValue(restoredWorkspace);

    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      persistenceId: "draft-1",
    }, makeTestInstallation());

    expect(adapter.status).toBe("matchInProgress");
    expect(events).toContainEqual({
      type: "workspaceRestored",
      workspaceState: restoredWorkspace,
    });
    expect(events).toContainEqual({ type: "viewUpdated", view: restoredView });
    expect(events.findIndex((event) => event.type === "workspaceRestored"))
      .toBeLessThan(events.findIndex((event) => event.type === "viewUpdated"));
  });

  it.each([
    ["non-null", restoredWorkspace],
    ["null", null],
  ] as const)("emits %s restoration before view after commit and host initialization resolves", async (_label, state) => {
    vi.mocked(loadDraftHostSession).mockResolvedValue(admittedHostSession({
      persistenceId: "draft-1",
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
      draftCode: "ABCDE",
      draftSessionJson: "{}",
      poolInput: { type: "Set", data: { set_pool_json: "{}" } },
      perSeatWorkspaceSnapshots: {},
    }));
    const restoredView = mockView("Drafting");
    mockHostRestoreFromPersisted.mockResolvedValue(restoredView);
    mockHostGetWorkspaceState.mockReturnValue(state);
    let resolveInitialize!: () => void;
    let initEntered!: () => void;
    const initWaiting = new Promise<void>((resolve) => {
      initEntered = resolve;
    });
    mockHostInitialize.mockImplementationOnce(() => new Promise<void>((resolve) => {
      initEntered();
      resolveInitialize = resolve;
    }));
    const observed: string[] = [];
    adapter.onEvent((event) => {
      if (event.type === "workspaceRestored") {
        observed.push(`workspace:${event.workspaceState === null ? "null" : "state"}`);
      }
      if (event.type === "viewUpdated") observed.push("view");
    });

    const initialization = adapter.initialize({
      poolInput: { type: "Set", data: { set_pool_json: "{}" } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      persistenceId: "draft-1",
    }, makeTestInstallation());
    await initWaiting;
    expect(observed).toEqual([]);
    await expect(adapter.updateWorkspace(restoredWorkspace)).rejects.toThrow("Host not initialized");
    expect(mockHostInitialize).toHaveBeenCalledOnce();
    expect(mockHostUpdateWorkspace).not.toHaveBeenCalled();

    resolveInitialize();
    await initialization;
    expect(observed).toEqual([
      `workspace:${state === null ? "null" : "state"}`,
      "view",
    ]);
    await adapter.updateWorkspace(restoredWorkspace);
    expect(mockHostUpdateWorkspace).toHaveBeenCalledWith(restoredWorkspace);
  });

  it("awaits workspace delegation and propagates host rejection", async () => {
    await expect(adapter.updateWorkspace(restoredWorkspace)).rejects.toThrow("Host not initialized");
    await adapter.initialize({
      poolInput: { type: "Set", data: { set_pool_json: "{}" } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());
    mockHostUpdateWorkspace.mockRejectedValueOnce(new Error("host update failed"));
    await expect(adapter.updateWorkspace(restoredWorkspace)).rejects.toThrow("host update failed");
  });

  it("destroys a post-hostRoom host when its restore is aborted", async () => {
    const { hostRoom } = await import("../../network/connection");
    const hostResult = mockHostResult();
    (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValue(hostResult);
    vi.mocked(loadDraftHostSession).mockResolvedValue(admittedHostSession({
      persistenceId: "draft-1",
      roomCode: "ABCDE",
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      seatTokens: { 0: "host" },
      seatNames: { 0: "Host" },
      kickedTokens: [],
      draftStarted: true,
      draftCode: "draft-1",
      draftSessionJson: "{}",
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
    }));
    let resolveRestore!: (view: DraftPlayerView | null) => void;
    mockHostRestoreFromPersisted.mockImplementationOnce(() => new Promise((resolve) => {
      resolveRestore = resolve;
    }));
    const controller = new AbortController();
    const initializing = adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      persistenceId: "draft-1",
      signal: controller.signal,
    }, makeTestInstallation());

    for (let turn = 0; turn < 50 && resolveRestore === undefined; turn++) await Promise.resolve();
    controller.abort();
    resolveRestore(mockView("Drafting"));

    await expect(initializing).rejects.toThrow("initialization aborted");
    expect(mockHostDispose).toHaveBeenCalledOnce();
    expect(hostResult.destroy).toHaveBeenCalledOnce();
    expect(mockHostInitialize).not.toHaveBeenCalled();
    expect(adapter.roomCode).toBeNull();
  });

  it("cleans a pending local host when the adapter is disposed during restore", async () => {
    const { hostRoom } = await import("../../network/connection");
    const hostResult = mockHostResult();
    (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValue(hostResult);
    let resolveSession!: (session: DraftHostSessionLoadResult) => void;
    vi.mocked(loadDraftHostSession).mockImplementationOnce(() => new Promise<DraftHostSessionLoadResult>((resolve) => {
      resolveSession = resolve;
    }));
    const initializing = adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      persistenceId: "draft-1",
    }, makeTestInstallation());

    await vi.waitFor(() => expect(resolveSession).toBeTypeOf("function"));
    const disposing = adapter.dispose({ preserveSession: true });
    resolveSession({ type: "absent" });

    await disposing;
    await expect(initializing).rejects.toThrow("initialization aborted");
    expect(hostResult.destroy).toHaveBeenCalledOnce();
    expect(mockHostDispose).toHaveBeenCalledOnce();
    expect(mockHostInitialize).not.toHaveBeenCalled();
  });

  it("destroys a late hostRoom result before the same room code is rehosted", async () => {
    const { hostRoom } = await import("../../network/connection");
    const staleHostResult = mockHostResult();
    let resolveHostRoom!: (result: ReturnType<typeof mockHostResult>) => void;
    (hostRoom as ReturnType<typeof vi.fn>).mockImplementationOnce(
      () => new Promise<ReturnType<typeof mockHostResult>>((resolve) => {
        resolveHostRoom = resolve;
      }),
    );
    const initializing = adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      preferredRoomCode: "ABCDE",
    }, makeTestInstallation());

    await Promise.resolve();
    const disposing = adapter.dispose({ preserveSession: true });
    resolveHostRoom(staleHostResult);

    await disposing;
    await expect(initializing).rejects.toThrow("initialization aborted");
    expect(staleHostResult.destroy).toHaveBeenCalledOnce();

    const replacement = new DraftPodHostAdapter();
    const replacementResult = mockHostResult();
    (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValueOnce(replacementResult);
    await replacement.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      preferredRoomCode: "ABCDE",
    }, makeTestInstallation());

    expect(replacement.roomCode).toBe("ABCDE");
    await replacement.dispose({ preserveSession: true });
  });

  it("does not publish a host if cancellation wins its local initialize race", async () => {
    let resolveInitialize!: () => void;
    mockHostInitialize.mockImplementationOnce(() => new Promise<void>((resolve) => {
      resolveInitialize = resolve;
    }));
    const controller = new AbortController();
    const initializing = adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      signal: controller.signal,
    }, makeTestInstallation());

    await vi.waitFor(() => expect(resolveInitialize).toBeTypeOf("function"));
    controller.abort();
    resolveInitialize();

    await expect(initializing).rejects.toThrow("initialization aborted");
    expect(mockHostDispose).toHaveBeenCalledOnce();
    await expect(adapter.startDraft()).rejects.toThrow("Host not initialized");
  });

  it("delegates submitPick and returns view", async () => {
    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());

    const view = await adapter.submitPick(["card-123"]);
    expect(mockHostSubmitHostPick).toHaveBeenCalledWith(["card-123"]);
    expect(view.status).toBe("Drafting");
  });

  it("delegates draft-effect picks and returns view", async () => {
    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());

    const view = await adapter.submitPickWithDraftEffect("cogwork-1", ["card-1", "card-2"]);
    expect(mockHostSubmitHostPickWithDraftEffect).toHaveBeenCalledWith("cogwork-1", ["card-1", "card-2"]);
    expect(view.status).toBe("Drafting");
  });

  it("delegates submitDeck and returns view", async () => {
    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());

    // The designation is deliberately NOT derivable from the deck: a
    // passthrough that forwarded the deck, or dropped the argument, reds here.
    const view = await adapter.submitDeck(["Plains", "Island"], ["Kenrith, the Returned King"]);
    expect(mockHostSubmitHostDeck).toHaveBeenCalledWith(
      ["Plains", "Island"],
      ["Kenrith, the Returned King"],
    );
    expect(view.status).toBe("Deckbuilding");
  });

  it("delegates host controls (kick, pause, resume)", async () => {
    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());

    adapter.kickPlayer(3, "AFK");
    expect(mockHostKickPlayer).toHaveBeenCalledWith(3, "AFK");

    adapter.requestPause();
    expect(mockHostRequestPause).toHaveBeenCalledOnce();

    adapter.requestResume();
    expect(mockHostRequestResume).toHaveBeenCalledOnce();
  });

  it("throws when actions called before initialize", async () => {
    await expect(adapter.startDraft()).rejects.toThrow("Host not initialized");
    await expect(adapter.submitPick(["x"])).rejects.toThrow("Host not initialized");
    expect(() => adapter.kickPlayer(1)).toThrow("Host not initialized");
  });

  it("maps P2PDraftHost events to DraftPodHostEvents", async () => {
    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());

    // Extract the event handler registered on P2PDraftHost
    const hostEventHandler = mockHostOnEvent.mock.calls[0][0];

    // Simulate host events
    hostEventHandler({ type: "seatJoined", seatIndex: 2, displayName: "Alice" });
    expect(events).toContainEqual({
      type: "seatJoined",
      seatIndex: 2,
      displayName: "Alice",
    });

    const view = mockView("Drafting");
    hostEventHandler({ type: "draftStarted", view });
    expect(events).toContainEqual({ type: "draftStarted", view });
    expect(adapter.status).toBe("drafting");

    hostEventHandler({ type: "draftComplete" });
    expect(adapter.status).toBe("deckbuilding");

    // U21/Shape B: `allDecksSubmitted` no longer writes a status — the engine's
    // own published view does, on the `viewUpdated` that follows it. REPAIRED
    // rather than deleted, so this route still asserts the adapter reaches a
    // status; the value now comes from `hostStatusForView` instead of a literal.
    hostEventHandler({ type: "allDecksSubmitted" });
    hostEventHandler({ type: "viewUpdated", view: mockView("Pairing") });
    expect(adapter.status).toBe("pairing");

    hostEventHandler({
      type: "bo3ChoosePlayDraw",
      matchId: "match-1",
      gameNumber: 2,
      score: { p0_wins: 0, p1_wins: 1, draws: 0 },
      timerMs: 10_000,
    });
    expect(events).toContainEqual({
      type: "bo3ChoosePlayDraw",
      matchId: "match-1",
      gameNumber: 2,
      score: { p0_wins: 0, p1_wins: 1, draws: 0 },
      timerMs: 10_000,
    });
  });

  /**
   * PF2 ROW 3a — the adapter's status comes from the engine-published view,
   * not from the `allDecksSubmitted` event.
   *
   * The test supplies the two EVENTS; production computes the asserted status
   * via `hostStatusForView`, which maps `Complete` -> `"complete"`. Hand-feeding
   * events is sound HERE — this row's subject is the adapter's own mapping —
   * and is NOT sound for the page-level rows, whose subject is that the event
   * is emitted at all.
   *
   * REVERT-PROBE: restore `this.setStatus("pairing");` to
   * `case "allDecksSubmitted":` and drop
   * `this.setStatus(hostStatusForView(event.view));` from `case "viewUpdated":`.
   * The recorded sequence is then `["pairing"]`.
   */
  it("never reports pairing for a Complete pod", async () => {
    stubCardDataFetch();
    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "CommanderDraft",
      podSize: 4,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());
    const hostEventHandler = mockHostOnEvent.mock.calls[0][0];
    const statuses: string[] = [];
    adapter.onEvent((e) => {
      if (e.type === "statusChanged") statuses.push(e.status);
    });

    hostEventHandler({ type: "allDecksSubmitted" });
    hostEventHandler({ type: "viewUpdated", view: mockView("Complete") });

    // Paired positive reach-guard: a handler that was never captured emits
    // nothing, and "does not contain pairing" is vacuously true of [].
    expect(statuses.length).toBeGreaterThan(0);
    // REVERT-FAILING: `["pairing"]` at base.
    expect(statuses).not.toContain("pairing");
    expect(statuses).toContain("complete");
    expect(adapter.status).toBe("complete");
  });

  /**
   * PF2 ROW 3a, second hostile sibling (must stay green). U21 does not touch
   * the round-advance path, so `roundAdvanced` must STILL reach `"pairing"`.
   */
  it("still reaches pairing on roundAdvanced", async () => {
    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());
    const hostEventHandler = mockHostOnEvent.mock.calls[0][0];

    hostEventHandler({ type: "roundAdvanced" });

    expect(adapter.status).toBe("pairing");
  });

  /**
   * PF2 ROW 3a, third hostile sibling (must stay green). U21 does not touch the
   * `pairingsGenerated` arm either.
   */
  it("still reaches matchInProgress on pairingsGenerated", async () => {
    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());
    const hostEventHandler = mockHostOnEvent.mock.calls[0][0];

    hostEventHandler({ type: "pairingsGenerated", round: 1, pairings: [] });

    expect(adapter.status).toBe("matchInProgress");
  });

  /**
   * Step 2 shipped the `commanderLaunch` forwarding case with no runtime test,
   * so its PURE RE-EMIT property was unpinned: a later edit adding
   * `setStatus("matchInProgress")` would move the host off `CompleteView` and
   * silently kill the launch-in-flight state and its Cancel control.
   *
   * GREEN ON ITS FIRST RUN, by design — the arm already exists, so this row
   * PINS behaviour rather than driving it. Its discriminating power was proved
   * with a MUTATION PROBE (temporarily add `this.setStatus("matchInProgress")`
   * to the arm; this row reds) rather than a red-first cycle. The assertion is
   * non-vacuous on the real adapter: the sibling `matchStart` arm one case
   * above DOES call `setStatus("matchInProgress")`, so writing the forwarding
   * case by copying it flips `adapter.status` here.
   *
   * A Set pool and `kind: "Premier"`, as every other row in this suite uses:
   * `initialize`'s card-data fetch is gated on
   * `poolInput.type === "Cube" || kind === "CommanderDraft"`, and the
   * forwarding case is a bare `this.emit(...)` with no kind dependence, so this
   * row needs no `stubCardDataFetch()`.
   */
  it("re-emits a commanderLaunch without writing pod status", async () => {
    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());
    const hostEventHandler = mockHostOnEvent.mock.calls[0][0];
    // Captured, never hardcoded: the assertion is "unchanged across the call",
    // not "equal to whatever status `initialize` happens to leave".
    const statusBefore = adapter.status;
    const launch = {
      gameId: "11111111-2222-3333-4444-555555555555",
      roomCode: "ABCDE-commander-11111111",
      localDeck: { main_deck: ["Plains"], sideboard: [], commander: ["Kenrith, the Returned King"] },
      playerCount: 4,
      draftSetCodes: ["CMM"],
    };

    hostEventHandler({ type: "commanderLaunch", launch });

    expect(events).toContainEqual({ type: "commanderLaunch", launch });
    expect(adapter.status).toBe(statusBefore);
  });

  it("cleans up on dispose", async () => {
    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());

    await adapter.dispose();
    expect(mockHostTerminateDraft).toHaveBeenCalledOnce();
    expect(adapter.status).toBe("idle");
    expect(adapter.roomCode).toBeNull();
  });

  it("unsubscribes event listener on returned unsub function", async () => {
    const extraEvents: DraftPodHostEvent[] = [];
    const unsub = adapter.onEvent((e) => extraEvents.push(e));

    await adapter.initialize({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    }, makeTestInstallation());

    unsub();
    // Simulate more events — the unsubscribed listener should not receive them
    const hostEventHandler = mockHostOnEvent.mock.calls[0][0];
    hostEventHandler({ type: "roundComplete" });

    // Only the events[] listener (still active) should get the event;
    // extraEvents should have stopped receiving after unsub()
    const preUnsub = extraEvents.length;
    hostEventHandler({ type: "roundComplete" });
    expect(extraEvents.length).toBe(preUnsub);
  });

  // ── Lobby listing ────────────────────────────────────────────────────

  describe("lobby listing", () => {
    function makeBroker(overrides: Partial<BrokerClient> = {}): BrokerClient {
      return {
        serverInfo: {} as never,
        registerHost: vi.fn(async () => ({ gameCode: "GAME01", playerToken: "tok" })),
        updateMetadata: vi.fn(),
        unregister: vi.fn(async () => {}),
        claimQueueMatch: vi.fn(),
        close: vi.fn(),
        ...overrides,
      };
    }

    function listingRequest(): DraftPodListing["request"] {
      return {
        displayName: "Host",
        public: true,
        password: null,
        timerSeconds: null,
        playerCount: 6,
        matchConfig: { match_type: "Bo1" },
        formatConfig: null,
        roomName: null,
        draftMetadata: { setCode: "TST", draftKind: "Premier" },
      };
    }

    function listingCfg(
      broker: BrokerClient,
      request: DraftPodListing["request"] = listingRequest(),
    ): DraftPodHostConfig {
      return {
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 6,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        listing: { broker, request },
      };
    }

    it("registers the pod under its host peer id", async () => {
      const broker = makeBroker();
      const request = listingRequest();

      await adapter.initialize(listingCfg(broker, request), makeTestInstallation());

      expect(broker.registerHost).toHaveBeenCalledTimes(1);
      expect(broker.registerHost).toHaveBeenCalledWith({
        ...request,
        hostPeerId: mockHostResult().peerId,
      });
      const { P2PDraftHost } = await import("../p2p-draft-host");
      expect(P2PDraftHost).toHaveBeenCalledTimes(1);
    });

    it("keeps the listing's occupancy in step with the pod", async () => {
      const broker = makeBroker();
      await adapter.initialize(listingCfg(broker), makeTestInstallation());
      const hostEventHandler = mockHostOnEvent.mock.calls[0][0];

      hostEventHandler({ type: "lobbyUpdate", seats: [], joined: 3, total: 6 });
      hostEventHandler({ type: "lobbyUpdate", seats: [], joined: 2, total: 6 });

      expect(events.filter((e) => e.type === "lobbyUpdate")).toHaveLength(2);
      expect(vi.mocked(broker.updateMetadata)).toHaveBeenNthCalledWith(1, "GAME01", 3, 6);
      expect(vi.mocked(broker.updateMetadata)).toHaveBeenLastCalledWith("GAME01", 2, 6);
    });

    it("forwards the occupancy the host publishes while it starts accepting guests", async () => {
      const broker = makeBroker();
      mockHostPublishInstallation.mockImplementationOnce(() => {
        const hostEventHandler = mockHostOnEvent.mock.calls[0][0];
        hostEventHandler({ type: "lobbyUpdate", seats: [], joined: 1, total: 6 });
      });

      await adapter.initialize(listingCfg(broker), makeTestInstallation());

      expect(vi.mocked(broker.updateMetadata)).toHaveBeenCalledWith("GAME01", 1, 6);
    });

    it("withdraws the listing when the draft starts and sends nothing to it afterwards", async () => {
      const broker = makeBroker();
      await adapter.initialize(listingCfg(broker), makeTestInstallation());
      const hostEventHandler = mockHostOnEvent.mock.calls[0][0];

      hostEventHandler({ type: "draftStarted", view: mockView("Drafting") });

      expect(adapter.status).toBe("drafting");
      expect(broker.unregister).toHaveBeenCalledTimes(1);
      expect(broker.unregister).toHaveBeenCalledWith("GAME01");
      expect(broker.close).toHaveBeenCalledTimes(1);
      const unregisterOrder = vi.mocked(broker.unregister).mock.invocationCallOrder[0];
      const closeOrder = vi.mocked(broker.close).mock.invocationCallOrder[0];
      expect(unregisterOrder).toBeLessThan(closeOrder);

      const updateCallsBefore = vi.mocked(broker.updateMetadata).mock.calls.length;
      hostEventHandler({ type: "lobbyUpdate", seats: [], joined: 4, total: 6 });
      expect(broker.updateMetadata).toHaveBeenCalledTimes(updateCallsBefore);

      await adapter.dispose();
      expect(broker.unregister).toHaveBeenCalledTimes(1);
    });

    it.each([
      ["without preserving the session", {} as { preserveSession?: boolean }],
      ["while preserving the session", { preserveSession: true }],
    ])("withdraws the listing when the pod is disposed, %s", async (_label, options) => {
      const broker = makeBroker();
      await adapter.initialize(listingCfg(broker), makeTestInstallation());

      await adapter.dispose(options);

      expect(broker.unregister).toHaveBeenCalledTimes(1);
      expect(broker.unregister).toHaveBeenCalledWith("GAME01");
      expect(broker.close).toHaveBeenCalledTimes(1);
      const unregisterOrder = vi.mocked(broker.unregister).mock.invocationCallOrder[0];
      const closeOrder = vi.mocked(broker.close).mock.invocationCallOrder[0];
      expect(unregisterOrder).toBeLessThan(closeOrder);
    });

    it("withdraws a listing whose pod then fails to start", async () => {
      const broker = makeBroker();
      mockHostInitialize.mockRejectedValueOnce(new Error("draft host failed to start"));

      await expect(adapter.initialize(listingCfg(broker), makeTestInstallation())).rejects.toThrow(
        "draft host failed to start",
      );

      expect(broker.registerHost).toHaveBeenCalledTimes(1);
      expect(broker.unregister).toHaveBeenCalledTimes(1);
      expect(broker.unregister).toHaveBeenCalledWith("GAME01");
      expect(broker.close).toHaveBeenCalledTimes(1);
    });

    it("withdraws a registration that completes after setup is cancelled", async () => {
      let resolveRegister!: (result: { gameCode: string; playerToken: string }) => void;
      const broker = makeBroker({
        registerHost: vi.fn(
          () => new Promise<{ gameCode: string; playerToken: string }>((resolve) => { resolveRegister = resolve; }),
        ),
      });
      const controller = new AbortController();

      const init = adapter.initialize({ ...listingCfg(broker), signal: controller.signal }, makeTestInstallation());
      const initSettled = expect(init).rejects.toThrow("initialization aborted");
      await Promise.resolve();
      await Promise.resolve();
      controller.abort();
      resolveRegister({ gameCode: "GAME01", playerToken: "tok" });
      await initSettled;

      expect(broker.unregister).toHaveBeenCalledTimes(1);
      expect(broker.unregister).toHaveBeenCalledWith("GAME01");
      expect(broker.close).toHaveBeenCalledTimes(1);
      const { P2PDraftHost } = await import("../p2p-draft-host");
      expect(P2PDraftHost).not.toHaveBeenCalled();
    });

    it("fails setup when the lobby refuses the listing", async () => {
      const broker = makeBroker({
        registerHost: vi.fn(async () => {
          throw new Error("Room name too long");
        }),
      });

      await expect(adapter.initialize(listingCfg(broker), makeTestInstallation())).rejects.toThrow(
        "Room name too long",
      );

      expect(adapter.status).toBe("error");
      expect(events).toContainEqual({ type: "error", message: "Room name too long" });
      const { P2PDraftHost } = await import("../p2p-draft-host");
      expect(P2PDraftHost).not.toHaveBeenCalled();
      expect(broker.close).toHaveBeenCalledTimes(1);
      expect(broker.unregister).not.toHaveBeenCalled();
    });

    it("relays occupancy to listeners when no listing is configured", async () => {
      await adapter.initialize({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 6,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      }, makeTestInstallation());
      const hostEventHandler = mockHostOnEvent.mock.calls[0][0];

      hostEventHandler({ type: "lobbyUpdate", seats: [], joined: 2, total: 6 });
      expect(events).toContainEqual({ type: "lobbyUpdate", seats: [], joined: 2, total: 6 });

      hostEventHandler({ type: "draftStarted", view: mockView("Drafting") });
      await expect(adapter.dispose()).resolves.toBeUndefined();
    });

    it("closes the lobby connection when the pod's peer cannot be created", async () => {
      const { hostRoom } = await import("../../network/connection");
      (hostRoom as ReturnType<typeof vi.fn>).mockRejectedValueOnce(new Error("signaling down"));
      const broker = makeBroker();

      await expect(adapter.initialize(listingCfg(broker), makeTestInstallation())).rejects.toThrow("signaling down");

      expect(broker.registerHost).not.toHaveBeenCalled();
      expect(broker.close).toHaveBeenCalledTimes(1);
      expect(broker.unregister).not.toHaveBeenCalled();
    });

    it("withdraws the listing even when tearing down the pod fails", async () => {
      const broker = makeBroker();
      await adapter.initialize(listingCfg(broker), makeTestInstallation());
      mockHostTerminateDraft.mockRejectedValueOnce(new Error("idb down"));

      await expect(adapter.dispose()).rejects.toThrow("idb down");

      expect(broker.unregister).toHaveBeenCalledTimes(1);
      expect(broker.unregister).toHaveBeenCalledWith("GAME01");
      expect(broker.close).toHaveBeenCalledTimes(1);
    });

    it("closes the lobby connection when the pod is disposed while its peer is being created", async () => {
      const { hostRoom } = await import("../../network/connection");
      let resolveHostRoom!: (r: ReturnType<typeof mockHostResult>) => void;
      (hostRoom as ReturnType<typeof vi.fn>).mockImplementationOnce(
        () => new Promise<ReturnType<typeof mockHostResult>>((resolve) => { resolveHostRoom = resolve; }),
      );
      const broker = makeBroker();

      const init = adapter.initialize(listingCfg(broker), makeTestInstallation());
      const initSettled = expect(init).rejects.toThrow("initialization aborted");
      await Promise.resolve();
      const disposing = adapter.dispose();
      resolveHostRoom(mockHostResult());
      await initSettled;
      await disposing;

      expect(broker.registerHost).not.toHaveBeenCalled();
      expect(broker.close).toHaveBeenCalledTimes(1);
      expect(broker.unregister).not.toHaveBeenCalled();
    });

    it("sends nothing to its listing once disposal begins", async () => {
      const broker = makeBroker();
      let reentrantDispose: Promise<void> | undefined;
      const unsub = adapter.onEvent((e) => {
        if (e.type === "statusChanged" && e.status === "lobby") {
          reentrantDispose = adapter.dispose();
          const hostEventHandler = mockHostOnEvent.mock.calls[0][0];
          hostEventHandler({ type: "lobbyUpdate", seats: [], joined: 4, total: 6 });
        }
      });

      await adapter.initialize(listingCfg(broker), makeTestInstallation());
      unsub();
      await reentrantDispose;

      expect(broker.updateMetadata).not.toHaveBeenCalled();
      expect(broker.unregister).toHaveBeenCalledTimes(1);
      expect(broker.unregister).toHaveBeenCalledWith("GAME01");
      expect(broker.close).toHaveBeenCalledTimes(1);
    });
  });

  describe("durable initialization abort, handover signals, and shared disposal drains", () => {
    const baseConfig: DraftPodHostConfig = {
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
    };

    const recoveredSession: PersistedDraftHostSession = {
      persistenceId: "draft-1",
      roomCode: "ABCDE",
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      seatTokens: { 0: "host" },
      seatNames: { 0: "Host" },
      kickedTokens: [],
      draftStarted: true,
      draftCode: "draft-1",
      draftSessionJson: '{"status":"Drafting"}',
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
    };

    it("closes the pending host and destroys the peer synchronously on abort during held host.initialize and shares the drain", async () => {
      const { hostRoom } = await import("../../network/connection");
      const result = mockHostResult();
      (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValueOnce(result);

      let markInitEntered!: () => void;
      const hostInitEntered = new Promise<void>((resolve) => { markInitEntered = resolve; });
      let releaseInitialize: (() => void) | undefined;
      mockHostInitialize.mockImplementationOnce(
        () => new Promise<void>((resolve) => {
          markInitEntered();
          releaseInitialize = resolve;
        }),
      );

      let releaseHostDispose: (() => void) | undefined;
      mockHostDispose.mockImplementationOnce(
        () => new Promise<void>((resolve) => {
          releaseHostDispose = resolve;
        }),
      );
      onTestFinished(() => {
        releaseInitialize?.();
        releaseHostDispose?.();
      });

      const controller = new AbortController();
      const init = adapter.initialize({ ...baseConfig, signal: controller.signal }, makeTestInstallation());
      const initSettled = expect(init).rejects.toThrow("initialization aborted");
      await hostInitEntered;

      controller.abort();
      expect(mockHostDispose).toHaveBeenCalledOnce();
      expect(result.destroy).toHaveBeenCalledOnce();

      let disposeSettled = false;
      const disposing = adapter.dispose({ preserveSession: true }).then(() => { disposeSettled = true; });
      await Promise.resolve();
      await Promise.resolve();
      expect(mockHostDispose).toHaveBeenCalledOnce();
      expect(disposeSettled).toBe(false);

      releaseInitialize!();
      await Promise.resolve();
      await Promise.resolve();
      expect(disposeSettled).toBe(false);

      releaseHostDispose!();
      await initSettled;
      await disposing;
      expect(disposeSettled).toBe(true);
      expect(mockHostDispose).toHaveBeenCalledOnce();
      expect(result.destroy).toHaveBeenCalledOnce();
    });

    it("calls synchronous void host.dispose once on abort during held host.initialize", async () => {
      const { hostRoom } = await import("../../network/connection");
      const result = mockHostResult();
      (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValueOnce(result);

      let markInitEntered!: () => void;
      const hostInitEntered = new Promise<void>((resolve) => { markInitEntered = resolve; });
      let releaseInitialize: (() => void) | undefined;
      mockHostInitialize.mockImplementationOnce(
        () => new Promise<void>((resolve) => {
          markInitEntered();
          releaseInitialize = resolve;
        }),
      );
      onTestFinished(() => { releaseInitialize?.(); });
      mockHostDispose.mockImplementationOnce(() => undefined);

      const controller = new AbortController();
      const init = adapter.initialize({ ...baseConfig, signal: controller.signal }, makeTestInstallation());
      const initSettled = expect(init).rejects.toThrow("initialization aborted");
      await hostInitEntered;

      controller.abort();
      expect(mockHostDispose).toHaveBeenCalledOnce();
      releaseInitialize!();
      await initSettled;
      await adapter.dispose({ preserveSession: true });
      expect(mockHostDispose).toHaveBeenCalledOnce();
      expect(result.destroy).toHaveBeenCalledOnce();
    });

    it("still awaits pendingHostDisposal and clears hostResult when pendingHostResult.destroy throws on init failure", async () => {
      const { hostRoom } = await import("../../network/connection");
      const result = mockHostResult();
      result.destroy.mockImplementation(() => {
        throw new Error("peer destroy boom");
      });
      (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValueOnce(result);

      mockHostInitialize.mockRejectedValueOnce(new Error("first write failed"));
      let markDisposeEntered!: () => void;
      const disposeEntered = new Promise<void>((resolve) => { markDisposeEntered = resolve; });
      let releaseHostDispose: (() => void) | undefined;
      mockHostDispose.mockImplementationOnce(
        () => new Promise<void>((resolve) => {
          markDisposeEntered();
          releaseHostDispose = resolve;
        }),
      );
      onTestFinished(() => { releaseHostDispose?.(); });

      let initSettled = false;
      const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
      const init = adapter.initialize(baseConfig, makeTestInstallation()).finally(() => { initSettled = true; });
      const expectedInit = expect(init).rejects.toThrow("first write failed");
      await disposeEntered;
      await Promise.resolve();
      expect(initSettled).toBe(false);
      expect(adapter.roomCode).toBeNull();

      releaseHostDispose!();
      await expectedInit;
      warn.mockRestore();
      expect(adapter.roomCode).toBeNull();
      expect(result.destroy).toHaveBeenCalledOnce();

      await expect(adapter.dispose({ preserveSession: true })).resolves.toBeUndefined();
      expect(result.destroy).toHaveBeenCalledOnce();
    });

    it("aborts a provisional recovery on config.signal before commit and detaches config.signal after commit", async () => {
      const { hostRoom } = await import("../../network/connection");
      vi.mocked(loadDraftHostSession).mockResolvedValue(admittedHostSession(recoveredSession));

      // Post-commit detachment: aborting config.signal synchronously inside commit does not dispose the committed host.
      const resultA = mockHostResult();
      (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValueOnce(resultA);
      mockHostRestoreFromPersisted.mockResolvedValueOnce(mockView("Drafting"));
      const attemptA = new AbortController();
      await adapter.initialize(
        {
          ...baseConfig,
          persistenceId: recoveredSession.persistenceId,
          signal: attemptA.signal,
          recovery: { session: recoveredSession },
        },
        makeTestInstallation({
          prepare: () => ({
            locator: null,
            commit: () => {
              attemptA.abort();
              return () => {};
            },
          }),
        }),
      );
      expect(adapter.status).toBe("drafting");
      expect(mockHostDispose).not.toHaveBeenCalled();
      expect(resultA.destroy).not.toHaveBeenCalled();
      await adapter.dispose({ preserveSession: true });

      // Pre-commit abort: aborting config.signal during held host.initialize disposes the provisional host and peer.
      vi.clearAllMocks();
      vi.mocked(loadDraftHostSession).mockResolvedValue(admittedHostSession(recoveredSession));
      const adapterB = new DraftPodHostAdapter();
      const resultB = mockHostResult();
      (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValueOnce(resultB);
      mockHostRestoreFromPersisted.mockResolvedValueOnce(mockView("Drafting"));
      let markInitEntered!: () => void;
      const initEntered = new Promise<void>((resolve) => { markInitEntered = resolve; });
      let releaseInit: (() => void) | undefined;
      mockHostInitialize.mockImplementationOnce(
        () => new Promise<void>((resolve) => {
          markInitEntered();
          releaseInit = resolve;
        }),
      );
      onTestFinished(() => { releaseInit?.(); });

      const attemptB = new AbortController();
      const initB = adapterB.initialize(
        {
          ...baseConfig,
          persistenceId: recoveredSession.persistenceId,
          signal: attemptB.signal,
          recovery: { session: recoveredSession },
        },
        makeTestInstallation(),
      );
      const initBSettled = expect(initB).rejects.toThrow("initialization aborted");
      await initEntered;

      attemptB.abort();
      expect(mockHostDispose).toHaveBeenCalledOnce();
      expect(resultB.destroy).toHaveBeenCalledOnce();

      releaseInit!();
      await initBSettled;
      await adapterB.dispose({ preserveSession: true });
    });

    it("shares terminal and resource drains across concurrent dispose callers without skipping terminateDraft", async () => {
      const { hostRoom } = await import("../../network/connection");

      const pendingReleases: Array<() => void> = [];
      onTestFinished(() => {
        for (const release of pendingReleases) release();
      });

      // false + false
      const res1 = mockHostResult();
      (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValueOnce(res1);
      await adapter.initialize(baseConfig, makeTestInstallation());
      let markTerm1!: () => void;
      const term1Entered = new Promise<void>((resolve) => { markTerm1 = resolve; });
      let releaseTerm1!: () => void;
      mockHostTerminateDraft.mockImplementationOnce(
        () => new Promise<void>((resolve) => {
          markTerm1();
          releaseTerm1 = resolve;
          pendingReleases.push(resolve);
        }),
      );
      const falseFirst = adapter.dispose({ preserveSession: false });
      await term1Entered;
      const falseSecond = adapter.dispose({ preserveSession: false });
      expect(mockHostTerminateDraft).toHaveBeenCalledOnce();
      releaseTerm1();
      await Promise.all([falseFirst, falseSecond]);
      expect(mockHostTerminateDraft).toHaveBeenCalledOnce();
      expect(mockHostDispose).not.toHaveBeenCalled();
      expect(res1.destroy).toHaveBeenCalledOnce();

      // true + true
      vi.clearAllMocks();
      const res2 = mockHostResult();
      (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValueOnce(res2);
      await adapter.initialize(baseConfig, makeTestInstallation());
      let markDisp2!: () => void;
      const disp2Entered = new Promise<void>((resolve) => { markDisp2 = resolve; });
      let releaseDisp2!: () => void;
      mockHostDispose.mockImplementationOnce(
        () => new Promise<void>((resolve) => {
          markDisp2();
          releaseDisp2 = resolve;
          pendingReleases.push(resolve);
        }),
      );
      const t1 = adapter.dispose({ preserveSession: true });
      await disp2Entered;
      const t2 = adapter.dispose({ preserveSession: true });
      expect(mockHostDispose).toHaveBeenCalledOnce();
      releaseDisp2();
      await Promise.all([t1, t2]);
      expect(mockHostDispose).toHaveBeenCalledOnce();
      expect(mockHostTerminateDraft).not.toHaveBeenCalled();
      expect(res2.destroy).toHaveBeenCalledOnce();

      // false + true (succeeding)
      vi.clearAllMocks();
      const res3 = mockHostResult();
      (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValueOnce(res3);
      await adapter.initialize(baseConfig, makeTestInstallation());
      let markTerm3!: () => void;
      const term3Entered = new Promise<void>((resolve) => { markTerm3 = resolve; });
      let releaseTerm3!: () => void;
      mockHostTerminateDraft.mockImplementationOnce(
        () => new Promise<void>((resolve) => {
          markTerm3();
          releaseTerm3 = resolve;
          pendingReleases.push(resolve);
        }),
      );
      const ftFalse = adapter.dispose({ preserveSession: false });
      await term3Entered;
      const ftTrue = adapter.dispose({ preserveSession: true });
      await Promise.resolve();
      expect(res3.destroy).not.toHaveBeenCalled();
      releaseTerm3();
      await Promise.all([ftFalse, ftTrue]);
      expect(mockHostTerminateDraft).toHaveBeenCalledOnce();
      expect(mockHostDispose).not.toHaveBeenCalled();
      expect(res3.destroy).toHaveBeenCalledOnce();

      // true (held in host.dispose) + false (succeeding)
      vi.clearAllMocks();
      const res4 = mockHostResult();
      (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValueOnce(res4);
      await adapter.initialize(baseConfig, makeTestInstallation());
      let markDisp4!: () => void;
      const disp4Entered = new Promise<void>((resolve) => { markDisp4 = resolve; });
      let releaseDisp4!: () => void;
      mockHostDispose.mockImplementationOnce(
        () => new Promise<void>((resolve) => {
          markDisp4();
          releaseDisp4 = resolve;
          pendingReleases.push(resolve);
        }),
      );
      let markTerm4!: () => void;
      const term4Entered = new Promise<void>((resolve) => { markTerm4 = resolve; });
      let releaseTerm4!: () => void;
      mockHostTerminateDraft.mockImplementationOnce(
        () => new Promise<void>((resolve) => {
          markTerm4();
          releaseTerm4 = resolve;
          pendingReleases.push(resolve);
        }),
      );
      const tfTrue = adapter.dispose({ preserveSession: true });
      await disp4Entered;
      const tfFalse = adapter.dispose({ preserveSession: false });
      await Promise.resolve();
      await Promise.resolve();
      expect(mockHostTerminateDraft).toHaveBeenCalledOnce();
      await term4Entered;
      releaseDisp4();
      await Promise.resolve();
      await Promise.resolve();
      expect(res4.destroy).not.toHaveBeenCalled();
      releaseTerm4();
      await Promise.all([tfTrue, tfFalse]);
      expect(mockHostTerminateDraft).toHaveBeenCalledOnce();
      expect(mockHostDispose).toHaveBeenCalledOnce();
      expect(res4.destroy).toHaveBeenCalledOnce();
    });

    it.each([
      "concurrent-false-first",
      "concurrent-true-held-false-rejects-first",
      "sequential-failed-false-then-true",
    ] as const)(
      "preserves this.host across preserveSession:true after a rejecting terminateDraft (%s) until retry succeeds",
      async (order) => {
        const { hostRoom } = await import("../../network/connection");
        const result = mockHostResult();
        (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValueOnce(result);
        await adapter.initialize(baseConfig, makeTestInstallation());

        if (order === "concurrent-false-first") {
          let markTermEntered!: () => void;
          const termEntered = new Promise<void>((resolve) => { markTermEntered = resolve; });
          let rejectTerm!: (error: Error) => void;
          mockHostTerminateDraft
            .mockImplementationOnce(
              () => new Promise<void>((_resolve, reject) => {
                markTermEntered();
                rejectTerm = reject;
              }),
            )
            .mockResolvedValueOnce(undefined);

          const firstFalse = adapter.dispose({ preserveSession: false });
          await termEntered;
          const concurrentTrue = adapter.dispose({ preserveSession: true });
          rejectTerm(new Error("clear failed"));

          await expect(firstFalse).rejects.toThrow("clear failed");
          await expect(concurrentTrue).resolves.toBeUndefined();
          expect(result.destroy).toHaveBeenCalledOnce();
        } else if (order === "concurrent-true-held-false-rejects-first") {
          let markDispEntered!: () => void;
          const dispEntered = new Promise<void>((resolve) => { markDispEntered = resolve; });
          let releaseDisp!: () => void;
          mockHostDispose.mockImplementationOnce(
            () => new Promise<void>((resolve) => {
              markDispEntered();
              releaseDisp = resolve;
            }),
          );
          let markTermEntered!: () => void;
          const termEntered = new Promise<void>((resolve) => { markTermEntered = resolve; });
          let rejectTerm!: (error: Error) => void;
          mockHostTerminateDraft
            .mockImplementationOnce(
              () => new Promise<void>((_resolve, reject) => {
                markTermEntered();
                rejectTerm = reject;
              }),
            )
            .mockResolvedValueOnce(undefined);

          const concurrentTrue = adapter.dispose({ preserveSession: true });
          await dispEntered;
          const concurrentFalse = adapter.dispose({ preserveSession: false });
          await termEntered;

          rejectTerm(new Error("clear failed"));
          await expect(concurrentFalse).rejects.toThrow("clear failed");
          releaseDisp();
          await expect(concurrentTrue).resolves.toBeUndefined();
          expect(result.destroy).toHaveBeenCalledOnce();
        } else {
          mockHostTerminateDraft
            .mockRejectedValueOnce(new Error("clear failed"))
            .mockResolvedValueOnce(undefined);

          await expect(adapter.dispose({ preserveSession: false })).rejects.toThrow("clear failed");
          await expect(adapter.dispose({ preserveSession: true })).resolves.toBeUndefined();
          expect(result.destroy).toHaveBeenCalledOnce();
        }

        // Retry terminateDraft succeeds, does not double-destroy hostResult, and clears this.host.
        await expect(adapter.dispose({ preserveSession: false })).resolves.toBeUndefined();
        expect(mockHostTerminateDraft).toHaveBeenCalledTimes(2);
        expect(result.destroy).toHaveBeenCalledOnce();
        await expect(adapter.startDraft()).rejects.toThrow("Host not initialized");

        // Follow-up terminal dispose does not re-run terminateDraft.
        await expect(adapter.dispose({ preserveSession: false })).resolves.toBeUndefined();
        expect(mockHostTerminateDraft).toHaveBeenCalledTimes(2);
      },
    );

    it("retries resource disposal cleanly after a rejecting host.dispose", async () => {
      const { hostRoom } = await import("../../network/connection");
      const result = mockHostResult();
      (hostRoom as ReturnType<typeof vi.fn>).mockResolvedValueOnce(result);
      await adapter.initialize(baseConfig, makeTestInstallation());

      mockHostDispose
        .mockRejectedValueOnce(new Error("dispose failed"))
        .mockResolvedValueOnce(undefined);

      await expect(adapter.dispose({ preserveSession: true })).rejects.toThrow("dispose failed");
      expect(result.destroy).not.toHaveBeenCalled();

      await expect(adapter.dispose({ preserveSession: true })).resolves.toBeUndefined();
      expect(mockHostDispose).toHaveBeenCalledTimes(2);
      expect(result.destroy).toHaveBeenCalledOnce();
      await expect(adapter.startDraft()).rejects.toThrow("Host not initialized");
    });
  });
});

// ── DraftPodGuestAdapter Tests ─────────────────────────────────────────

describe("DraftPodGuestAdapter", () => {
  let adapter: DraftPodGuestAdapter;
  let events: DraftPodGuestEvent[];

  beforeEach(async () => {
    vi.clearAllMocks();
    mockGuestRecoveryRevoked = false;
    mockGuestHasNoLeaveSession = false;
    const { joinRoom } = await import("../../network/connection");
    (joinRoom as ReturnType<typeof vi.fn>).mockResolvedValue(mockJoinResult());

    adapter = new DraftPodGuestAdapter();
    events = [];
    adapter.onEvent((e) => events.push(e));
  });

  afterEach(async () => {
    await adapter.dispose();
    vi.useRealTimers();
  });

  it("starts in idle status", () => {
    expect(adapter.status).toBe("idle");
    expect(adapter.seatIndex).toBeNull();
    expect(adapter.draftCode).toBeNull();
    expect(adapter.currentView).toBeNull();
  });

  it("transitions to lobby after initialization", async () => {
    await adapter.initialize({
      kind: "new",
      roomCode: "ABCDE",
      displayName: "Alice",
    });

    expect(adapter.status).toBe("lobby");

    const statusEvents = events.filter((e) => e.type === "statusChanged");
    expect(statusEvents).toContainEqual({ type: "statusChanged", status: "connecting" });
    expect(statusEvents).toContainEqual({ type: "statusChanged", status: "lobby" });
  });

  it("does not look up a reconnect token for a new join", async () => {
    const { loadDraftGuestSession } = await import("../../services/draftPersistence");
    await adapter.initialize({
      kind: "new",
      roomCode: "ABCDE",
      displayName: "Alice",
    });

    expect(loadDraftGuestSession).not.toHaveBeenCalled();
  });

  it("refuses to send a reconnect capability to a different host peer", async () => {
    const { joinRoom } = await import("../../network/connection");
    const mismatched = {
      ...mockJoinResult(),
      conn: { peer: "phase2-OTHER" },
    };
    (joinRoom as ReturnType<typeof vi.fn>).mockResolvedValueOnce(mismatched);

    await expect(adapter.initialize({
      kind: "reconnect",
      roomCode: "ABCDE",
      displayName: "Alice",
      hostPeerId: "phase2-ABCDE",
      draftToken: "opaque-token",
    })).rejects.toThrow("host changed");
    expect(mockGuestInitialize).not.toHaveBeenCalled();
    expect(mismatched.destroyPeer).toHaveBeenCalledOnce();
  });

  it("retries only credentialed reconnect room joins within a bounded budget", async () => {
    vi.useFakeTimers();
    const { joinRoom } = await import("../../network/connection");
    (joinRoom as ReturnType<typeof vi.fn>)
      .mockRejectedValueOnce(new Error("first transport failure"))
      .mockRejectedValueOnce(new Error("second transport failure"))
      .mockResolvedValueOnce(mockJoinResult());

    const reconnecting = adapter.initialize({
      kind: "reconnect",
      roomCode: "ABCDE",
      displayName: "Alice",
      hostPeerId: "phase2-ABCDE",
      draftToken: "opaque-token",
    });
    await vi.runAllTimersAsync();
    await expect(reconnecting).resolves.toBeUndefined();
    expect(joinRoom).toHaveBeenCalledTimes(3);
  });

  it("aborts a credentialed reconnect join without starting another attempt", async () => {
    vi.useFakeTimers();
    const { joinRoom } = await import("../../network/connection");
    (joinRoom as ReturnType<typeof vi.fn>).mockRejectedValue(new Error("transport failure"));
    const controller = new AbortController();

    const reconnecting = adapter.initialize({
      kind: "reconnect",
      roomCode: "ABCDE",
      displayName: "Alice",
      hostPeerId: "phase2-ABCDE",
      draftToken: "opaque-token",
      signal: controller.signal,
    });
    await Promise.resolve();
    controller.abort();
    await expect(reconnecting).rejects.toMatchObject({ name: "AbortError" });
    expect(joinRoom).toHaveBeenCalledTimes(1);
  });

  it("passes a reconnect config through without a join fallback", async () => {
    await adapter.initialize({
      kind: "reconnect",
      roomCode: "ABCDE",
      displayName: "Alice",
      hostPeerId: "phase2-ABCDE",
      draftToken: "opaque-token",
    });

    const { P2PDraftGuest } = await import("../p2p-draft-guest");
    expect(P2PDraftGuest).toHaveBeenLastCalledWith(
      expect.anything(),
      "phase2-ABCDE",
      expect.anything(),
      expect.objectContaining({ kind: "reconnect", draftToken: "opaque-token" }),
    );
  });

  it("preserves recovery credentials for lifecycle disposal but clears them on explicit leave", async () => {
    await adapter.initialize({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });
    await expect(adapter.dispose()).resolves.toBe("disposed");
    expect(mockGuestDispose).toHaveBeenCalled();
    expect(mockGuestLeave).not.toHaveBeenCalled();

    adapter = new DraftPodGuestAdapter();
    await adapter.initialize({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });
    await expect(adapter.dispose({ preserveRecovery: false })).resolves.toBe("acknowledged");
    expect(mockGuestLeave).toHaveBeenCalled();
  });

  it("locally disposes an ordinary explicit leave without a session", async () => {
    await adapter.initialize({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });
    mockGuestHasNoLeaveSession = true;

    await expect(adapter.dispose({ preserveRecovery: false })).resolves.toBe("disposed");
    expect(mockGuestDispose).toHaveBeenCalledOnce();
    expect(mockGuestLeave).not.toHaveBeenCalled();
  });

  it("retains guest event ownership when an explicit leave is not acknowledged", async () => {
    await adapter.initialize({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });
    const guestEventHandler = mockGuestOnEvent.mock.calls[0][0];
    const guestEventUnsub = mockGuestOnEvent.mock.results[0]!.value as ReturnType<typeof vi.fn>;
    mockGuestLeave.mockRejectedValueOnce(new Error("Draft host disconnected before acknowledging leave"));

    await expect(adapter.dispose({ preserveRecovery: false })).rejects.toThrow("disconnected before acknowledging leave");
    expect(guestEventUnsub).not.toHaveBeenCalled();

    guestEventHandler({ type: "reconnecting", attempt: 1 });
    expect(events).toContainEqual({ type: "reconnecting", attempt: 1 });

    await adapter.dispose({ preserveRecovery: false });
    expect(guestEventUnsub).toHaveBeenCalledOnce();
  });

  it("locally disposes an explicitly exited guest after its recovery is revoked", async () => {
    await adapter.initialize({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });
    const guestEventHandler = mockGuestOnEvent.mock.calls[0][0];
    mockGuestRecoveryRevoked = true;
    guestEventHandler({ type: "hostLeft", reason: "Host left" });

    await expect(adapter.dispose({ preserveRecovery: false })).resolves.toBe("terminal");
    expect(mockGuestDispose).toHaveBeenCalled();
    expect(mockGuestLeave).not.toHaveBeenCalled();
  });

  it("emits error on connection failure", async () => {
    const { joinRoom } = await import("../../network/connection");
    (joinRoom as ReturnType<typeof vi.fn>).mockRejectedValue(
      new Error("Connection timed out"),
    );

    await expect(
      adapter.initialize({ kind: "new", roomCode: "ZZZZZ", displayName: "Bob" }),
    ).rejects.toThrow("Connection timed out");

    expect(adapter.status).toBe("error");
    expect(events).toContainEqual({
      type: "error",
      message: "Connection timed out",
    });
  });

  it("delegates submitPick to P2PDraftGuest", async () => {
    await adapter.initialize({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });

    await adapter.submitPick(["card-456"]);
    expect(mockGuestSubmitPick).toHaveBeenCalledWith(["card-456"]);
  });

  it("delegates draft-effect picks to P2PDraftGuest", async () => {
    await adapter.initialize({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });

    await adapter.submitPickWithDraftEffect("cogwork-1", ["card-1", "card-2"]);
    expect(mockGuestSubmitPickWithDraftEffect).toHaveBeenCalledWith("cogwork-1", ["card-1", "card-2"]);
  });

  it("delegates submitDeck to P2PDraftGuest", async () => {
    await adapter.initialize({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });

    await adapter.submitDeck(["Swamp", "Mountain"], ["Gyruda, Doom of Depths"]);
    expect(mockGuestSubmitDeck).toHaveBeenCalledWith(
      ["Swamp", "Mountain"],
      ["Gyruda, Doom of Depths"],
    );
  });

  it("awaits workspace delegation and propagates guest rejection", async () => {
    await expect(adapter.updateWorkspace(restoredWorkspace)).rejects.toThrow("Guest not initialized");
    await adapter.initialize({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });
    await adapter.updateWorkspace(restoredWorkspace);
    expect(mockGuestUpdateWorkspace).toHaveBeenCalledWith(restoredWorkspace);
    mockGuestUpdateWorkspace.mockRejectedValueOnce(new Error("guest update failed"));
    await expect(adapter.updateWorkspace(restoredWorkspace)).rejects.toThrow("guest update failed");
  });

  it("throws when actions called before initialize", async () => {
    await expect(adapter.submitPick(["x"])).rejects.toThrow("Guest not initialized");
    await expect(adapter.submitDeck([], [])).rejects.toThrow("Guest not initialized");
  });

  it("maps P2PDraftGuest events to DraftPodGuestEvents", async () => {
    await adapter.initialize({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });

    const guestEventHandler = mockGuestOnEvent.mock.calls[0][0];

    // A committed recovery pointer passes through verbatim, with the
    // transaction's capability it was handed with and no status change.
    const pointer = { roomCode: "ABCDE", displayName: "Alice", hostPeerId: "host-peer", capabilityId: "cap-1" };
    const recovery = {} as ActiveDraftPointerTxn;
    const statusBeforePointer = adapter.status;
    const eventsBeforePointer = events.length;
    guestEventHandler({ type: "recoveryCommitted", pointer, recovery });
    expect(events.slice(eventsBeforePointer)).toEqual([{ type: "recoveryCommitted", pointer, recovery }]);
    const reemitted = events[eventsBeforePointer] as Extract<DraftPodGuestEvent, { type: "recoveryCommitted" }>;
    expect(reemitted.recovery).toBe(recovery);
    expect(adapter.status).toBe(statusBeforePointer);

    // Simulate join
    guestEventHandler({ type: "joined", seatIndex: 3, draftCode: "draft-001" });
    expect(adapter.seatIndex).toBe(3);
    expect(adapter.draftCode).toBe("draft-001");
    expect(events).toContainEqual({
      type: "joined",
      seatIndex: 3,
      draftCode: "draft-001",
    });

    guestEventHandler({ type: "workspaceRestored", workspaceState: restoredWorkspace });
    guestEventHandler({ type: "viewUpdated", view: mockView("Lobby") });
    guestEventHandler({ type: "workspaceRestored", workspaceState: null });
    expect(events.slice(-3).map((event) => event.type)).toEqual([
      "workspaceRestored",
      "viewUpdated",
      "workspaceRestored",
    ]);
    expect(events[events.length - 1]).toEqual({
      type: "workspaceRestored",
      workspaceState: null,
    });

    // Simulate view update with drafting status
    const draftView = mockView("Drafting");
    guestEventHandler({ type: "viewUpdated", view: draftView });
    expect(adapter.currentView).toBe(draftView);
    expect(adapter.status).toBe("drafting");

    // Simulate pause
    guestEventHandler({ type: "draftPaused", reason: "Player disconnected" });
    expect(events).toContainEqual({
      type: "draftPaused",
      reason: "Player disconnected",
    });

    // Simulate resume
    guestEventHandler({ type: "draftResumed" });
    expect(events).toContainEqual({ type: "draftResumed" });

    guestEventHandler({
      type: "reconnectFailed",
      failure: { kind: "retryable", message: "Host is restarting" },
    });
    expect(events).toContainEqual({
      type: "reconnectFailed",
      failure: { kind: "retryable", message: "Host is restarting" },
    });

    // Simulate kicked
    guestEventHandler({ type: "kicked", reason: "Host kicked you" });
    expect(adapter.status).toBe("kicked");

    // Simulate pairing
    guestEventHandler({
      type: "pairing",
      round: 1,
      table: 2,
      opponentName: "Bob",
      matchHostPeerId: "phase2-XYZ",
      matchId: "match-001",
    });
    expect(events).toContainEqual({
      type: "pairing",
      round: 1,
      table: 2,
      opponentName: "Bob",
      matchHostPeerId: "phase2-XYZ",
      matchId: "match-001",
    });
  });

  it("forwards a recovered deck-submission acceptance without installing its view", async () => {
    await adapter.initialize({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });
    const guestEventHandler = mockGuestOnEvent.mock.calls[0][0];

    const priorView = mockView("Deckbuilding");
    guestEventHandler({ type: "viewUpdated", view: priorView });
    expect(adapter.currentView).toBe(priorView);

    const recoveredView = mockView("Pairing");
    guestEventHandler({
      type: "recoveredDeckSubmissionAccepted",
      mainDeck: ["Island"],
      commanders: [],
      view: recoveredView,
    });

    expect(events).toContainEqual({
      type: "recoveredDeckSubmissionAccepted",
      mainDeck: ["Island"],
      commanders: [],
      view: recoveredView,
    });
    expect(adapter.currentView).toBe(priorView);
  });

  it("updates status based on DraftPlayerView status", async () => {
    await adapter.initialize({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });
    const guestEventHandler = mockGuestOnEvent.mock.calls[0][0];

    guestEventHandler({ type: "viewUpdated", view: mockView("Drafting") });
    expect(adapter.status).toBe("drafting");

    guestEventHandler({ type: "viewUpdated", view: mockView("Deckbuilding") });
    expect(adapter.status).toBe("deckbuilding");

    guestEventHandler({ type: "viewUpdated", view: mockView("Complete") });
    expect(adapter.status).toBe("complete");
  });

  it("cleans up on dispose", async () => {
    await adapter.initialize({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });

    await adapter.dispose();
    expect(mockGuestDispose).toHaveBeenCalledOnce();
    expect(mockGuestLeave).not.toHaveBeenCalled();
    expect(adapter.status).toBe("idle");
    expect(adapter.currentView).toBeNull();
    expect(adapter.seatIndex).toBeNull();
  });
});
