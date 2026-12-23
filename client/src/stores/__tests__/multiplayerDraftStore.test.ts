import { projectWorkspacePartition } from "../../components/draft/workspace/workspaceProjection";
/**
 * Tests for multiplayerDraftStore Zustand store.
 *
 * Verifies store state transitions and action delegation. The underlying
 * adapters are mocked — this layer tests the Zustand projection.
 */

import type { DraftWorkspaceState } from "../../components/draft/workspace/types";
import { readFileSync } from "node:fs";
import { dirname, resolve } from "node:path";
import { fileURLToPath } from "node:url";
import ts from "typescript";
import { act, cleanup, renderHook, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import {
  DraftDeckNotSubmittedError,
  draftPodScreen,
  isMultiplayerDraftPodLive,
  useMultiplayerDraftStore,
  type DraftPodScreen,
  type HostedDraftRecoveryOutcome,
  type MultiplayerDraftPhase,
} from "../multiplayerDraftStore";
import {
  clearDraftSettlementOutbox, draftMatchGameId, loadDraftSettlementOutbox,
  publishDraftHostLocator, restoreDraftHostLocator,
  type PersistedDraftGuestSession,
  type PersistedDraftHostSession,
} from "../../services/draftPersistence";
import { clearGame, loadP2PHostSessionStrict, saveDraftRoomHostStrict } from "../../services/gamePersistence";
import { clearP2PTerminalResult, commitP2PTerminalResult } from "../../services/p2pTerminalResult";
import {
  createDefaultDraftWorkspacePreferences,
  setArrivingCardBoardPreferences,
} from "../../components/draft/workspace/workspacePreferences";
import {
  awaitSavedDeckLibraryIdle,
  installFifoWebLocks,
  resetSavedDeckLibraryForTests,
  uninstallWebLocks,
} from "../../test/helpers/webLocks";
import { setSavedDeckTxnLockWaitForTests, withSavedDeckLibrary } from "../../services/savedDeckTransaction";
import {
  DraftPodHostAdapter,
  type DraftPodHostConfig,
  type DraftPodHostInstallation,
  type DraftPodHostStatus,
} from "../../adapter/draftPodHostAdapter";
import { DraftPodGuestAdapter } from "../../adapter/draftPodGuestAdapter";
import { draftViewPresentation, type DraftPlayerView } from "../../adapter/draft-adapter";
import type { ActionRejection, EngineAdapter, EngineSnapshot, GameState } from "../../adapter/types";
import { actionRejectionError } from "../../adapter/types";
import { ACTIVE_DRAFT_GUEST_KEY, ACTIVE_DRAFT_POD_KEY } from "../../constants/storage";
import { DraftPauseReason, type DraftMatchLaunch } from "../../network/draftProtocol";
import {
  commandAcknowledgement,
  draftIntergameDigest,
  type DraftIntergameCommand,
} from "../../services/intergameCommandLedger";
import { useAppNotificationStore } from "../../stores/appToastStore";
import { useGameStore } from "../../stores/gameStore";
import { useConnectivityStore } from "../connectivityStore";
import { usePreferencesStore } from "../preferencesStore";
import { useEffectivePriorityPassingMode } from "../effectivePriorityPassingMode";
import { useGameplayPreferencesSync } from "../../hooks/useGameplayPreferencesSync";
import { useMultiplayerStore } from "../multiplayerStore";
import { clearP2PSession, saveP2PSessionStrict } from "../../services/p2pSession";
import { detectAndParseDeck, expandParsedDeck } from "../../services/deckParser";
import type { PrintingEntry } from "../../services/scryfall";
import type * as DispatchModule from "../../game/dispatch";
import type * as Scryfall from "../../services/scryfall";
import type { SubmissionDeck } from "../../services/deckSubmission";
import { P2PGuestAdapter, P2PHostAdapter } from "../../adapter/p2p-adapter";
import {
  getDeckMeta,
  loadSavedDeck,
  loadSavedDeckFormat,
  STORAGE_KEY_PREFIX,
  writeDraftAutosaveDeck,
} from "../../constants/storage";

// ── Mocks ──────────────────────────────────────────────────────────────

let capturedHostEventHandler: ((event: unknown) => void) | null = null;
let capturedGuestEventHandler: ((event: unknown) => void) | null = null;

const guestRecovery = vi.hoisted(() => ({
  inspect: vi.fn(),
  loadSession: vi.fn(),
  clearIfCurrent: vi.fn(),
}));

const submissionIo = vi.hoisted(() => ({
  face: vi.fn(), printings: vi.fn(), bounds: vi.fn(),
  hostDestroy: vi.fn(), guestDestroy: vi.fn(),
}));
const hostRoomFull = vi.hoisted(() => vi.fn(() => true));
/** Whether a host adapter finds a saved board to resume; a fresh room has none. */
const hostResume = vi.hoisted(() => ({ restored: true }));
/** The gameplay preference sender. The real dispatch layer needs a live engine. */
const preferenceDispatch = vi.hoisted(() => ({
  send: vi.fn(async (_action: unknown, _adapter: unknown, _generation?: number) => true),
}));

vi.mock("../../game/dispatch", async (importOriginal) => ({
  ...(await importOriginal<typeof DispatchModule>()),
  dispatchActionForGameSession: preferenceDispatch.send,
}));

// draft-core's workspace operations cannot load under vitest; contract-faithful
// fakes stand in for them (and for the preparation that loads them).
// A test may hand back a controlled policy answer instead (`workspacePolicyCourier`).
const workspacePolicyCourier = vi.hoisted(() => ({
  answer: null as null | ((request: import("../../adapter/draft-adapter").DraftWorkspacePolicyRequest) => unknown),
  requests: [] as unknown[],
}));
vi.mock("../../adapter/draft-adapter", async (importOriginal) => {
  const fake = (await import("../../test/helpers/draftWorkspaceEngineFake")).draftWorkspaceEngineFakeExports;
  return {
    ...await importOriginal<typeof import("../../adapter/draft-adapter")>(),
    ...fake,
    resolveWorkspacePolicy: (request: import("../../adapter/draft-adapter").DraftWorkspacePolicyRequest) => {
      workspacePolicyCourier.requests.push(request);
      return workspacePolicyCourier.answer?.(request) ?? fake.resolveWorkspacePolicy(request);
    },
  };
});
vi.mock("../../services/scryfall", async (importOriginal) => ({
  ...await importOriginal<typeof Scryfall>(),
  getCardPrintings: submissionIo.printings,
}));

vi.mock("../../network/connection", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../network/connection")>()),
  hostRoom: vi.fn(async () => ({
    peer: { id: "host" }, onGuestConnected: vi.fn(), destroy: submissionIo.hostDestroy,
  })),
  joinRoom: vi.fn(async () => ({
    peer: { id: "guest" }, conn: { peer: "host" }, destroyPeer: submissionIo.guestDestroy,
  })),
}));

vi.mock("../../adapter/p2p-adapter", () => ({
  P2PHostAdapter: vi.fn(function () {
    let listener: ((event: unknown) => void) | undefined;
    return {
      onEvent: (next: (event: unknown) => void) => { listener = next; return () => {}; },
      initialize: vi.fn(async () => { if (hostRoomFull()) listener?.({ type: "roomFull" }); }),
      startPregameGame: vi.fn(async () => ({ log_entries: [] })),
      isDraftRoomUnavailable: vi.fn(() => false),
      resumeRestoredGameState: vi.fn(async () => hostResume.restored),
      getSnapshot: wasmMatchAdapterMock.adapter.getSnapshot,
      terminateGame: vi.fn(async () => {}),
      dispose: vi.fn(),
    };
  }),
  P2PGuestAdapter: vi.fn(function () {
    return {
      onEvent: vi.fn(() => () => {}),
      initialize: vi.fn(async () => {}),
      initializeGame: vi.fn(async () => ({ log_entries: [] })),
      getSnapshot: wasmMatchAdapterMock.adapter.getSnapshot,
      dispose: vi.fn(),
    };
  }),
}));

async function runMockHostInstallation(
  config: DraftPodHostConfig,
  installation: DraftPodHostInstallation,
  status: DraftPodHostStatus = mockHostAdapter.status,
): Promise<void> {
  const release = await installation.enter();
  try {
    if (!installation.isPreparingCurrent()) {
      throw new Error("Draft host installation superseded");
    }
    const prepared = installation.prepare({
      roomCode: config.preferredRoomCode ?? mockHostAdapter.roomCode ?? "",
      status,
      view: null,
      workspaceState: null,
    });
    if (prepared.locator) {
      await publishDraftHostLocator(prepared.locator);
    }
    if (!installation.isPublishedCurrent(prepared.locator)) {
      if (prepared.locator) await restoreDraftHostLocator(prepared.locator);
      throw new Error("Draft host installation publication superseded");
    }
    const notify = prepared.commit();
    notify();
  } finally {
    release();
  }
}

const mockHostAdapter = {
  onEvent: vi.fn((handler: (event: unknown) => void) => {
    capturedHostEventHandler = handler;
    return vi.fn();
  }),
  initialize: vi.fn(async (config: DraftPodHostConfig, installation: DraftPodHostInstallation) => {
    await runMockHostInstallation(config, installation);
  }),
  startDraft: vi.fn(async () => {}),
  submitPick: vi.fn(async () => mockView("Drafting")),
  submitPickWithDraftEffect: vi.fn(async () => mockView("Drafting")),
  submitSharedStackDecision: vi.fn(async () => mockView("Drafting")),
  submitDeck: vi.fn<DraftPodHostAdapter["submitDeck"]>(async () => mockView("Deckbuilding")),
  suggestLands: vi.fn(async () => ({})),
  updateWorkspace: vi.fn(async () => {}),
  getHostView: vi.fn(async () => mockView("Lobby")),
  kickPlayer: vi.fn(),
  requestPause: vi.fn(),
  requestResume: vi.fn(),
  overrideMatchResult: vi.fn(async () => {}),
  advanceRound: vi.fn(async () => {}),
  replaceSeatWithBot: vi.fn(async () => {}),
  submitMatchSettlement: vi.fn(async () => {}),
  submitAuthorized: vi.fn(),
  dispose: vi.fn(async () => {}),
  status: "idle" as const,
  roomCode: null,
  isFull: false,
  isStarted: false,
  isPaused: false,
};

const mockGuestAdapter = {
  onEvent: vi.fn((handler: (event: unknown) => void) => {
    capturedGuestEventHandler = handler;
    return vi.fn();
  }),
  initialize: vi.fn(async () => {}),
  submitPick: vi.fn(async () => {}),
  submitPickWithDraftEffect: vi.fn(async () => {}),
  submitSharedStackDecision: vi.fn(async () => {}),
  submitDeck: vi.fn<DraftPodGuestAdapter["submitDeck"]>(async () => {}),
  suggestLands: vi.fn(async () => ({})),
  updateWorkspace: vi.fn(async () => {}),
  submitAuthorized: vi.fn(),
  acknowledgeAuthorized: vi.fn(),
  sendMatchSettlement: vi.fn(),
  dispose: vi.fn(async () => {}),
  status: "idle" as const,
  seatIndex: null,
  draftCode: null,
  currentView: null,
};

const wasmMatchAdapterMock = vi.hoisted(() => {
  let boundConcede: (() => void) | undefined;
  const adapter = {
    supportsMatchConcede: undefined as true | undefined,
    sendMatchConcede: undefined as (() => void) | undefined,
    bindMatchConcede: vi.fn((run: () => void) => {
      boundConcede = run;
      adapter.supportsMatchConcede = true;
      adapter.sendMatchConcede = () => boundConcede?.();
    }),
    initialize: vi.fn(async () => {}),
    initializeGame: vi.fn(async (..._args: unknown[]) => ({ log_entries: [] })),
    getSnapshot: vi.fn(async () => ({
      seq: 1,
      state: { waiting_for: { type: "Priority", data: {} } },
      legalResult: {
        actions: [],
        autoPassRecommended: false,
        endContinuousEffectOffers: [],
        manaPaymentShortcutActions: [],
        spellCosts: {},
        legalActionsByObject: {},
      },
    })),
    dispose: vi.fn(),
  };
  return { adapter, WasmAdapter: vi.fn(function () { return adapter; }), reset: () => {
    boundConcede = undefined;
    adapter.supportsMatchConcede = undefined;
    adapter.sendMatchConcede = undefined;
    adapter.bindMatchConcede.mockClear();
    adapter.initialize.mockClear();
    adapter.initializeGame.mockClear();
    adapter.getSnapshot.mockClear();
    adapter.dispose.mockClear();
  } };
});

const matchLoopMock = vi.hoisted(() => ({
  controller: { start: vi.fn(), stop: vi.fn(), dispose: vi.fn() },
  create: vi.fn(),
}));

vi.mock("../../adapter/draftPodHostAdapter", () => ({
  UnreadableSavedDraftError: class UnreadableSavedDraftError extends Error {},
  DraftPodHostAdapter: vi.fn().mockImplementation(function () {
    return { ...mockHostAdapter };
  }),
}));

vi.mock("../../adapter/draftPodGuestAdapter", () => ({
  DraftPodGuestAdapter: vi.fn().mockImplementation(function () {
    return { ...mockGuestAdapter };
  }),
}));

vi.mock("../../services/draftPersistence", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../../services/draftPersistence")>()),
  inspectActiveDraftGuest: guestRecovery.inspect,
  loadDraftGuestSession: guestRecovery.loadSession,
  clearActiveDraftGuestIfCurrent: guestRecovery.clearIfCurrent,
}));

vi.mock("../../adapter/wasm-adapter", () => ({
  WasmAdapter: wasmMatchAdapterMock.WasmAdapter,
  getSharedAdapter: () => ({
    getCardFaceData: submissionIo.face,
    checkDeckPrintingsBounds: submissionIo.bounds,
  }),
}));

vi.mock("../../game/controllers/gameLoopController", () => ({
  createGameLoopController: (...args: unknown[]) => {
    matchLoopMock.create(...args);
    return matchLoopMock.controller;
  },
}));

// ── Helpers ────────────────────────────────────────────────────────────

function mockView(status: string): DraftPlayerView {
  return {
    status: status as DraftPlayerView["status"],
    deck_submission_open: status === "Deckbuilding",
    kind: "Premier",
    launch_capability: "None",
    distribution: "PickAndPass",
    commanders_required: 0,
    current_pack_number: 1,
    pick_number: 1,
    pass_direction: "Left",
    current_pack: null,
    // `filter_for_player` derives both fields from the same
    // `session.current_pack`, so a null pack publishes 0 — the engine cannot
    // produce a null pack alongside a positive count. The one test that
    // supplies a real pack overrides this field alongside it.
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

function fifoView(
  status: Extract<DraftPlayerView["status"], "Drafting" | "Review" | "Paused">,
  pausedPhase: "Drafting" | "Review" | null = null,
): DraftPlayerView {
  return {
    ...mockView(status),
    flow: "FifoAsync",
    fifo: {
      state: {
        session_id: "fifo-session",
        revision: 7,
        paused: pausedPhase ? { phase: pausedPhase, reason: "PausedByHost" } : null,
        review_clock: null,
      },
      progress: { completed_steps: 3, round_completed_steps: 1 },
      queue_count: 1,
      head: { pack_id: 12, opening_seat: 0, round: 1, original_size: 14 },
      prompt_id: null,
      requirements: { picks: 1, burns: 0 },
      effects: null,
      clock: null,
    },
  };
}

async function enterPodRole(role: "host" | "guest", persistenceId?: string): Promise<void> {
  if (role === "host") {
    await useMultiplayerDraftStore.getState().hostDraft({
      poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
      kind: "Premier",
      podSize: 8,
      hostDisplayName: "Host",
      tournamentFormat: "Swiss",
      podPolicy: "Competitive",
      persistenceId,
      preferredRoomCode: persistenceId ? "ABCDE" : undefined,
    });
    return;
  }
  await useMultiplayerDraftStore.getState().joinDraft({
    kind: "new",
    roomCode: "ABCDE",
    displayName: "Guest",
  });
}

function deliverRoleView(role: "host" | "guest", view: DraftPlayerView): void {
  if (role === "host") {
    capturedHostEventHandler!({ type: "viewUpdated", view });
    return;
  }
  capturedGuestEventHandler!({ type: "viewUpdated", view });
}

function roleWorkspaceAdapter(role: "host" | "guest") {
  return role === "host" ? mockHostAdapter : mockGuestAdapter;
}

function card(instanceId: string, name = instanceId): DraftPlayerView["pool"][number] {
  return {
    instance_id: instanceId,
    name,
    set_code: "TST",
    collector_number: instanceId,
    rarity: "common",
    colors: [],
    cmc: 1,
    type_line: "Card",
  };
}

function mockAcceptedDecks(role: "host" | "guest", view: DraftPlayerView, count = 1): void {
  const seat = role === "host" ? 0 : 1;
  if (role === "guest") capturedGuestEventHandler!({ type: "reconnected", seatIndex: seat });
  const publish = (revision: number, mainDeck: string[], commanders: string[], companion?: string | null,
    intent?: Parameters<DraftPodHostAdapter["submitDeck"]>[3]) => {
    const selected = intent?.copySelection;
    const sideboard = selected
      ? view.pool.filter((entry) => !selected.includes(entry.instance_id)).map((entry) => entry.instance_id)
      : undefined;
    const acceptedDeckOwner = { seat, revision, mainDeck, commanders, companion: companion ?? null, ...intent,
      ...(sideboard ? { sideboardCopyIds: sideboard } : {}),
    };
    if (role === "host") {
      capturedHostEventHandler!({ type: "deckOwnerAccepted", view, acceptedDeckOwner });
    } else {
      capturedGuestEventHandler!({ type: "viewUpdated", view, acceptedDeckOwner });
    }
  };
  for (let revision = 1; revision <= count; revision++) {
    if (role === "host") {
      mockHostAdapter.submitDeck.mockImplementationOnce(async (mainDeck, commanders, companion, intent) => {
        publish(revision, mainDeck, commanders, companion, intent);
        return view;
      });
    } else {
      mockGuestAdapter.submitDeck.mockImplementationOnce(async (mainDeck, commanders, companion, intent) => {
        publish(revision, mainDeck, commanders, companion, intent);
      });
    }
  }
}

// ── Tests ──────────────────────────────────────────────────────────────

describe("multiplayerDraftStore", () => {
  beforeEach(() => {
    vi.clearAllMocks();
    usePreferencesStore.setState({ artChain: [], artOverrides: {}, defaultSleeve: null });
    mockHostAdapter.updateWorkspace.mockResolvedValue(undefined);
    mockGuestAdapter.updateWorkspace.mockResolvedValue(undefined);
    capturedHostEventHandler = null;
    capturedGuestEventHandler = null;
    guestRecovery.inspect.mockReturnValue({ type: "absent" });
    guestRecovery.loadSession.mockResolvedValue(null);
    hostResume.restored = true;
    useConnectivityStore.setState({ forcedOffline: false, browserOnline: true });
    setArrivingCardBoardPreferences({
      ...createDefaultDraftWorkspacePreferences().sideboard,
      sort: "cmc",
      order: "none",
    });
    useMultiplayerDraftStore.getState().reset();
    useAppNotificationStore.setState({ notification: null, expiresAt: 0 });
    wasmMatchAdapterMock.reset();
    matchLoopMock.create.mockClear();
    matchLoopMock.controller.start.mockClear();
    matchLoopMock.controller.stop.mockClear();
    matchLoopMock.controller.dispose.mockClear();
  });

  afterEach(async () => {
    await useMultiplayerDraftStore.getState().leave();
  });

  describe("initial state", () => {
    it("starts with idle phase and null role", () => {
      const state = useMultiplayerDraftStore.getState();
      expect(state.phase).toBe("idle");
      expect(state.role).toBeNull();
      expect(state.roomCode).toBeNull();
      expect(state.view).toBeNull();
      expect(state.seats).toEqual([]);
    });

    it("recognizes only role-owned live pod phases", () => {
      expect(isMultiplayerDraftPodLive({ role: "guest", phase: "connecting" })).toBe(true);
      expect(isMultiplayerDraftPodLive({ role: "host", phase: "roundComplete" })).toBe(true);
      expect(isMultiplayerDraftPodLive({ role: null, phase: "lobby" })).toBe(false);
      expect(isMultiplayerDraftPodLive({ role: "guest", phase: "complete" })).toBe(false);
    });
  });

  describe("P2P host controls", () => {
    it("routes a P2P host's controls to its host adapter", async () => {
      await enterPodRole("host");
      // Reach: a P2P host is installed.
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", transport: "p2p" });
      const store = useMultiplayerDraftStore.getState();
      store.replaceSeatWithBot(2);
      store.advanceRound();
      store.overrideMatchResult("m1", 3);
      store.requestPause();
      store.requestResume();
      store.kickPlayer(4);
      expect(mockHostAdapter.replaceSeatWithBot).toHaveBeenCalledWith(2);
      expect(mockHostAdapter.advanceRound).toHaveBeenCalledOnce();
      expect(mockHostAdapter.overrideMatchResult).toHaveBeenCalledWith("m1", 3);
      expect(mockHostAdapter.requestPause).toHaveBeenCalledOnce();
      expect(mockHostAdapter.requestResume).toHaveBeenCalledOnce();
      expect(mockHostAdapter.kickPlayer).toHaveBeenCalledWith(4, undefined);
    });

    // A P2P cube pod is created at Start, so the engine's refusal of a cube
    // (here, more custom addable cards than any guest admits -- thrown by the
    // draft WASM as a plain string) is the lobby's error, with its count and
    // limit, and the Start press settles instead of rejecting unhandled.
    it.each([
      ["a WASM string", (message: string) => message],
      ["an Error", (message: string) => new Error(message)],
    ])("keeps a refused start (%s) as the lobby's error", async (_label, thrown) => {
      const message = "Failed to resolve addable cards: too many custom addable cards: 1001 (at most 1000)";
      await enterPodRole("host");
      mockHostAdapter.startDraft.mockRejectedValueOnce(thrown(message));
      await expect(useMultiplayerDraftStore.getState().startDraft()).resolves.toBeUndefined();
      expect(mockHostAdapter.startDraft).toHaveBeenCalledOnce();
      expect(useMultiplayerDraftStore.getState().error).toBe(message);
    });
  });

  describe("FIFO Review presentation", () => {
    it("maps the complete legacy and FIFO presentation table without manufacturing metadata", () => {
      expect(draftViewPresentation(mockView("Drafting"))).toEqual({ podPhase: "drafting", isReadOnly: false });
      expect(draftViewPresentation(fifoView("Drafting"))).toEqual({ podPhase: "drafting", isReadOnly: false });
      expect(draftViewPresentation(mockView("Review"))).toEqual({ podPhase: "review", isReadOnly: true });
      expect(draftViewPresentation(fifoView("Paused", "Review"))).toEqual({ podPhase: "review", isReadOnly: true });
      expect(draftViewPresentation(fifoView("Paused", "Drafting"))).toEqual({ podPhase: "drafting", isReadOnly: true });
      expect(draftViewPresentation(mockView("Paused"))).toEqual({ podPhase: "drafting", isReadOnly: true });

      const malformed = { ...mockView("Drafting"), flow: "FifoAsync" } as unknown as DraftPlayerView;
      expect(draftViewPresentation(malformed)).toEqual({ podPhase: "drafting", isReadOnly: true });
    });

    it("pairs the FIFO flow with its FIFO data at compile time and reads a mismatch as read-only", () => {
      const legacy = mockView("Drafting");
      const fifo = fifoView("Drafting").fifo!;
      // The two directives surface only under `tsc`: a view naming the FIFO
      // flow without its data, or carrying the data without the flow, is not a
      // DraftPlayerView. The wire validator still reads every received view.
      // @ts-expect-error a FIFO-flow view carries its FIFO data
      const flowOnly: DraftPlayerView = { ...legacy, flow: "FifoAsync" };
      // @ts-expect-error FIFO data arrives only with the FIFO flow
      const dataOnly: DraftPlayerView = { ...legacy, fifo };

      expect(draftViewPresentation(flowOnly)).toEqual({ podPhase: "drafting", isReadOnly: true });
      expect(draftViewPresentation(dataOnly)).toEqual({ podPhase: "drafting", isReadOnly: true });
    });

    it("accepts the FIFO effect options the core publishes and refuses a per-card effect list", () => {
      const drafting = fifoView("Drafting");
      // Positive reach guard: the core publishes absent effect options as
      // `null`, and that complete FIFO Drafting view is actionable.
      expect(drafting.fifo?.effects).toBeNull();
      expect(draftViewPresentation(drafting)).toEqual({ podPhase: "drafting", isReadOnly: false });

      const fifo = drafting.fifo!;
      const withOptions: DraftPlayerView = {
        ...drafting,
        flow: "FifoAsync",
        fifo: {
          ...fifo,
          effects: {
            card_instance_ids: ["effect-a", "effect-b"],
            requirements: [{ picks: 2, burns: 0 }, { picks: 3, burns: 0 }],
          },
        },
      };
      expect(draftViewPresentation(withOptions)).toEqual({ podPhase: "drafting", isReadOnly: false });

      for (const effects of [[], [{ card_instance_id: "effect-a", requirements: { picks: 2, burns: 0 } }]]) {
        const perCard = { ...drafting, fifo: { ...fifo, effects } } as unknown as DraftPlayerView;
        expect(draftViewPresentation(perCard)).toEqual({ podPhase: "drafting", isReadOnly: true });
      }
    });

    for (const role of ["host", "guest"] as const) {
      it(`${role} installs direct Review visibly but suppresses automatic and later workspace publication`, async () => {
        if (role === "host") localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
        let guestLocator: string | null = null;
        if (role === "guest") {
          localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
          guestLocator = JSON.stringify({
            roomCode: "ABCDE", displayName: "Guest", hostPeerId: "phase2-ABCDE", timestamp: Date.now(),
          });
          localStorage.setItem(ACTIVE_DRAFT_GUEST_KEY, guestLocator);
        }
        await enterPodRole(role, role === "host" ? "review-pod" : undefined);
        const adapter = roleWorkspaceAdapter(role);
        adapter.updateWorkspace.mockClear();

        const view = { ...mockView("Review"), pool: [card("review-card")] };
        deliverRoleView(role, view);

        const state = useMultiplayerDraftStore.getState();
        // Positive reach guard: the read-only Review event still reconciles a
        // visible workspace before the mutation refusals below are measured.
        expect(state.phase).toBe("review");
        expect(state.view).toBe(view);
        expect(state.workspaceState).not.toBeNull();
        expect(adapter.updateWorkspace).not.toHaveBeenCalled();

        state.selectCard("review-card");
        await state.submitPick("review-card");
        await state.autoPickCard();
        state.setWorkspaceState({ ...state.workspaceState!, placements: {} });
        state.setWorkspacePlacement("review-card", { zone: "sideboard", row: 0, column: 0, order: 0 });
        state.addBasicLand("Plains");
        state.removeBasicLand("Plains");
        await state.retryWorkspaceSync();

        expect(adapter.updateWorkspace).not.toHaveBeenCalled();
        if (role === "host") {
          expect(JSON.parse(localStorage.getItem(ACTIVE_DRAFT_POD_KEY) ?? "{}")).toMatchObject({ phase: "review" });
          localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
        } else {
          expect(localStorage.getItem(ACTIVE_DRAFT_GUEST_KEY)).toBe(guestLocator);
          expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBeNull();
          localStorage.removeItem(ACTIVE_DRAFT_GUEST_KEY);
        }
      });

      it(`${role} projects paused-effective Review as the same visible locked workspace`, async () => {
        await enterPodRole(role);
        const adapter = roleWorkspaceAdapter(role);
        adapter.updateWorkspace.mockClear();

        const view = { ...fifoView("Paused", "Review"), pool: [card("paused-review-card")] };
        deliverRoleView(role, view);

        const state = useMultiplayerDraftStore.getState();
        expect(state.phase).toBe("review");
        expect(state.workspaceState).not.toBeNull();
        await state.submitPick("paused-review-card");
        await state.retryWorkspaceSync();
        expect(adapter.updateWorkspace).not.toHaveBeenCalled();
      });

      it(`${role} preserves automatic and permitted manual publication for FIFO Drafting`, async () => {
        await enterPodRole(role);
        const adapter = roleWorkspaceAdapter(role);
        adapter.updateWorkspace.mockClear();
        const existing = card("existing");
        const picked = card("picked");
        const drafting = {
          ...fifoView("Drafting"),
          pool: [existing],
          current_pack: [picked],
          required_pick_count: 1,
        };
        deliverRoleView(role, drafting);

        expect(useMultiplayerDraftStore.getState().phase).toBe("drafting");
        expect(adapter.updateWorkspace).toHaveBeenCalledTimes(1);

        const acknowledged = {
          ...fifoView("Drafting"),
          pool: [existing, picked],
          current_pack: null,
          required_pick_count: 0,
        };
        if (role === "host") {
          mockHostAdapter.submitPick.mockResolvedValueOnce(acknowledged);
          await expect(useMultiplayerDraftStore.getState().submitPick("picked")).resolves.toEqual({ status: "acknowledged" });
          expect(mockHostAdapter.submitPick).toHaveBeenCalledWith(["picked"]);
        } else {
          const outcome = useMultiplayerDraftStore.getState().submitPick("picked");
          await vi.waitFor(() => expect(mockGuestAdapter.submitPick).toHaveBeenCalledWith(["picked"]));
          capturedGuestEventHandler!({ type: "pickAcknowledged", view: acknowledged });
          await expect(outcome).resolves.toEqual({ status: "acknowledged" });
        }
        expect(adapter.updateWorkspace).toHaveBeenCalledTimes(2);
      });
    }
  });

  describe("resumeHostedDraft", () => {
    it("lists exactly the outcomes a hosted recovery returns", () => {
      const outcomes: HostedDraftRecoveryOutcome[] = [
        "resumed",
        "incompatible",
        "unreadable",
        "initializationFailure",
        "aborted",
        "offline",
        "superseded",
      ];
      // The two directives surface only under `tsc`: the pod store reads and
      // classifies the saved pod itself, so a hosted recovery never answers
      // with either.
      // @ts-expect-error a hosted recovery never reports a read failure
      const readFailure: HostedDraftRecoveryOutcome = "readFailure";
      // @ts-expect-error a hosted recovery never reports an invalid saved pod
      const invalid: HostedDraftRecoveryOutcome = "invalid";

      expect(new Set(outcomes).size).toBe(7);
      expect([readFailure, invalid]).toEqual(["readFailure", "invalid"]);
    });
  });

  describe("hostDraft", () => {
    it("takes a new host's configuration only", () => {
      type HostDraftConfig = Parameters<ReturnType<typeof useMultiplayerDraftStore.getState>["hostDraft"]>[0];
      const newHost: HostDraftConfig = {
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      };
      // The directive surfaces only under `tsc`; the value is a complete
      // recovery input, so only the new-host fence rejects it.
      const recovering: HostDraftConfig = {
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        // @ts-expect-error a recovery goes through resumeHostedDraft
        recovery: { session: {} as PersistedDraftHostSession },
      };

      expect(newHost.recovery).toBeUndefined();
      expect(recovering.recovery).toBeDefined();
    });

    it("does not replace the active adapter when effective offline already blocks hosting", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier", podSize: 8, hostDisplayName: "Host", tournamentFormat: "Swiss", podPolicy: "Competitive",
      });
      useConnectivityStore.setState({ forcedOffline: true });

      await expect(useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier", podSize: 8, hostDisplayName: "Other", tournamentFormat: "Swiss", podPolicy: "Competitive",
      })).resolves.toMatchObject({ status: "failed" });

      expect(vi.mocked(DraftPodHostAdapter)).toHaveBeenCalledTimes(1);
      expect(mockHostAdapter.dispose).not.toHaveBeenCalled();
      expect(useMultiplayerDraftStore.getState().error).toBe("offline.startUnavailable");
    });
    it("hands a completed host session off before joining and gates its late events", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      const staleHostEvent = capturedHostEventHandler!;

      await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "ABCDE", displayName: "Guest" });
      staleHostEvent({ type: "roomCreated", roomCode: "STALE" });

      expect(mockHostAdapter.dispose).toHaveBeenCalledWith({ preserveSession: true });
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "guest", roomCode: null });
    });

    it("waits for a cancelled recovery's same-ID host cleanup before starting its replacement", async () => {
      const config = {
        poolInput: { type: "Set" as const, data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier" as const,
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss" as const,
        podPolicy: "Competitive" as const,
        persistenceId: "shared-recovery",
      };
      await expect(useMultiplayerDraftStore.getState().hostDraft(config)).resolves.toEqual({ status: "opened" });

      let releaseCleanup!: () => void;
      mockHostAdapter.dispose.mockImplementationOnce(() => new Promise<void>((resolve) => {
        releaseCleanup = resolve;
      }));
      const replacement = useMultiplayerDraftStore.getState().hostDraft(config);
      await Promise.resolve();

      expect(vi.mocked(DraftPodHostAdapter)).toHaveBeenCalledTimes(1);
      releaseCleanup();

      await expect(replacement).resolves.toEqual({ status: "opened" });
      expect(vi.mocked(DraftPodHostAdapter)).toHaveBeenCalledTimes(2);
    });

    it("does not construct a same-session replacement after its held owner claim becomes offline", async () => {
      const config = {
        poolInput: { type: "Set" as const, data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier" as const,
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss" as const,
        podPolicy: "Competitive" as const,
        persistenceId: "shared-recovery",
      };
      const route = new AbortController();
      await expect(useMultiplayerDraftStore.getState().hostDraft({ ...config, signal: route.signal })).resolves.toEqual({ status: "opened" });

      let releaseCleanup!: () => void;
      mockHostAdapter.dispose.mockImplementationOnce(() => new Promise<void>((resolve) => {
        releaseCleanup = resolve;
      }));
      route.abort();
      await vi.waitFor(() => expect(mockHostAdapter.dispose).toHaveBeenCalledOnce());

      const replacement = useMultiplayerDraftStore.getState().hostDraft(config);
      await Promise.resolve();
      expect(vi.mocked(DraftPodHostAdapter)).toHaveBeenCalledTimes(1);

      useConnectivityStore.setState({ forcedOffline: true });
      releaseCleanup();

      await expect(replacement).resolves.toMatchObject({ status: "failed" });
      expect(vi.mocked(DraftPodHostAdapter)).toHaveBeenCalledTimes(1);
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        role: null,
        phase: "idle",
        error: "offline.startUnavailable",
      });
    });

    it("resets the detached lifecycle when its authorized replacement teardown settles offline", async () => {
      const config = {
        poolInput: { type: "Set" as const, data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier" as const,
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss" as const,
        podPolicy: "Competitive" as const,
      };
      await expect(useMultiplayerDraftStore.getState().hostDraft(config)).resolves.toEqual({ status: "opened" });

      let releaseTeardown!: () => void;
      mockHostAdapter.dispose.mockImplementationOnce(() => new Promise<void>((resolve) => {
        releaseTeardown = resolve;
      }));
      const replacement = useMultiplayerDraftStore.getState().hostDraft(config);
      await Promise.resolve();
      useConnectivityStore.setState({ forcedOffline: true });
      releaseTeardown();

      await expect(replacement).resolves.toMatchObject({ status: "failed" });
      expect(vi.mocked(DraftPodHostAdapter)).toHaveBeenCalledTimes(1);
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        role: null,
        phase: "idle",
        error: "offline.startUnavailable",
      });
    });

    it("disposes a superseded in-flight host after its late initialization resolves", async () => {
      let resolveHost!: () => void;
      mockHostAdapter.initialize.mockImplementationOnce(async (config, installation) => {
        await new Promise<void>((resolve) => {
          resolveHost = resolve;
        });
        await runMockHostInstallation(config, installation);
      });

      const first = useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "ABCDE", displayName: "Guest" });
      resolveHost();
      await first;

      expect(mockHostAdapter.dispose).toHaveBeenCalledWith({ preserveSession: true });
      expect(useMultiplayerDraftStore.getState().role).toBe("guest");
    });

    it("keeps a host initialization that began online when connectivity changes before success", async () => {
      let resolveHost!: () => void;
      mockHostAdapter.initialize.mockImplementationOnce(async (config, installation) => {
        await new Promise<void>((resolve) => {
          resolveHost = resolve;
        });
        await runMockHostInstallation(config, installation);
      });

      const hosting = useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier", podSize: 8, hostDisplayName: "Host", tournamentFormat: "Swiss", podPolicy: "Competitive",
      });
      await vi.waitFor(() => expect(mockHostAdapter.initialize).toHaveBeenCalledOnce());
      useConnectivityStore.setState({ browserOnline: false });
      resolveHost();

      await expect(hosting).resolves.toEqual({ status: "opened" });
      expect(mockHostAdapter.dispose).not.toHaveBeenCalled();
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "host", phase: "connecting" });
    });

    it("releases an in-flight host when its owning route aborts", async () => {
      let resolveHost!: () => void;
      mockHostAdapter.initialize.mockImplementationOnce(async (config, installation) => {
        await new Promise<void>((resolve) => {
          resolveHost = resolve;
        });
        await runMockHostInstallation(config, installation);
      });
      const controller = new AbortController();
      const hosting = useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        signal: controller.signal,
      });

      await Promise.resolve();
      controller.abort();
      resolveHost();

      await expect(hosting).resolves.toEqual({ status: "superseded" });
      expect(mockHostAdapter.dispose).toHaveBeenCalledWith({ preserveSession: true });
      expect(useMultiplayerDraftStore.getState().role).not.toBe("host");
    });

    it("cleans a current failed host after connectivity drops and reports the offline sentinel", async () => {
      mockHostAdapter.initialize.mockImplementationOnce(async () => {
        useConnectivityStore.setState({ forcedOffline: true });
        throw new Error("host unavailable");
      });

      await expect(useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier", podSize: 8, hostDisplayName: "Host", tournamentFormat: "Swiss", podPolicy: "Competitive",
      })).resolves.toMatchObject({ status: "failed" });

      expect(mockHostAdapter.dispose).toHaveBeenCalledWith({ preserveSession: true });
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        role: null,
        phase: "idle",
        error: "offline.startUnavailable",
      });
    });

    it("releases an initialized host when its owning route later aborts", async () => {
      const controller = new AbortController();
      await expect(useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
        signal: controller.signal,
      })).resolves.toEqual({ status: "opened" });

      controller.abort();
      await Promise.resolve();

      expect(mockHostAdapter.dispose).toHaveBeenCalledWith({ preserveSession: true });
      expect(useMultiplayerDraftStore.getState().role).not.toBe("host");
    });

    it("sets role to host and phase to connecting", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });

      const state = useMultiplayerDraftStore.getState();
      expect(state.role).toBe("host");
      expect(state.seatIndex).toBe(0);
    });

    it("updates roomCode on roomCreated event", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });

      // Simulate roomCreated event
      capturedHostEventHandler!({ type: "roomCreated", roomCode: "XYZAB" });
      expect(useMultiplayerDraftStore.getState().roomCode).toBe("XYZAB");
    });

    it("updates view on draftStarted event", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });

      const view = mockView("Drafting");
      capturedHostEventHandler!({ type: "draftStarted", view });

      const state = useMultiplayerDraftStore.getState();
      expect(state.view).toBe(view);
      expect(state.phase).toBe("drafting");
      expect(state.workspaceState).not.toBeNull();
    });

    it("saves the pick count of a draftStarted view to the saved pod record", async () => {
      localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
      await enterPodRole("host", "progress-pod");
      expect(JSON.parse(localStorage.getItem(ACTIVE_DRAFT_POD_KEY) ?? "{}")).toMatchObject({ phase: "lobby", pickCount: 0 });
      expect(useMultiplayerDraftStore.getState().pickInteractionLocked).toBe(false);

      capturedHostEventHandler!({ type: "draftStarted", view: { ...mockView("Drafting"), pool: [card("first")] } });

      expect(JSON.parse(localStorage.getItem(ACTIVE_DRAFT_POD_KEY) ?? "{}")).toMatchObject({ phase: "drafting", pickCount: 1 });
      localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
    });

    it("saves the pick count of the view the host's own pick broadcasts", async () => {
      localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
      await enterPodRole("host", "progress-pod");
      deliverRoleView("host", { ...mockView("Drafting"), pool: [card("first")] });
      const before = useMultiplayerDraftStore.getState().view;
      expect(JSON.parse(localStorage.getItem(ACTIVE_DRAFT_POD_KEY) ?? "{}")).toMatchObject({ phase: "drafting", pickCount: 1 });
      const broadcast = { ...mockView("Drafting"), pool: [card("first"), card("second")] };
      const atBroadcast: Array<{ locked: boolean; view: DraftPlayerView | null }> = [];
      mockHostAdapter.submitPick.mockImplementationOnce(async () => {
        capturedHostEventHandler!({ type: "viewUpdated", view: broadcast });
        const state = useMultiplayerDraftStore.getState();
        atBroadcast.push({ locked: state.pickInteractionLocked, view: state.view });
        return broadcast;
      });

      await expect(useMultiplayerDraftStore.getState().submitPick("second"))
        .resolves.toEqual({ status: "acknowledged" });

      expect(atBroadcast).toHaveLength(1);
      expect(atBroadcast[0]?.locked).toBe(true);
      expect(atBroadcast[0]?.view).toBe(before);
      expect(JSON.parse(localStorage.getItem(ACTIVE_DRAFT_POD_KEY) ?? "{}")).toMatchObject({ phase: "drafting", pickCount: 2 });
      localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
    });

    it("leaves the saved pod record alone when the host's own pick broadcasts a view with no pod phase", async () => {
      localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
      await enterPodRole("host", "progress-pod");
      deliverRoleView("host", { ...mockView("Drafting"), pool: [card("first")] });
      const before = useMultiplayerDraftStore.getState().view;
      const saved = localStorage.getItem(ACTIVE_DRAFT_POD_KEY);
      expect(JSON.parse(saved ?? "{}")).toMatchObject({ phase: "drafting", pickCount: 1 });
      const broadcast = { ...mockView("Abandoned"), pool: [card("first"), card("second")] };
      const atBroadcast: Array<{ locked: boolean; view: DraftPlayerView | null }> = [];
      mockHostAdapter.submitPick.mockImplementationOnce(async () => {
        capturedHostEventHandler!({ type: "viewUpdated", view: broadcast });
        const state = useMultiplayerDraftStore.getState();
        atBroadcast.push({ locked: state.pickInteractionLocked, view: state.view });
        return broadcast;
      });

      await expect(useMultiplayerDraftStore.getState().submitPick("second"))
        .resolves.toEqual({ status: "acknowledged" });

      expect(atBroadcast).toHaveLength(1);
      expect(atBroadcast[0]?.locked).toBe(true);
      expect(atBroadcast[0]?.view).toBe(before);
      expect(localStorage.getItem(ACTIVE_DRAFT_POD_KEY)).toBe(saved);
      localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
    });

    it("tracks lobby state from lobbyUpdate events", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });

      capturedHostEventHandler!({
        type: "lobbyUpdate",
        seats: [{ seat_index: 0, display_name: "Host", is_bot: false, connected: true, has_submitted_deck: false }],
        joined: 3,
        total: 8,
      });

      const state = useMultiplayerDraftStore.getState();
      expect(state.joined).toBe(3);
      expect(state.total).toBe(8);
      expect(state.seats).toHaveLength(1);
    });

    /**
     * A BROADCAST MUST NOT BLANK THE CLOCK.
     *
     * `draft-core` publishes `timer_remaining_ms: None` on every view it builds
     * — on the P2P path the countdown is a host-side JS timer delivered by
     * `timerTick`. `startPickTimer` re-arms on each applied decision and is
     * immediately followed by `broadcastViews()`, so coalescing the absent field
     * to `null` here unmounted and remounted `PickTimer` once per turn, shifting
     * the pile rows under the deciding player for exactly the window `timerTick`
     * exists to cover.
     *
     * REVERT-FAILING: restore `timerRemainingMs: view.timer_remaining_ms ?? null`
     * in `installEventView` and leg (i) reds.
     */
    it("leaves the pick clock alone when a broadcast view carries no timer", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });

      // The host-side tick is the only thing that sets this on the P2P path.
      capturedHostEventHandler!({ type: "timerTick", remainingMs: 55_000 });
      expect(useMultiplayerDraftStore.getState().timerRemainingMs).toBe(55_000);

      // (i) A view with NO timer field must leave the running clock standing.
      const view = mockView("Drafting");
      expect(view.timer_remaining_ms ?? null).toBeNull();
      capturedHostEventHandler!({ type: "viewUpdated", view });
      expect(useMultiplayerDraftStore.getState().timerRemainingMs).toBe(55_000);

      // (ii) Paired positive: a view that DOES carry a number still wins, so
      // leg (i) is about the absent field and not about ignoring views.
      capturedHostEventHandler!({
        type: "viewUpdated",
        view: { ...mockView("Drafting"), timer_remaining_ms: 12_000 },
      });
      expect(useMultiplayerDraftStore.getState().timerRemainingMs).toBe(12_000);
    });

    it("projects restored MatchInProgress views into match phase", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });

      const view = mockView("MatchInProgress");
      capturedHostEventHandler!({ type: "viewUpdated", view });

      const state = useMultiplayerDraftStore.getState();
      expect(state.phase).toBe("matchInProgress");
      expect(state.view).toBe(view);
    });

    it("installs_restored_workspace_with_the_following_view_atomically", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      const view = { ...mockView("Drafting"), pool: [card("copy-a", "Shared")] };
      capturedHostEventHandler!({
        type: "workspaceRestored",
        workspaceState: {
          schemaVersion: 1,
          placements: { "copy-a": { zone: "sideboard", row: 0, column: 2, order: 0 } },
          virtualBasics: [],
        },
      });
      expect(useMultiplayerDraftStore.getState().view).toBeNull();

      capturedHostEventHandler!({ type: "viewUpdated", view });

      expect(useMultiplayerDraftStore.getState().workspaceState?.placements["copy-a"]?.zone).toBe("sideboard");
      expect(useMultiplayerDraftStore.getState().view).toBe(view);
      expect(mockHostAdapter.updateWorkspace).not.toHaveBeenCalled();
    });

    it("publishes_one_canonical_snapshot_after_a_null_restore", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { set_pool_json: "{}" } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      capturedHostEventHandler!({ type: "workspaceRestored", workspaceState: null });
      capturedHostEventHandler!({ type: "viewUpdated", view: { ...mockView("Drafting"), pool: [card("new")] } });

      expect(mockHostAdapter.updateWorkspace).toHaveBeenCalledTimes(1);
      expect(mockHostAdapter.updateWorkspace).toHaveBeenCalledWith(expect.objectContaining({
        placements: { new: expect.objectContaining({ zone: "sideboard" }) },
      }));
    });

    it("handles host-seat Bo3 prompt messages", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Traditional",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });

      capturedHostEventHandler!({
        type: "bo3ChoosePlayDraw",
        matchId: "match-1",
        gameNumber: 2,
        score: { p0_wins: 0, p1_wins: 1, draws: 0 },
        timerMs: 10_000,
      });

      let state = useMultiplayerDraftStore.getState();
      expect(state.playDrawPrompt).toEqual({
        matchId: "match-1",
        gameNumber: 2,
        score: { p0_wins: 0, p1_wins: 1, draws: 0 },
        timerMs: 10_000,
      });
      expect(state.timerRemainingMs).toBe(10_000);

      capturedHostEventHandler!({
        type: "bo3GameStart",
        matchId: "match-1",
        gameNumber: 2,
        firstPlayerSeat: 0,
      });

      state = useMultiplayerDraftStore.getState();
      expect(state.phase).toBe("matchInProgress");
      expect(state.playDrawPrompt).toBeNull();
      expect(state.sideboardSubmitted).toBe(false);
    });

    it("reports active bot match results back to the pod host", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });

      useMultiplayerDraftStore.setState({
        matchPairing: {
          type: "Bot",
          matchId: "match-1",
          round: 1,
          localSeat: 0,
          botSeat: 4,
          botName: "Chandra",
          deckPayload: {
            player: { main_deck: [], sideboard: [], commander: [] },
            opponent: { main_deck: [], sideboard: [], commander: [] },
            ai_decks: [],
          },
          matchConfig: { match_type: "Bo1" },
          binding: {
            podId: "draft-1", matchId: "match-1", round: 1,
            sessionKey: "session-1", lease: "lease-1", nonce: "nonce-1",
            revision: 0, matchAuthoritySeat: 0,
          },
        },
      });

      await useMultiplayerDraftStore.getState().reportActiveMatchGameResult(1);

      expect(mockHostAdapter.submitMatchSettlement).toHaveBeenCalledWith(expect.objectContaining({
        winnerSeat: 4,
      }));
    });

    it("reports active match concessions as opponent wins", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });

      useMultiplayerDraftStore.setState({
        matchPairing: {
          type: "Bot",
          matchId: "match-2",
          round: 1,
          localSeat: 0,
          botSeat: 5,
          botName: "Jace",
          deckPayload: {
            player: { main_deck: [], sideboard: [], commander: [] },
            opponent: { main_deck: [], sideboard: [], commander: [] },
            ai_decks: [],
          },
          matchConfig: { match_type: "Bo1" },
          binding: {
            podId: "draft-1", matchId: "match-2", round: 1,
            sessionKey: "session-2", lease: "lease-2", nonce: "nonce-2",
            revision: 0, matchAuthoritySeat: 0,
          },
        },
      });

      await useMultiplayerDraftStore.getState().reportActiveMatchConcession();

      expect(mockHostAdapter.submitMatchSettlement).toHaveBeenCalledWith(expect.objectContaining({
        winnerSeat: 5,
      }));
    });
  });

  describe("the draft owner install", () => {
    /** The module slots that named the installed draft owner before it was one union-typed slot. */
    const retiredOwnerSlots = [
      "activeHostAdapter",
      "activeGuestAdapter",
      "activeHostAbort",
      "activeGuestAbort",
      "activeHostEventUnsub",
      "activeGuestEventUnsub",
      "activeHostPersistenceId",
      "activeHostRouteAbortListener",
      "activeGuestRouteAbortListener",
    ];
    /** Type names whose module-level `let` would hold a draft owner. */
    const ownerTypeNames = /\b(DraftPodHostAdapter|DraftPodGuestAdapter|ServerDraftAdapter|InstalledDraftOwner)\b/;

    it("installs every draft owner through one step", () => {
      const sourcePath = resolve(dirname(fileURLToPath(import.meta.url)), "../multiplayerDraftStore.ts");
      const text = readFileSync(sourcePath, "utf8");
      const source = ts.createSourceFile(sourcePath, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);

      // Module-level declarations, with the text of the type each holds: its
      // annotation, or the type arguments of the `new` that creates it.
      const moduleBindings: { name: string; kind: "let" | "const"; typeText: string }[] = [];
      for (const statement of source.statements) {
        if (!ts.isVariableStatement(statement)) continue;
        const flags = statement.declarationList.flags;
        const kind = flags & ts.NodeFlags.Const ? "const" : flags & ts.NodeFlags.Let ? "let" : null;
        if (!kind) continue;
        for (const declaration of statement.declarationList.declarations) {
          if (!ts.isIdentifier(declaration.name)) continue;
          const init = declaration.initializer;
          const typeText = declaration.type?.getText(source)
            ?? (init && ts.isNewExpression(init) ? (init.typeArguments ?? []).map((arg) => arg.getText(source)).join(", ") : "");
          moduleBindings.push({ name: declaration.name.text, kind, typeText });
        }
      }

      const assignments: { value: "null" | "owner"; owner: string }[] = [];
      const installCalls: string[] = [];
      const hostConstructions: string[] = [];
      const hostInitCalls: { owner: string; argCount: number }[] = [];
      const roles: string[] = [];
      let installDeclared = false;
      // `owner` is the enclosing function declaration or store action.
      const visit = (node: ts.Node, owner: string): void => {
        let next = owner;
        if (ts.isFunctionDeclaration(node) && node.name) {
          next = node.name.text;
          if (next === "installDraftOwner") installDeclared = true;
        }
        if (ts.isPropertyAssignment(node) && ts.isIdentifier(node.name)
          && (ts.isArrowFunction(node.initializer) || ts.isFunctionExpression(node.initializer))) {
          next = node.name.text;
        }
        if (ts.isBinaryExpression(node)
          && node.operatorToken.kind === ts.SyntaxKind.EqualsToken
          && ts.isIdentifier(node.left)
          && node.left.text === "installedDraftOwner") {
          assignments.push({ value: node.right.kind === ts.SyntaxKind.NullKeyword ? "null" : "owner", owner: next });
        }
        if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === "installDraftOwner") {
          installCalls.push(next);
        }
        if (ts.isNewExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === "DraftPodHostAdapter") {
          hostConstructions.push(next);
        }
        if (
          ts.isCallExpression(node)
          && ts.isPropertyAccessExpression(node.expression)
          && node.expression.name.text === "initialize"
          && (next === "installP2PHostThroughTransaction" || next === "hostDraft" || next === "resumeHostedDraft")
        ) {
          hostInitCalls.push({ owner: next, argCount: node.arguments.length });
        }
        if (ts.isTypeAliasDeclaration(node) && node.name.text === "InstalledDraftOwner" && ts.isUnionTypeNode(node.type)) {
          for (const member of node.type.types) {
            if (!ts.isTypeLiteralNode(member)) continue;
            for (const property of member.members) {
              if (ts.isPropertySignature(property) && property.name.getText(source) === "role"
                && property.type && ts.isLiteralTypeNode(property.type) && ts.isStringLiteral(property.type.literal)) {
                roles.push(property.type.literal.text);
              }
            }
          }
        }
        ts.forEachChild(node, (child) => visit(child, next));
      };
      visit(source, "");

      // Reach: the census found the install step, assignments to the owner
      // slot, the module-level registries that hold adapters (excluded by being
      // `const`), and a module-level `let` whose type names another adapter.
      expect(installDeclared).toBe(true);
      expect(assignments.length).toBeGreaterThan(0);
      expect(moduleBindings.filter(({ kind, typeText }) => kind === "const" && ownerTypeNames.test(typeText))
        .map(({ name }) => name).sort()).toEqual(["disposedGuestAdapters", "disposedNativeAdapters", "hostAdapterTeardowns", "leftHostAdapters"]);
      const commanderLaunch = moduleBindings.find(({ name }) => name === "commanderLaunchInFlight");
      expect(commanderLaunch).toMatchObject({ kind: "let" });
      expect(commanderLaunch?.typeText).toContain("P2PHostAdapter");

      // One union-typed slot names the installed owner.
      expect(moduleBindings.filter(({ kind, typeText }) => kind === "let" && ownerTypeNames.test(typeText))
        .map(({ name }) => name)).toEqual(["installedDraftOwner"]);
      expect([...new Set(roles)].sort()).toEqual(["guest", "host", "native"]);
      // Only the install step makes it non-null; only the detach step nulls it.
      expect(assignments.filter(({ value }) => value === "owner").map(({ owner }) => owner))
        .toEqual(expect.arrayContaining(["installDraftOwner"]));
      expect(assignments.filter(({ value, owner }) => value === "owner" && owner !== "installDraftOwner")).toEqual([]);
      expect(assignments.filter(({ value, owner }) => value === "null" && owner !== "detachInstalledDraftOwner")).toEqual([]);
      expect(assignments.some(({ value }) => value === "null")).toBe(true);
      expect([...installCalls].sort()).toEqual([
        "installP2PHostThroughTransaction",
        "joinDraft",
        "openNativeOwner",
        "resumeNativeDraft",
      ]);
      expect(hostConstructions).toEqual(["installP2PHostThroughTransaction"]);
      expect(hostInitCalls).toEqual([{ owner: "installP2PHostThroughTransaction", argCount: 2 }]);
      // Hostile: none of the retired slots survives under its old name.
      for (const slot of retiredOwnerSlots) expect(text).not.toMatch(new RegExp(`\\b${slot}\\b`));
    });
  });

  describe("joinDraft", () => {
    it("does not construct a guest adapter while effective offline", async () => {
      useConnectivityStore.setState({ browserOnline: false });

      await expect(useMultiplayerDraftStore.getState().joinDraft({
        kind: "new", roomCode: "ABCDE", displayName: "Alice",
      })).resolves.toMatchObject({ status: "failed" });

      expect(capturedGuestEventHandler).toBeNull();
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        role: null,
        phase: "idle",
        error: "offline.startUnavailable",
      });
    });

    it("resets the detached lifecycle when joining becomes offline during authorized teardown", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier", podSize: 8, hostDisplayName: "Host", tournamentFormat: "Swiss", podPolicy: "Competitive",
      });
      let releaseTeardown!: () => void;
      mockHostAdapter.dispose.mockImplementationOnce(() => new Promise<void>((resolve) => {
        releaseTeardown = resolve;
      }));

      const joining = useMultiplayerDraftStore.getState().joinDraft({
        kind: "new", roomCode: "ABCDE", displayName: "Alice",
      });
      await Promise.resolve();
      useConnectivityStore.setState({ browserOnline: false });
      releaseTeardown();

      await expect(joining).resolves.toMatchObject({ status: "failed" });
      expect(vi.mocked(DraftPodGuestAdapter)).not.toHaveBeenCalled();
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        role: null,
        phase: "idle",
        error: "offline.startUnavailable",
      });
    });

    it("sets role to guest and phase to connecting", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new",
        roomCode: "ABCDE",
        displayName: "Alice",
      });

      const state = useMultiplayerDraftStore.getState();
      expect(state.role).toBe("guest");
    });

    it("releases an in-flight guest recovery when its route aborts", async () => {
      let resolveGuest!: () => void;
      mockGuestAdapter.initialize.mockImplementationOnce(() => new Promise<void>((resolve) => {
        resolveGuest = resolve;
      }));
      const controller = new AbortController();
      const joining = useMultiplayerDraftStore.getState().joinDraft({
        kind: "reconnect",
        roomCode: "ABCDE",
        displayName: "Alice",
        hostPeerId: "phase2-ABCDE",
        draftToken: "opaque-token",
        signal: controller.signal,
      });

      await Promise.resolve();
      controller.abort();
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle" });

      resolveGuest();
      await joining;
      expect(mockGuestAdapter.dispose).toHaveBeenCalledWith({ preserveRecovery: true });
    });

    it("keeps a guest initialization that began online when connectivity changes before success", async () => {
      let resolveGuest!: () => void;
      mockGuestAdapter.initialize.mockImplementationOnce(() => new Promise<void>((resolve) => {
        resolveGuest = resolve;
      }));

      const joining = useMultiplayerDraftStore.getState().joinDraft({
        kind: "new", roomCode: "ABCDE", displayName: "Alice",
      });
      await vi.waitFor(() => expect(mockGuestAdapter.initialize).toHaveBeenCalledOnce());
      useConnectivityStore.setState({ forcedOffline: true });
      resolveGuest();

      await expect(joining).resolves.toEqual({ status: "opened" });
      expect(mockGuestAdapter.dispose).not.toHaveBeenCalled();
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "guest", phase: "connecting" });
    });

    it("cleans a current failed guest after connectivity drops and reports the offline sentinel", async () => {
      mockGuestAdapter.initialize.mockImplementationOnce(async () => {
        useConnectivityStore.setState({ browserOnline: false });
        throw new Error("guest unavailable");
      });

      await expect(useMultiplayerDraftStore.getState().joinDraft({
        kind: "new", roomCode: "ABCDE", displayName: "Alice",
      })).resolves.toMatchObject({ status: "failed" });

      expect(mockGuestAdapter.dispose).toHaveBeenCalledWith({ preserveRecovery: true });
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        role: null,
        phase: "idle",
        error: "offline.startUnavailable",
      });
    });

    it("sets seatIndex and draftCode on joined event", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new",
        roomCode: "ABCDE",
        displayName: "Alice",
      });

      capturedGuestEventHandler!({
        type: "joined",
        seatIndex: 4,
        draftCode: "draft-abc",
      });

      const state = useMultiplayerDraftStore.getState();
      expect(state.seatIndex).toBe(4);
      expect(state.draftCode).toBe("draft-abc");
      expect(state.phase).toBe("lobby");
    });

    it("tracks pause state", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new",
        roomCode: "ABCDE",
        displayName: "Alice",
      });

      capturedGuestEventHandler!({
        type: "draftPaused",
        reason: DraftPauseReason.PlayerDisconnected,
      });

      let state = useMultiplayerDraftStore.getState();
      expect(state.paused).toBe(true);
      expect(state.pauseReason).toBe(DraftPauseReason.PlayerDisconnected);

      capturedGuestEventHandler!({ type: "draftResumed" });
      state = useMultiplayerDraftStore.getState();
      expect(state.paused).toBe(false);
      expect(state.pauseReason).toBeNull();
    });

    it("tracks pairing info", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new",
        roomCode: "ABCDE",
        displayName: "Alice",
      });

      capturedGuestEventHandler!({
        type: "pairing",
        round: 1,
        table: 2,
        opponentName: "Bob",
        matchHostPeerId: "phase2-XYZ",
        matchId: "match-001",
      });

      const state = useMultiplayerDraftStore.getState();
      expect(state.pairing).toEqual({
        round: 1,
        table: 2,
        opponentName: "Bob",
        matchHostPeerId: "phase2-XYZ",
        matchId: "match-001",
      });
    });

    it("sets phase to kicked on kicked event", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new",
        roomCode: "ABCDE",
        displayName: "Alice",
      });

      capturedGuestEventHandler!({ type: "kicked", reason: "AFK" });

      const state = useMultiplayerDraftStore.getState();
      expect(state.phase).toBe("kicked");
      expect(state.error).toBe("AFK");
    });

    it("retains typed reconnect failure semantics for the recovery screen", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "reconnect",
        roomCode: "ABCDE",
        displayName: "Alice",
        hostPeerId: "phase2-ABCDE",
        draftToken: "opaque-token",
      });

      capturedGuestEventHandler!({
        type: "reconnectFailed",
        failure: { kind: "retryable", message: "Host is restarting" },
      });

      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        error: "Host is restarting",
        guestRecoveryFailure: { kind: "retryable", message: "Host is restarting" },
      });
    });

    it("retires a guest error when the phase changes, and only then", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new",
        roomCode: "ABCDE",
        displayName: "Alice",
      });

      capturedGuestEventHandler!({
        type: "viewUpdated",
        view: mockView("MatchInProgress"),
      });
      capturedGuestEventHandler!({
        type: "error",
        message: "Failed to start match",
      });
      // Reach-guard: the error is live before any of the three steps below, so
      // a null at the end cannot mean "it was never set".
      expect(useMultiplayerDraftStore.getState().error).toBe(
        "Failed to start match",
      );

      // (i) A same-phase broadcast must NOT clear. `viewUpdated` fires on every
      // pick, seat change and timer sync; clearing on the mere presence of a
      // `phase` key would erase an error the user has not read.
      capturedGuestEventHandler!({
        type: "viewUpdated",
        view: mockView("MatchInProgress"),
      });
      expect(useMultiplayerDraftStore.getState().phase).toBe("matchInProgress");
      expect(useMultiplayerDraftStore.getState().error).toBe(
        "Failed to start match",
      );

      // (ii) A payload that names no phase at all must NOT clear.
      capturedGuestEventHandler!({
        type: "lobbyUpdate",
        seats: [],
        joined: 2,
        total: 8,
      });
      expect(useMultiplayerDraftStore.getState().joined).toBe(2);
      expect(useMultiplayerDraftStore.getState().error).toBe(
        "Failed to start match",
      );

      // (iii) A real phase change retires it.
      capturedGuestEventHandler!({
        type: "viewUpdated",
        view: mockView("RoundComplete"),
      });

      const state = useMultiplayerDraftStore.getState();
      // Reach-guard: the clearing event was delivered and applied.
      expect(state.phase).toBe("roundComplete");
      // REVERT-FAILING: remove the `clearErrorOnPhaseChange` wrap and this goes
      // red — a guest error raised in one phase would ride along into the next.
      expect(state.error).toBeNull();
    });

    it("clears a stale message when the guest enters a message-less error phase, but not one that follows the flip", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new",
        roomCode: "ABCDE",
        displayName: "Alice",
      });

      capturedGuestEventHandler!({ type: "error", message: "gone" });
      // Reach-guard, as above.
      expect(useMultiplayerDraftStore.getState().error).toBe("gone");

      // `reconnectFailed`'s shape: the adapter flips status to `error` and the
      // event that follows carries no message, so nothing replaces the stale
      // string. Attributing an unrelated earlier failure to a failed reconnect
      // is worse than the page's own generic copy — accepted, and pinned here.
      capturedGuestEventHandler!({ type: "statusChanged", status: "error" });

      expect(useMultiplayerDraftStore.getState().phase).toBe("error");
      // REVERT-FAILING: remove the wrap and "gone" survives into the error screen.
      expect(useMultiplayerDraftStore.getState().error).toBeNull();

      // The sibling ordering both `initialize()` catches use — status flip
      // first, message second — must leave the message intact.
      capturedGuestEventHandler!({
        type: "statusChanged",
        status: "matchInProgress",
      });
      capturedGuestEventHandler!({ type: "error", message: "boom" });

      const state = useMultiplayerDraftStore.getState();
      expect(state.phase).toBe("matchInProgress");
      expect(state.error).toBe("boom");
    });
  });

  describe("resumeDraft session reads", () => {
    const locator = {
      roomCode: "ABCDE",
      displayName: "Alice",
      hostPeerId: "phase2-ABCDE",
      timestamp: 1,
    };

    beforeEach(() => {
      guestRecovery.inspect.mockReturnValue({
        type: "present",
        meta: locator,
        capture: locator,
      });
    });

    it.each([
      ["offline", () => {
        useConnectivityStore.setState({ forcedOffline: true });
        throw new Error("IndexedDB unavailable");
      }, "offline", "offline.startUnavailable"],
      ["ordinary", () => { throw new Error("IndexedDB unavailable"); }, "failed", null],
    ])("maps a rejected guest session read by current ownership before %s handling", async (_label, reject, outcome, error) => {
      guestRecovery.loadSession.mockImplementationOnce(async () => reject());

      await expect(useMultiplayerDraftStore.getState().resumeDraft()).resolves.toBe(outcome);

      expect(guestRecovery.clearIfCurrent).not.toHaveBeenCalled();
      expect(useMultiplayerDraftStore.getState().error).toBe(error);
    });

    it.each([
      ["forced offline", { forcedOffline: true, browserOnline: true }],
      ["browser offline", { forcedOffline: false, browserOnline: false }],
    ] as const)("returns offline after a fulfilled guest session read becomes %s", async (_label, connectivity) => {
      let resolveSession!: (value: { draftToken: string }) => void;
      guestRecovery.loadSession.mockImplementationOnce(() => new Promise((resolve) => {
        resolveSession = resolve;
      }));
      const resuming = useMultiplayerDraftStore.getState().resumeDraft();
      await vi.waitFor(() => expect(guestRecovery.loadSession).toHaveBeenCalledOnce());
      useConnectivityStore.setState(connectivity);
      resolveSession({ draftToken: "token" });

      await expect(resuming).resolves.toBe("offline");
      expect(guestRecovery.clearIfCurrent).not.toHaveBeenCalled();
      expect(vi.mocked(DraftPodGuestAdapter)).not.toHaveBeenCalled();
    });

    it.each(["fulfillment", "rejection"] as const)("does not let an old guest session %s clear a newer join locator", async (settlement) => {
      let resolveSession!: (value: { draftToken: string }) => void;
      let rejectSession!: (reason: Error) => void;
      guestRecovery.loadSession.mockImplementationOnce(() => new Promise((resolve, reject) => {
        resolveSession = resolve;
        rejectSession = reject;
      }));
      const resuming = useMultiplayerDraftStore.getState().resumeDraft();
      await vi.waitFor(() => expect(guestRecovery.loadSession).toHaveBeenCalledOnce());

      guestRecovery.inspect.mockReturnValue({
        type: "present",
        meta: { ...locator, roomCode: "NEWER", timestamp: 2 },
        capture: { ...locator, roomCode: "NEWER", timestamp: 2 },
      });
      await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "NEWER", displayName: "Alice" });
      if (settlement === "fulfillment") resolveSession({ draftToken: "old-token" });
      else rejectSession(new Error("old session failed"));

      await expect(resuming).resolves.toBe("superseded");
      expect(guestRecovery.clearIfCurrent).not.toHaveBeenCalled();
      expect(useMultiplayerDraftStore.getState().role).toBe("guest");
    });

    it.each(["fulfillment", "rejection"] as const)("does not let a stale guest session %s clobber a newer offline owner", async (settlement) => {
      let resolveSession!: (value: { draftToken: string }) => void;
      let rejectSession!: (reason: Error) => void;
      guestRecovery.loadSession.mockImplementationOnce(() => new Promise((resolve, reject) => {
        resolveSession = resolve;
        rejectSession = reject;
      }));
      const resuming = useMultiplayerDraftStore.getState().resumeDraft();
      await vi.waitFor(() => expect(guestRecovery.loadSession).toHaveBeenCalledOnce());

      await expect(useMultiplayerDraftStore.getState().joinDraft({
        kind: "new", roomCode: "NEWER", displayName: "Alice",
      })).resolves.toEqual({ status: "opened" });
      useConnectivityStore.setState({ forcedOffline: true });
      await expect(useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier", podSize: 8, hostDisplayName: "Host", tournamentFormat: "Swiss", podPolicy: "Competitive",
      })).resolves.toMatchObject({ status: "failed" });

      if (settlement === "fulfillment") resolveSession({ draftToken: "old-token" });
      else rejectSession(new Error("old session failed"));

      await expect(resuming).resolves.toBe("superseded");
      expect(guestRecovery.clearIfCurrent).not.toHaveBeenCalled();
      expect(vi.mocked(DraftPodGuestAdapter)).toHaveBeenCalledTimes(1);
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        role: "guest",
        phase: "connecting",
        error: "offline.startUnavailable",
      });
    });
  });

  describe("resumeDraft never replaces a held guest session", () => {
    const heldPhases: MultiplayerDraftPhase[] = [
      "connecting",
      "lobby",
      "drafting",
      "deckbuilding",
      "pairing",
      "matchInProgress",
      "roundComplete",
      "complete",
      "kicked",
      "hostLeft",
    ];

    beforeEach(async () => {
      guestRecovery.inspect.mockReturnValue({
        type: "present",
        meta: { roomCode: "ABCDE", displayName: "Alice", hostPeerId: "phase2-ABCDE", timestamp: 1 },
        capture: { roomCode: "ABCDE", displayName: "Alice", hostPeerId: "phase2-ABCDE", timestamp: 1 },
      });
      guestRecovery.loadSession.mockResolvedValue({ draftToken: "token" });
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new", roomCode: "ABCDE", displayName: "Alice",
      });
    });

    it.each(heldPhases.map((phase) => [phase] as const))(
      "a held guest in %s is not replaced, and the locator is not read",
      async (phase) => {
        if (phase !== "connecting") useMultiplayerDraftStore.setState({ phase });

        await expect(useMultiplayerDraftStore.getState().resumeDraft()).resolves.toBe("resumed");

        expect(vi.mocked(DraftPodGuestAdapter)).toHaveBeenCalledTimes(1);
        expect(mockGuestAdapter.dispose).not.toHaveBeenCalled();
        expect(guestRecovery.inspect).not.toHaveBeenCalled();
        expect(guestRecovery.loadSession).not.toHaveBeenCalled();
      },
    );

    it("a guest in error still reconnects through the locator", async () => {
      useMultiplayerDraftStore.setState({ phase: "error" });

      await expect(useMultiplayerDraftStore.getState().resumeDraft()).resolves.toBe("resumed");

      expect(vi.mocked(DraftPodGuestAdapter)).toHaveBeenCalledTimes(2);
      expect(guestRecovery.loadSession).toHaveBeenCalledTimes(1);
    });
  });

  describe("resumeDraft offline admission", () => {
    const capture = { roomCode: "ABCDE", displayName: "Alice", hostPeerId: "phase2-ABCDE", timestamp: 1 };
    const fixtures = [
      ["absent", { type: "absent" }],
      ["present", { type: "present", meta: capture, capture }],
      ["malformed", { type: "invalid", capture: null }],
      ["expired", { type: "invalid", capture }],
    ] as const;

    for (const [offlineLabel, connectivity] of [
      ["forced offline", { forcedOffline: true, browserOnline: true }],
      ["browser offline", { forcedOffline: false, browserOnline: false }],
    ] as const) {
      it.each(fixtures)(`does not inspect or mutate a %s locator while ${offlineLabel}`, async (_fixtureLabel, fixture) => {
        guestRecovery.inspect.mockReturnValue(fixture);
        useConnectivityStore.setState(connectivity);

        await expect(useMultiplayerDraftStore.getState().resumeDraft()).resolves.toBe("offline");

        expect(guestRecovery.inspect).not.toHaveBeenCalled();
        expect(guestRecovery.loadSession).not.toHaveBeenCalled();
        expect(guestRecovery.clearIfCurrent).not.toHaveBeenCalled();
        expect(vi.mocked(DraftPodGuestAdapter)).not.toHaveBeenCalled();
      });
    }
  });

  describe("leave", () => {
    it("routes an explicit guest leave through recovery revocation", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new", roomCode: "ABCDE", displayName: "Alice",
      });

      await useMultiplayerDraftStore.getState().leave();

      expect(mockGuestAdapter.dispose).toHaveBeenCalledWith(expect.objectContaining({ preserveRecovery: false }));
    });

    it("keeps the guest lifecycle live when an acknowledged leave cannot complete", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new", roomCode: "ABCDE", displayName: "Alice",
      });
      const liveGuestEvent = capturedGuestEventHandler!;
      const phaseBeforeLeave = useMultiplayerDraftStore.getState().phase;
      mockGuestAdapter.dispose.mockRejectedValueOnce(
        new Error("Draft host disconnected before acknowledging leave"),
      );

      await expect(useMultiplayerDraftStore.getState().leave()).rejects.toThrow(
        "disconnected before acknowledging leave",
      );
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "guest", phase: phaseBeforeLeave });

      liveGuestEvent({
        type: "lobbyUpdate",
        seats: [],
        joined: 2,
        total: 8,
      });
      expect(useMultiplayerDraftStore.getState().joined).toBe(2);

      await useMultiplayerDraftStore.getState().leave();
      expect(mockGuestAdapter.dispose).toHaveBeenCalledTimes(2);
      expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: null, phase: "idle" });
    });
  });

  describe("shared-stack decisions", () => {
    /**
     * A Winston-shaped player view. `shared_stack.decisions` is the engine's
     * monotone counter of APPLIED decisions and is the only acknowledgement
     * signal a decline can produce — the pool does not move. `legality` is
     * published by the engine and read, never computed here.
     */
    const winstonView = (decisions: number, pool: DraftPlayerView["pool"] = []): DraftPlayerView => ({
      ...mockView("Drafting"),
      kind: "Winston",
      pool,
      shared_stack: {
        main_stack_remaining: 40,
        total_cards: 42,
        active_seat: 0,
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
        decisions,
        // Empty: this fixture exercises the `decisions` acknowledgement path,
        // and no client consumer reads the history yet.
        history: [],
        forced_draw: null,
      },
      play_first_chooser: 1,
    });

    const hostWinstonPod = async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Winston",
        podSize: 2,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      capturedHostEventHandler!({ type: "workspaceRestored", workspaceState: null });
      capturedHostEventHandler!({ type: "viewUpdated", view: winstonView(4) });
    };

    it.each([
      ["Take", 1],
      ["Decline", 2],
    ] as const)("dispatches a %s on pile %i verbatim through the host adapter", async (decision, pile) => {
      await hostWinstonPod();
      mockHostAdapter.submitSharedStackDecision.mockResolvedValueOnce(winstonView(5));

      await expect(useMultiplayerDraftStore.getState().submitSharedStackDecision(pile, decision))
        .resolves.toEqual({ status: "acknowledged" });

      expect(mockHostAdapter.submitSharedStackDecision).toHaveBeenCalledWith(pile, decision);
    });

    // THE discriminating case for the sibling: a non-final decline adds ZERO
    // cards to the pool and names no ids, so `performPick`'s zero-length id
    // guard refuses the call outright, and a pool delta could not tell an
    // applied decline from a refused one. Only the engine's decisions counter can.
    it("acknowledges a decline that adds no card to the pool", async () => {
      await hostWinstonPod();
      mockHostAdapter.submitSharedStackDecision.mockResolvedValueOnce(winstonView(5));

      await expect(useMultiplayerDraftStore.getState().submitSharedStackDecision(0, "Decline"))
        .resolves.toEqual({ status: "acknowledged" });

      expect(useMultiplayerDraftStore.getState().view?.shared_stack?.decisions).toBe(5);
      expect(useMultiplayerDraftStore.getState().view?.pool).toEqual([]);
      expect(useMultiplayerDraftStore.getState().pickInteractionLocked).toBe(false);
    });

    // A take collects a WHOLE PILE the engine chose the contents of, so unlike a
    // pick there is no card to resolve a placement for before dispatching. That
    // is why these arrive at the workspace's default placement — column 0 —
    // unless something places them, and why "every card I draft stacks in the
    // first column" was the visible symptom.
    it("sorts the cards a take collected into the board's own columns", async () => {
      await hostWinstonPod();
      const taken = [
        { ...card("cheap"), cmc: 1 },
        { ...card("costly"), cmc: 5 },
      ];
      mockHostAdapter.submitSharedStackDecision.mockResolvedValueOnce(winstonView(5, taken));

      await expect(useMultiplayerDraftStore.getState().submitSharedStackDecision(0, "Take"))
        .resolves.toEqual({ status: "acknowledged" });

      const placements = useMultiplayerDraftStore.getState().workspaceState!.placements;
      // Two different columns at all is the regression guard; the ORDER is what
      // says they were sorted rather than merely spread — the board's default
      // sort is by mana value, so the five-drop belongs to the right of the
      // one-drop.
      expect(placements.costly.column).toBeGreaterThan(placements.cheap.column);
    });

    // The board's sort is a PLAYER setting, so the placement has to follow the
    // one they actually chose rather than the module's seeded default. The two
    // cards share a mana value and differ only in colour, so the default
    // (sort by mana value) would put them in the SAME column — this row passes
    // only if the "color" preference really reached the placement.
    it("sorts arriving cards by the board preference the page published", () => {
      setArrivingCardBoardPreferences({
        sort: "color", order: "none",
        columnCount: 7,
        rows: "one",
        showHeaders: true,
      });
      const taken = [
        { ...card("white-one"), cmc: 2, colors: ["W"] },
        { ...card("black-one"), cmc: 2, colors: ["B"] },
      ];

      return (async () => {
        await hostWinstonPod();
        mockHostAdapter.submitSharedStackDecision.mockResolvedValueOnce(winstonView(5, taken));

        await expect(useMultiplayerDraftStore.getState().submitSharedStackDecision(0, "Take"))
          .resolves.toEqual({ status: "acknowledged" });

        const placements = useMultiplayerDraftStore.getState().workspaceState!.placements;
        expect(placements["white-one"].column).not.toBe(placements["black-one"].column);
      })();
    });

    // The same claim for cards that arrive with no decision of this client's
    // own behind them: the host deciding for a timed-out seat, or any broadcast
    // a guest receives. A fix that lived only in the decision path would leave
    // every timed-out Winston turn stacking in column 0.
    it("sorts cards that arrive on a broadcast view with no decision of ours", async () => {
      await hostWinstonPod();

      capturedHostEventHandler!({
        type: "viewUpdated",
        view: winstonView(5, [
          { ...card("cheap"), cmc: 1 },
          { ...card("costly"), cmc: 5 },
        ]),
      });

      const placements = useMultiplayerDraftStore.getState().workspaceState!.placements;
      expect(placements.costly.column).toBeGreaterThan(placements.cheap.column);
    });

    /**
     * A PREFERENCE CHANGE IS HONOURED BY THE VERY NEXT ARRIVAL.
     *
     * The page publishes board columns from `handlePreferencesChange` rather
     * than from an effect keyed on the preference state. An effect runs after
     * React commits, and a `viewUpdated` landing in that window placed the
     * arrivals against the PREVIOUS columns -- cards sorted into the board the
     * player had a moment ago.
     *
     * WHAT THIS PINS: the publish-then-arrive sequence, with no re-render in
     * between -- the store half. The PAGE half, that the publish happens inside
     * the handler rather than from an effect, is pinned separately by
     * `DraftPodPage.winston.test.tsx`, which invokes the captured
     * `onPreferencesChange` outside `act` so an effect provably has not flushed
     * at its assertion. The two together cover the race; neither does alone.
     */
    it("places an arrival against the columns published just before it", async () => {
      await hostWinstonPod();
      // Two cards that share a mana value and differ only in colour: under the
      // default (sort by mana value) they land in the SAME column, so a stale
      // preference is visible as a collision rather than as a reordering.
      const taken = [
        { ...card("white-one"), cmc: 2, colors: ["W"] },
        { ...card("black-one"), cmc: 2, colors: ["B"] },
      ];

      setArrivingCardBoardPreferences({
        sort: "color", order: "none",
        columnCount: 7,
        rows: "one",
        showHeaders: true,
      });
      // No re-render between the publish and the arrival, which is the whole
      // point: the arrival must not be waiting on one.
      capturedHostEventHandler!({ type: "viewUpdated", view: winstonView(5, taken) });

      const placements = useMultiplayerDraftStore.getState().workspaceState!.placements;
      expect(placements["white-one"].column).not.toBe(placements["black-one"].column);
    });

    it("refuses to acknowledge a view whose decision counter did not advance", async () => {
      await hostWinstonPod();
      mockHostAdapter.submitSharedStackDecision.mockResolvedValueOnce(winstonView(4));

      await expect(useMultiplayerDraftStore.getState().submitSharedStackDecision(0, "Take"))
        .resolves.toEqual({ status: "rejected", reason: "unacknowledged" });
      expect(useMultiplayerDraftStore.getState().pickInteractionLocked).toBe(false);
    });

    // The final decision empties the stack and ends the draft, and the engine
    // status-gates `shared_stack` to `Drafting` — so there is no counter left
    // to compare. A view still in `Drafting` with no shared stack stays a
    // failure, which is what keeps this arm from being a blanket pass.
    it("acknowledges the final decision, whose view has left Drafting", async () => {
      await hostWinstonPod();
      mockHostAdapter.submitSharedStackDecision.mockResolvedValueOnce({
        ...mockView("Deckbuilding"),
        kind: "Winston",
        pool: [card("last-card")],
      });

      await expect(useMultiplayerDraftStore.getState().submitSharedStackDecision(2, "Take"))
        .resolves.toEqual({ status: "acknowledged" });
    });

    it("refuses a still-drafting view that published no shared stack", async () => {
      await hostWinstonPod();
      mockHostAdapter.submitSharedStackDecision.mockResolvedValueOnce({
        ...mockView("Drafting"),
        kind: "Winston",
      });

      await expect(useMultiplayerDraftStore.getState().submitSharedStackDecision(0, "Take"))
        .resolves.toEqual({ status: "rejected", reason: "unacknowledged" });
    });

    it("refuses a decision when no pile turn is live", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      capturedHostEventHandler!({ type: "workspaceRestored", workspaceState: null });
      capturedHostEventHandler!({ type: "viewUpdated", view: mockView("Drafting") });
      mockHostAdapter.submitSharedStackDecision.mockClear();

      await expect(useMultiplayerDraftStore.getState().submitSharedStackDecision(0, "Take"))
        .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
      expect(mockHostAdapter.submitSharedStackDecision).not.toHaveBeenCalled();
    });

    // A decision takes the same read-only check as a pick. `Paused` is the
    // hostile sibling: a legacy paused view presents `podPhase: "drafting"` yet
    // is read-only, so a check on the pod phase would let it through. The seat
    // is synthetic -- the engine publishes `shared_stack` only while drafting --
    // so this row guards the store's own boundary.
    it.each(["Review", "Paused"] as const)("refuses a host's decision on a read-only %s view that still carries a pile turn", async (status) => {
      await hostWinstonPod();
      const view: DraftPlayerView = { ...winstonView(4), status };
      capturedHostEventHandler!({ type: "viewUpdated", view });
      mockHostAdapter.submitSharedStackDecision.mockClear();

      // Reach guards: the read-only view is the store's view, it still carries
      // a live pile turn, and the workspace is installed, so nothing upstream
      // of the read-only check refuses the call.
      const seated = useMultiplayerDraftStore.getState();
      expect(seated.view).toBe(view);
      expect(seated.view?.shared_stack?.decisions).toBe(4);
      expect(seated.workspaceState).not.toBeNull();
      expect(draftViewPresentation(seated.view!).isReadOnly).toBe(true);

      // No adapter answer is queued before this call: a refused call would
      // leave it for a later row.
      await expect(useMultiplayerDraftStore.getState().submitSharedStackDecision(0, "Take"))
        .resolves.toEqual({ status: "rejected", reason: "invalid-request" });
      // REVERT-FAILING: without the read-only check the host adapter is asked.
      expect(mockHostAdapter.submitSharedStackDecision).not.toHaveBeenCalled();

      // Positive leg: the same seat back on a drafting view decides normally.
      capturedHostEventHandler!({ type: "viewUpdated", view: winstonView(4) });
      mockHostAdapter.submitSharedStackDecision.mockResolvedValueOnce(winstonView(5));

      await expect(useMultiplayerDraftStore.getState().submitSharedStackDecision(0, "Take"))
        .resolves.toEqual({ status: "acknowledged" });
      expect(mockHostAdapter.submitSharedStackDecision).toHaveBeenCalledTimes(1);
      expect(mockHostAdapter.submitSharedStackDecision).toHaveBeenCalledWith(0, "Take");
    });

    it("sends the guest decision and settles on the host's pick acknowledgement", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new",
        roomCode: "ABCDE",
        displayName: "Alice",
      });
      capturedGuestEventHandler!({ type: "workspaceRestored", workspaceState: null });
      capturedGuestEventHandler!({ type: "viewUpdated", view: winstonView(7) });

      const pending = useMultiplayerDraftStore.getState().submitSharedStackDecision(1, "Decline");
      await vi.waitFor(() => {
        expect(mockGuestAdapter.submitSharedStackDecision).toHaveBeenCalledWith(1, "Decline");
      });
      capturedGuestEventHandler!({ type: "pickAcknowledged", view: winstonView(8) });

      await expect(pending).resolves.toEqual({ status: "acknowledged" });
      expect(useMultiplayerDraftStore.getState().view?.shared_stack?.decisions).toBe(8);
    });

    it("refuses a guest's decision on a read-only Review view that still carries a pile turn", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new",
        roomCode: "ABCDE",
        displayName: "Alice",
      });
      capturedGuestEventHandler!({ type: "workspaceRestored", workspaceState: null });
      const view: DraftPlayerView = { ...winstonView(7), status: "Review" };
      capturedGuestEventHandler!({ type: "viewUpdated", view });
      mockGuestAdapter.submitSharedStackDecision.mockClear();

      // Reach guards: the read-only view is the store's view, it still carries
      // a live pile turn, and the workspace is installed.
      const seated = useMultiplayerDraftStore.getState();
      expect(seated.view).toBe(view);
      expect(seated.view?.shared_stack?.decisions).toBe(7);
      expect(seated.workspaceState).not.toBeNull();
      expect(draftViewPresentation(seated.view!).isReadOnly).toBe(true);

      const pending = useMultiplayerDraftStore.getState().submitSharedStackDecision(1, "Decline");
      // REVERT-FAILING, checked before the first await: the guest path sends its
      // decision synchronously, so without the read-only check the adapter has
      // already been asked here, and the call would then wait on an
      // acknowledgement that never comes.
      expect(mockGuestAdapter.submitSharedStackDecision).not.toHaveBeenCalled();
      await expect(pending).resolves.toEqual({ status: "rejected", reason: "invalid-request" });
    });

    it("saves the pick count of the view the host's own decision broadcasts", async () => {
      localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
      await enterPodRole("host", "progress-pod");
      deliverRoleView("host", winstonView(4, [card("first")]));
      const before = useMultiplayerDraftStore.getState().view;
      expect(JSON.parse(localStorage.getItem(ACTIVE_DRAFT_POD_KEY) ?? "{}")).toMatchObject({ phase: "drafting", pickCount: 1 });
      const broadcast = winstonView(5, [card("first"), card("second")]);
      const atBroadcast: Array<{ locked: boolean; view: DraftPlayerView | null }> = [];
      mockHostAdapter.submitSharedStackDecision.mockImplementationOnce(async () => {
        capturedHostEventHandler!({ type: "viewUpdated", view: broadcast });
        const state = useMultiplayerDraftStore.getState();
        atBroadcast.push({ locked: state.pickInteractionLocked, view: state.view });
        return broadcast;
      });

      await expect(useMultiplayerDraftStore.getState().submitSharedStackDecision(0, "Take"))
        .resolves.toEqual({ status: "acknowledged" });

      expect(atBroadcast).toHaveLength(1);
      expect(atBroadcast[0]?.locked).toBe(true);
      expect(atBroadcast[0]?.view).toBe(before);
      expect(JSON.parse(localStorage.getItem(ACTIVE_DRAFT_POD_KEY) ?? "{}")).toMatchObject({ phase: "drafting", pickCount: 2 });
      localStorage.removeItem(ACTIVE_DRAFT_POD_KEY);
    });
  });

  describe("shared actions", () => {
    it.each([
      {
        label: "without virtual lands",
        virtualBasics: [],
        placements: {
          spell: { zone: "deck" as const, row: 0, column: 0, order: 0 },
        },
        expected: ["Spell"],
      },
      {
        label: "with only deck-zone virtual lands",
        virtualBasics: [
          { instanceId: "plains", name: "Plains" },
          { instanceId: "island", name: "Island" },
        ],
        placements: {
          spell: { zone: "deck" as const, row: 0, column: 0, order: 0 },
          plains: { zone: "deck" as const, row: 0, column: 0, order: 1 },
          island: { zone: "sideboard" as const, row: 0, column: 0, order: 0 },
        },
        expected: ["Spell", "Plains"],
      },
    ])("submits the projected host deck $label", async ({ virtualBasics, placements, expected }) => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { set_pool_json: "{}" } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      const deckbuildingView = { ...mockView("Deckbuilding"), pool: [card("spell", "Spell")] };
      capturedHostEventHandler!({
        type: "workspaceRestored",
        workspaceState: { schemaVersion: 1, placements, virtualBasics },
      });
      capturedHostEventHandler!({ type: "viewUpdated", view: deckbuildingView });
      mockAcceptedDecks("host", deckbuildingView);

      await useMultiplayerDraftStore.getState().submitDeck();

      expect(mockHostAdapter.submitDeck).toHaveBeenCalledWith(expected, [], undefined, expect.objectContaining({
        copySelection: expected.map((name) => name === "Spell" ? "spell" : null),
      }));
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        submittedDeck: expected,
        submittedPartition: { mainDeck: expected },
      });
    });

    it("submits only deck-zone virtual lands through the guest adapter", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new",
        roomCode: "ABCDE",
        displayName: "Alice",
      });
      const deckbuildingView = { ...mockView("Deckbuilding"), pool: [card("spell", "Spell")] };
      capturedGuestEventHandler!({
        type: "workspaceRestored",
        workspaceState: {
          schemaVersion: 1,
          placements: {
            spell: { zone: "deck", row: 0, column: 0, order: 0 },
            plains: { zone: "deck", row: 0, column: 0, order: 1 },
            island: { zone: "sideboard", row: 0, column: 0, order: 0 },
          },
          virtualBasics: [
            { instanceId: "plains", name: "Plains" },
            { instanceId: "island", name: "Island" },
          ],
        },
      });
      capturedGuestEventHandler!({ type: "viewUpdated", view: deckbuildingView });

      mockAcceptedDecks("guest", deckbuildingView);
      await useMultiplayerDraftStore.getState().submitDeck();

      expect(mockGuestAdapter.submitDeck).toHaveBeenCalledWith(["Spell", "Plains"], [], undefined,
        expect.objectContaining({ copySelection: ["spell", null] }));
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        submittedDeck: ["Spell", "Plains"],
        submittedPartition: {
          mainDeck: ["Spell", "Plains"],
          sideboard: [],
        },
      });
    });

    // CR 702.139a: the between-rounds editor starts from the designation the
    // last accepted submission carried, so an unchanged resubmission keeps it
    // and only an explicit removal (a submission without one) clears it.
    it.each(["host", "guest"] as const)(
      "records the %s's accepted companion designation and clears it only on a submission without one",
      async (role) => {
        const deckbuildingView = { ...mockView("Deckbuilding"), pool: [card("spell", "Spell")] };
        if (role === "host") {
          await useMultiplayerDraftStore.getState().hostDraft({
            poolInput: { type: "Set", data: { set_pool_json: "{}" } },
            kind: "Premier",
            podSize: 8,
            hostDisplayName: "Host",
            tournamentFormat: "Swiss",
            podPolicy: "Casual",
          });
          capturedHostEventHandler!({ type: "viewUpdated", view: deckbuildingView });
          mockHostAdapter.submitDeck.mockResolvedValue(deckbuildingView);
        } else {
          await useMultiplayerDraftStore.getState().joinDraft({
            kind: "new",
            roomCode: "ABCDE",
            displayName: "Alice",
          });
          capturedGuestEventHandler!({ type: "viewUpdated", view: deckbuildingView });
        }
        mockAcceptedDecks(role, deckbuildingView, 3);
        expect(useMultiplayerDraftStore.getState().submittedCompanion).toBeNull();

        await useMultiplayerDraftStore.getState().submitDeck([], "Lurrus of the Dream-Den");
        expect(useMultiplayerDraftStore.getState().submittedCompanion).toBe("Lurrus of the Dream-Den");

        // The builder reopened from that designation resubmits it unchanged.
        await useMultiplayerDraftStore.getState().submitDeck(
          [],
          useMultiplayerDraftStore.getState().submittedCompanion,
        );
        expect(useMultiplayerDraftStore.getState().submittedCompanion).toBe("Lurrus of the Dream-Den");

        // The explicit remove control submits no companion.
        await useMultiplayerDraftStore.getState().submitDeck([]);
        expect(useMultiplayerDraftStore.getState().submittedCompanion).toBeNull();
      },
    );

    // CR 702.139a: a resumed guest whose acceptance was replayed with no
    // surviving submit caller learns its companion only from the recovery event.
    // The Casual RoundComplete re-edit reads `submittedCompanion` and resubmits
    // it unchanged, so the recovery path must restore it or the resubmission
    // would clear an accepted designation.
    describe("recovered guest submission keeps its companion for a Casual re-edit", () => {
      const recoverAndReopen = async (companion: string | undefined) => {
        await useMultiplayerDraftStore.getState().joinDraft({
          kind: "new",
          roomCode: "ABCDE",
          displayName: "Alice",
        });
        capturedGuestEventHandler!({ type: "reconnecting", attempt: 1 } as never);
        capturedGuestEventHandler!({
          type: "workspaceRestored",
          workspaceState: {
            schemaVersion: 1,
            placements: { spell: { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
        });
        const deckbuildingView = { ...mockView("Deckbuilding"), pool: [card("spell", "Spell")] };
        capturedGuestEventHandler!({ type: "viewUpdated", view: deckbuildingView });
        expect(useMultiplayerDraftStore.getState().submittedCompanion).toBeNull();

        capturedGuestEventHandler!({ type: "reconnected", seatIndex: 1 });
        capturedGuestEventHandler!({
          type: "viewUpdated",
          acceptedDeckOwner: {
            seat: 1, revision: 1, mainDeck: ["Spell"], commanders: [], companion: companion ?? null,
          },
          view: deckbuildingView,
        });
        capturedGuestEventHandler!({
          type: "viewUpdated",
          view: { ...mockView("RoundComplete"), deck_submission_open: true, pod_policy: "Casual", pool: [card("spell", "Spell")] },
        });
        // The reopened builder's unchanged confirmation: what DraftPodPage does
        // with `submittedCompanion` as its `initialCompanion`.
        const reopened = useMultiplayerDraftStore.getState().submittedCompanion;
        await useMultiplayerDraftStore.getState().submitDeck([], reopened);
        return reopened;
      };

      it("restores the accepted companion, so an unchanged resubmit keeps it", async () => {
        const reopened = await recoverAndReopen("Lurrus of the Dream-Den");
        expect(reopened).toBe("Lurrus of the Dream-Den");
        expect(mockGuestAdapter.submitDeck).toHaveBeenCalledWith(["Spell"], [], "Lurrus of the Dream-Den",
          expect.objectContaining({ copySelection: ["spell"] }));
        expect(useMultiplayerDraftStore.getState().submittedCompanion).toBe("Lurrus of the Dream-Den");
      });

      it("keeps a recovered acceptance with no companion at null", async () => {
        const reopened = await recoverAndReopen(undefined);
        expect(reopened).toBeNull();
        expect(mockGuestAdapter.submitDeck).toHaveBeenCalledWith(["Spell"], [], undefined,
          expect.objectContaining({ copySelection: ["spell"] }));
        expect(useMultiplayerDraftStore.getState().submittedCompanion).toBeNull();
      });
    });

    // CR 702.139a: after a full reload the acknowledged submission is no longer
    // pending, so the guest has nothing to replay and the store starts empty. The
    // host's authoritative view carries the accepted designation, and installing
    // it restores the store.
    describe("a reload after acknowledgement restores the accepted companion from the host view", () => {
      it("restores it for a rejoining guest with nothing left to replay", async () => {
        await useMultiplayerDraftStore.getState().joinDraft({
          kind: "new",
          roomCode: "ABCDE",
          displayName: "Alice",
        });
        capturedGuestEventHandler!({ type: "reconnecting", attempt: 1 } as never);
        const rejoinView = {
          ...mockView("Deckbuilding"),
          pool: [card("spell", "Spell")],
          submitted_companion: "Lurrus of the Dream-Den",
        };
        expect(useMultiplayerDraftStore.getState().submittedCompanion).toBeNull();
        capturedGuestEventHandler!({ type: "reconnected", seatIndex: 1 });
        capturedGuestEventHandler!({ type: "viewUpdated", view: rejoinView });
        expect(useMultiplayerDraftStore.getState().submittedCompanion).toBe("Lurrus of the Dream-Den");

        // A later broadcast that omits the field never erases the designation.
        capturedGuestEventHandler!({
          type: "viewUpdated",
          view: { ...mockView("Deckbuilding"), pool: [card("spell", "Spell")] },
        });
        expect(useMultiplayerDraftStore.getState().submittedCompanion).toBe("Lurrus of the Dream-Den");
      });

      it("restores it for a reloaded host from its own seat's view", async () => {
        await useMultiplayerDraftStore.getState().hostDraft({
          poolInput: { type: "Set", data: { set_pool_json: "{}" } },
          kind: "Premier",
          podSize: 8,
          hostDisplayName: "Host",
          tournamentFormat: "Swiss",
          podPolicy: "Competitive",
        });
        expect(useMultiplayerDraftStore.getState().submittedCompanion).toBeNull();
        capturedHostEventHandler!({
          type: "viewUpdated",
          view: {
            ...mockView("Deckbuilding"),
            pool: [card("spell", "Spell")],
            submitted_companion: "Lurrus of the Dream-Den",
          },
        });
        expect(useMultiplayerDraftStore.getState().submittedCompanion).toBe("Lurrus of the Dream-Den");
      });
    });

    describe("draft deck autosave", () => {
      beforeEach(async () => {
        installFifoWebLocks();
        await resetSavedDeckLibraryForTests();
        useAppNotificationStore.setState({ notification: null, expiresAt: 0 });
      });
      afterEach(() => {
        uninstallWebLocks();
        localStorage.clear();
      });

      it("saves a host Premier submission as the Premier Draft autosave", async () => {
        await useMultiplayerDraftStore.getState().hostDraft({
          poolInput: { type: "Set", data: { set_pool_json: "{}" } },
          kind: "Premier",
          podSize: 8,
          hostDisplayName: "Host",
          tournamentFormat: "Swiss",
          podPolicy: "Competitive",
        });
        const deckbuildingView = { ...mockView("Deckbuilding"), kind: "Premier" as const, pool: [card("spell", "Spell")] };
        capturedHostEventHandler!({
          type: "workspaceRestored",
          workspaceState: {
            schemaVersion: 1,
            placements: { spell: { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
        });
        capturedHostEventHandler!({ type: "viewUpdated", view: deckbuildingView });
        mockAcceptedDecks("host", deckbuildingView);

        await useMultiplayerDraftStore.getState().submitDeck();
        await awaitSavedDeckLibraryIdle();

        expect(loadSavedDeck("[Autosave] Premier Draft")?.main).toEqual([{ name: "Spell", count: 1 }]);
        expect(getDeckMeta("[Autosave] Premier Draft")?.autosaveSlot).toBe("Premier");
      });

      it("saves a guest submission once, when the host projects it", async () => {
        await useMultiplayerDraftStore.getState().joinDraft({
          kind: "new",
          roomCode: "ABCDE",
          displayName: "Alice",
        });
        const deckbuildingView = { ...mockView("Deckbuilding"), kind: "Premier" as const, pool: [card("spell", "Spell")] };
        capturedGuestEventHandler!({
          type: "workspaceRestored",
          workspaceState: {
            schemaVersion: 1,
            placements: {
              spell: { zone: "deck", row: 0, column: 0, order: 0 },
              plains: { zone: "deck", row: 0, column: 0, order: 1 },
            },
            virtualBasics: [{ instanceId: "plains", name: "Plains" }],
          },
        });
        capturedGuestEventHandler!({ type: "viewUpdated", view: deckbuildingView });

        mockAcceptedDecks("guest", deckbuildingView);
        await useMultiplayerDraftStore.getState().submitDeck();
        await awaitSavedDeckLibraryIdle();

        expect(loadSavedDeck("[Autosave] Premier Draft")?.main).toEqual(expect.arrayContaining([
          { name: "Spell", count: 1 }, { name: "Plains", count: 1 },
        ]));
      });

      it("overwrites the solo Sealed autosave with a pod Sealed submission, leaving other slots untouched", async () => {
        await writeDraftAutosaveDeck("Sealed", "[Autosave] Sealed", JSON.stringify({ main: [], sideboard: [] }));
        await writeDraftAutosaveDeck("Quick", "[Autosave] Quick Draft", JSON.stringify({ main: [], sideboard: [] }));

        await useMultiplayerDraftStore.getState().hostDraft({
          poolInput: { type: "Set", data: { set_pool_json: "{}" } },
          kind: "Sealed",
          podSize: 8,
          hostDisplayName: "Host",
          tournamentFormat: "Swiss",
          podPolicy: "Competitive",
        });
        const deckbuildingView = { ...mockView("Deckbuilding"), kind: "Sealed" as const, pool: [card("spell", "Spell")] };
        capturedHostEventHandler!({
          type: "workspaceRestored",
          workspaceState: {
            schemaVersion: 1,
            placements: { spell: { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
        });
        capturedHostEventHandler!({ type: "viewUpdated", view: deckbuildingView });
        mockAcceptedDecks("host", deckbuildingView);

        await useMultiplayerDraftStore.getState().submitDeck();
        await awaitSavedDeckLibraryIdle();

        expect(loadSavedDeck("[Autosave] Sealed")?.main).toEqual([{ name: "Spell", count: 1 }]);
        expect(localStorage.getItem(STORAGE_KEY_PREFIX + "[Autosave] Sealed (2)")).toBeNull();
        expect(getDeckMeta("[Autosave] Quick Draft")?.autosaveSlot).toBe("Quick");
      });

      it("keeps a Commander Draft submission's commanders out of the main deck", async () => {
        await useMultiplayerDraftStore.getState().hostDraft({
          poolInput: { type: "Set", data: { set_pool_json: "{}" } },
          kind: "CommanderDraft",
          podSize: 8,
          hostDisplayName: "Host",
          tournamentFormat: "Swiss",
          podPolicy: "Competitive",
        });
        const deckbuildingView = {
          ...mockView("Deckbuilding"), kind: "CommanderDraft" as const, commanders_required: 1,
          pool: [card("cmdr", "Cmdr"), card("spell", "Spell")],
        };
        capturedHostEventHandler!({
          type: "workspaceRestored",
          workspaceState: {
            schemaVersion: 1,
            placements: {
              cmdr: { zone: "deck", row: 0, column: 0, order: 0 },
              spell: { zone: "deck", row: 0, column: 0, order: 1 },
            },
            virtualBasics: [],
          },
        });
        capturedHostEventHandler!({ type: "viewUpdated", view: deckbuildingView });
        mockAcceptedDecks("host", deckbuildingView);

        await useMultiplayerDraftStore.getState().submitDeck(["Cmdr"]);
        await awaitSavedDeckLibraryIdle();

        expect(loadSavedDeckFormat("[Autosave] Commander Draft")).toBe("CommanderDraft");
        // Read the raw persisted JSON, not `loadSavedDeck`: its repair step
        // independently strips a commander from `main`, which would mask a
        // regression in the autosave's own commander-removal step.
        const raw = JSON.parse(localStorage.getItem(STORAGE_KEY_PREFIX + "[Autosave] Commander Draft") ?? "{}");
        expect(raw.commander).toEqual(["Cmdr"]);
        expect(raw.main).toEqual([{ name: "Spell", count: 1 }]);
      });

      it("autosaves the authoritative owner projection after ignoring recovered receipt names", async () => {
        await useMultiplayerDraftStore.getState().joinDraft({
          kind: "new",
          roomCode: "ABCDE",
          displayName: "Alice",
        });

        capturedGuestEventHandler!({
          type: "workspaceRestored",
          workspaceState: {
            schemaVersion: 1,
            placements: { spell: { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
        });
        const winstonView = { ...mockView("Deckbuilding"), kind: "Winston" as const, pool: [card("spell", "Spell")] };
        capturedGuestEventHandler!({ type: "viewUpdated", view: winstonView });

        capturedGuestEventHandler!({
          type: "deckSubmissionAcknowledged",
          submissionId: "ignored",
          view: mockView("Deckbuilding"),
        });
        expect(loadSavedDeck("[Autosave] Winston Draft")).toBeNull();

        capturedGuestEventHandler!({
          type: "recoveredDeckSubmissionAccepted",
          mainDeck: ["Spell"],
          commanders: [],
          view: winstonView,
        });

        expect(loadSavedDeck("[Autosave] Winston Draft")).toBeNull();
        capturedGuestEventHandler!({ type: "reconnected", seatIndex: 1 });
        capturedGuestEventHandler!({
          type: "viewUpdated", view: winstonView,
          acceptedDeckOwner: { seat: 1, revision: 1, mainDeck: ["Spell"], commanders: [], companion: null },
        });

        await vi.waitFor(() =>
          expect(loadSavedDeck("[Autosave] Winston Draft")?.main).toEqual([{ name: "Spell", count: 1 }]),
        );
      });

      const twinView = () => ({
        ...mockView("RoundComplete"), kind: "Premier" as const, deck_submission_open: true,
        pool: ["isd-nonfoil", "isd-foil"].map((id) => ({
          ...card(id, "Typhoid Rats"), set_code: "ISD", collector_number: "120",
          printing: { set_code: "ISD", collector_number: "120",
            finish: id === "isd-foil" ? { foil: "standard" } : "nonfoil" },
        })),
      });

      it.each(["host", "guest"] as const)("submits the later foil from an open RoundComplete as %s", async (role) => {
        await enterPodRole(role);
        const receive = role === "host" ? capturedHostEventHandler! : capturedGuestEventHandler!;
        const submit = role === "host" ? mockHostAdapter.submitDeck : mockGuestAdapter.submitDeck;
        const view = twinView();
        receive({ type: "viewUpdated", view: { ...view, deck_submission_open: false } });
        const closed = await useMultiplayerDraftStore.getState().submitDeck().then(() => "fulfilled" as const, (error: unknown) => error);
        expect(closed).not.toBe("fulfilled");
        expect(closed).toBeInstanceOf(DraftDeckNotSubmittedError);
        expect(submit).not.toHaveBeenCalled();

        receive({ type: "viewUpdated", view });
        useMultiplayerDraftStore.getState().setWorkspacePlacement("isd-nonfoil", {
          zone: "sideboard", row: 0, column: 0, order: 0,
        });
        useMultiplayerDraftStore.getState().setWorkspacePlacement("isd-foil", {
          zone: "deck", row: 0, column: 0, order: 0,
        });
        useMultiplayerDraftStore.getState().addBasicLand("Forest");
        await useMultiplayerDraftStore.getState().submitDeck();

        expect(submit).toHaveBeenCalledExactlyOnceWith(
          ["Typhoid Rats", "Forest"], [], undefined, expect.objectContaining({ copySelection: ["isd-foil", null] }),
        );
      });

      const refusal = () => useMultiplayerDraftStore.getState().submitDeck()
        .then(() => "fulfilled" as const, (error: unknown) => error);

      it.each([
        ["host", "exact"], ["guest", "exact"], ["host", "names-only"], ["guest", "names-only"],
      ] as const)("refuses a deck confirmation made while the interaction lock is held, as %s on the %s route", async (role, route) => {
        await enterPodRole(role);
        const receive = role === "host" ? capturedHostEventHandler! : capturedGuestEventHandler!;
        const submit = role === "host" ? mockHostAdapter.submitDeck : mockGuestAdapter.submitDeck;
        receive({
          type: "viewUpdated",
          view: route === "exact" ? twinView() : { ...twinView(), p2p_deck_submission: "NamesOnly" },
        });
        useMultiplayerDraftStore.setState({ pickInteractionLocked: true });

        const outcome = await refusal();
        expect(outcome).not.toBe("fulfilled");
        expect(outcome).toBeInstanceOf(DraftDeckNotSubmittedError);
        expect(submit).not.toHaveBeenCalled();

        // Reach guard: the same confirmation reaches the adapter once the lock clears.
        useMultiplayerDraftStore.setState({ pickInteractionLocked: false });
        await useMultiplayerDraftStore.getState().submitDeck();
        expect(submit).toHaveBeenCalledOnce();
      });

      it.each(["host", "guest"] as const)("refuses a deck confirmation whose session ended before the confirmation, as %s", async (role) => {
        await enterPodRole(role);
        const receive = role === "host" ? capturedHostEventHandler! : capturedGuestEventHandler!;
        const submit = role === "host" ? mockHostAdapter.submitDeck : mockGuestAdapter.submitDeck;
        receive({ type: "viewUpdated", view: twinView() });
        // Reach guard: the confirmation is open while a view and an adapter stand.
        expect(useMultiplayerDraftStore.getState().view).not.toBeNull();
        useMultiplayerDraftStore.getState().reset();

        const outcome = await refusal();
        expect(outcome).not.toBe("fulfilled");
        expect(outcome).toBeInstanceOf(DraftDeckNotSubmittedError);
        expect(submit).not.toHaveBeenCalled();
      });

      it("refuses a deck confirmation whose owner is replaced while its art resolves", async () => {
        await enterPodRole("host");
        capturedHostEventHandler!({ type: "viewUpdated", view: twinView() });
        const chain = { type: "set" as const, setCode: "bbb", label: "B" };
        usePreferencesStore.setState({ artChain: [chain], artOverrides: {} });
        submissionIo.face.mockImplementation(async (name: string) => ({ scryfall_oracle_id: name }));
        submissionIo.bounds.mockResolvedValue(undefined);
        let resolveMetadata!: (printings: PrintingEntry[]) => void;
        submissionIo.printings.mockReturnValue(new Promise<PrintingEntry[]>((resolve) => { resolveMetadata = resolve; }));

        const pending = refusal();
        await vi.waitFor(() => expect(submissionIo.printings).toHaveBeenCalled());
        // The session ends after the confirmation was dispatched.
        useMultiplayerDraftStore.getState().reset();
        resolveMetadata([]);

        const outcome = await pending;
        expect(outcome).not.toBe("fulfilled");
        expect(outcome).toBeInstanceOf(DraftDeckNotSubmittedError);
        expect(mockHostAdapter.submitDeck).not.toHaveBeenCalled();
      });

      it("refuses a deck confirmation whose recovery takes the lock while its art resolves", async () => {
        await enterPodRole("host");
        capturedHostEventHandler!({ type: "viewUpdated", view: twinView() });
        usePreferencesStore.setState({ artChain: [{ type: "set" as const, setCode: "bbb", label: "B" }], artOverrides: {} });
        submissionIo.face.mockImplementation(async (name: string) => ({ scryfall_oracle_id: name }));
        submissionIo.bounds.mockResolvedValue(undefined);
        let resolveMetadata!: (printings: PrintingEntry[]) => void;
        submissionIo.printings.mockReturnValue(new Promise<PrintingEntry[]>((resolve) => { resolveMetadata = resolve; }));

        const pending = refusal();
        await vi.waitFor(() => expect(submissionIo.printings).toHaveBeenCalled());
        // Reach: the confirmation passed its guard and is awaiting metadata, unlocked.
        expect(useMultiplayerDraftStore.getState().pickInteractionLocked).toBe(false);
        useMultiplayerDraftStore.setState({ pickInteractionLocked: true });
        resolveMetadata([]);

        const outcome = await pending;
        expect(outcome).not.toBe("fulfilled");
        expect(outcome).toBeInstanceOf(DraftDeckNotSubmittedError);
        expect(mockHostAdapter.submitDeck).not.toHaveBeenCalled();
      });

      it("refuses a deck confirmation from a guest whose host has left, because no adapter is installed any more", async () => {
        await enterPodRole("guest");
        capturedGuestEventHandler!({ type: "viewUpdated", view: twinView() });
        // Reach: the guest stands on a view and its role before the host leaves.
        expect(useMultiplayerDraftStore.getState()).toMatchObject({ role: "guest" });
        expect(useMultiplayerDraftStore.getState().view).not.toBeNull();
        capturedGuestEventHandler!({ type: "hostLeft", reason: "Host left the draft" });

        const outcome = await refusal();
        expect(outcome).not.toBe("fulfilled");
        expect(outcome).toBeInstanceOf(DraftDeckNotSubmittedError);
        expect(mockGuestAdapter.submitDeck).not.toHaveBeenCalled();
      });

      it.each(["host", "guest"] as const)("submits a restored Premier Cube deck by name as %s", async (role) => {
        await enterPodRole(role);
        const receive = role === "host" ? capturedHostEventHandler! : capturedGuestEventHandler!;
        const submit = role === "host" ? mockHostAdapter.submitDeck : mockGuestAdapter.submitDeck;
        receive({ type: "viewUpdated", view: { ...twinView(), p2p_deck_submission: "NamesOnly" } });
        const store = useMultiplayerDraftStore.getState();
        store.setWorkspacePlacement("isd-nonfoil", { zone: "sideboard", row: 0, column: 0, order: 0 });
        store.setWorkspacePlacement("isd-foil", { zone: "deck", row: 0, column: 0, order: 0 });
        store.addBasicLand("Forest");
        await store.submitDeck();
        expect(submit).toHaveBeenCalledExactlyOnceWith(
          ["Typhoid Rats", "Forest"], [], undefined, undefined, expect.any(Function),
        );
      });

      it("restores twin B in a fresh guest and ignores stale receipts and owner revisions", async () => {
        await useMultiplayerDraftStore.getState().joinDraft({
          kind: "new", roomCode: "ABCDE", displayName: "Alice",
        });
        capturedGuestEventHandler!({ type: "reconnected", seatIndex: 2 });
        const view = twinView();
        const latest = {
          seat: 2, revision: 2, mainDeck: ["Typhoid Rats", "Forest"], commanders: [],
          companion: null, copySelection: ["isd-foil", null], sideboardCopyIds: ["isd-nonfoil"],
        };
        const projections: Array<Array<string | undefined>> = [];
        const stop = useMultiplayerDraftStore.subscribe((state) => {
          if (state.view !== view) return;
          projections.push([
            state.workspaceState?.placements["isd-foil"]?.zone,
            state.workspaceState?.placements["isd-nonfoil"]?.zone,
            state.submittedWorkspaceState?.placements["isd-foil"]?.zone,
            state.submittedWorkspaceState?.placements["isd-nonfoil"]?.zone,
          ]);
        });
        try {
          capturedGuestEventHandler!({ type: "viewUpdated", view, acceptedDeckOwner: latest });
        } finally {
          stop();
        }
        expect(projections).toEqual([["deck", "sideboard", "deck", "sideboard"]]);
        expect(useMultiplayerDraftStore.getState().submittedWorkspaceState?.placements["isd-foil"]?.zone)
          .toBe("deck");
        await awaitSavedDeckLibraryIdle();
        const saved = loadSavedDeck("[Autosave] Premier Draft");
        expect(saved?.main).toEqual([{ name: "Typhoid Rats", count: 1 }, { name: "Forest", count: 1 }]);

        capturedGuestEventHandler!({
          type: "viewUpdated", view: { ...view, current_round: 2 },
          acceptedDeckOwner: { ...latest, revision: 1, copySelection: ["isd-nonfoil", null] },
        });
        useMultiplayerDraftStore.getState().setWorkspacePlacement("isd-foil", {
          zone: "sideboard", row: 0, column: 0, order: 0,
        });
        useMultiplayerDraftStore.getState().setWorkspacePlacement("isd-nonfoil", {
          zone: "deck", row: 0, column: 0, order: 0,
        });
        capturedGuestEventHandler!({
          type: "recoveredDeckSubmissionAccepted", mainDeck: latest.mainDeck, commanders: [],
          companion: "Gyruda, Doom of Depths", view,
        });
        await awaitSavedDeckLibraryIdle();
        expect(useMultiplayerDraftStore.getState().submittedWorkspaceState?.placements["isd-foil"]?.zone)
          .toBe("deck");
        expect(useMultiplayerDraftStore.getState().submittedCompanion).toBeNull();
        expect(loadSavedDeck("[Autosave] Premier Draft")).toEqual(saved);

        const { copySelection: _copies, sideboardCopyIds: _sideboard, ...legacy } = latest;
        capturedGuestEventHandler!({ type: "viewUpdated", view, acceptedDeckOwner: { ...legacy, revision: 3 } });
        expect(useMultiplayerDraftStore.getState().submittedDeck).toEqual(latest.mainDeck);
        expect(useMultiplayerDraftStore.getState().submittedWorkspaceState).toBeNull();
        capturedGuestEventHandler!({ type: "viewUpdated", view, acceptedDeckOwner: latest });
        expect(useMultiplayerDraftStore.getState().submittedWorkspaceState).toBeNull();
      });

      it("restores the accepted commander from an owner projection after guest recovery", async () => {
        await enterPodRole("guest");
        const receive = capturedGuestEventHandler!;
        const commander = "The Prismatic Piper";
        const view = {
          ...mockView("RoundComplete"), kind: "CommanderDraft" as const, commanders_required: 1,
          pool: [card("piper", commander)],
        };
        receive({ type: "reconnected", seatIndex: 1 });
        receive({ type: "workspaceRestored", workspaceState: {
          schemaVersion: 1,
          placements: { piper: { zone: "deck", row: 0, column: 0, order: 0 } },
          virtualBasics: [],
        } });
        receive({ type: "viewUpdated", view, acceptedDeckOwner: {
          seat: 1, revision: 1, mainDeck: [commander], commanders: [commander], companion: null,
        } });
        expect(useMultiplayerDraftStore.getState().submittedDeck).toEqual([commander]);
        await vi.waitFor(() => expect(loadSavedDeck("[Autosave] Commander Draft")?.commander).toEqual([commander]));
      });

      it("keeps seat zero's owner projection when an older submission caller resumes", async () => {
        await useMultiplayerDraftStore.getState().hostDraft({
          poolInput: { type: "Set", data: { set_pool_json: "{}" } }, kind: "Premier",
          podSize: 8, hostDisplayName: "Host", tournamentFormat: "Swiss", podPolicy: "Casual",
        });
        const view = twinView();
        capturedHostEventHandler!({ type: "viewUpdated", view });
        useMultiplayerDraftStore.getState().setWorkspacePlacement("isd-foil", {
          zone: "sideboard", row: 0, column: 0, order: 0,
        });
        useMultiplayerDraftStore.getState().setWorkspacePlacement("isd-nonfoil", {
          zone: "deck", row: 0, column: 0, order: 0,
        });
        let resolve!: (view: DraftPlayerView) => void;
        mockHostAdapter.submitDeck.mockReturnValueOnce(new Promise<DraftPlayerView>((done) => { resolve = done; }));
        const older = useMultiplayerDraftStore.getState().submitDeck();
        await vi.waitFor(() => expect(mockHostAdapter.submitDeck).toHaveBeenLastCalledWith(
          ["Typhoid Rats"], [], undefined, expect.objectContaining({ copySelection: ["isd-nonfoil"] }),
        ));
        capturedHostEventHandler!({
          type: "viewUpdated", view: { ...view, current_round: 2 },
          acceptedDeckOwner: {
            seat: 0, revision: 2, mainDeck: ["Typhoid Rats", "Forest"], commanders: [],
            companion: null, copySelection: ["isd-foil", null], sideboardCopyIds: ["isd-nonfoil"],
          },
        });
        resolve(view);
        await older;
        await awaitSavedDeckLibraryIdle();
        expect(useMultiplayerDraftStore.getState().submittedWorkspaceState?.placements["isd-foil"]?.zone)
          .toBe("deck");
        expect(loadSavedDeck("[Autosave] Premier Draft")?.main)
          .toContainEqual({ name: "Forest", count: 1 });
      });

      it("fences a delayed submission and owner projection after reset and replacement", async () => {
        const config = { kind: "new" as const, roomCode: "ABCDE", displayName: "Alice" };
        await useMultiplayerDraftStore.getState().joinDraft(config);
        const oldEvents = capturedGuestEventHandler!;
        const view = twinView();
        oldEvents({ type: "reconnected", seatIndex: 2 });
        oldEvents({ type: "viewUpdated", view });
        let resolve!: () => void;
        mockGuestAdapter.submitDeck.mockReturnValueOnce(new Promise<void>((done) => { resolve = done; }));
        const pending = useMultiplayerDraftStore.getState().submitDeck();
        await vi.waitFor(() => expect(mockGuestAdapter.submitDeck).toHaveBeenCalled());
        useMultiplayerDraftStore.getState().reset();
        await useMultiplayerDraftStore.getState().joinDraft(config);
        capturedGuestEventHandler!({ type: "reconnected", seatIndex: 2 });
        oldEvents({
          type: "viewUpdated", view,
          acceptedDeckOwner: {
            seat: 2, revision: 4, mainDeck: ["Typhoid Rats"], commanders: [],
            companion: null, copySelection: ["isd-foil"], sideboardCopyIds: ["isd-nonfoil"],
          },
        });
        resolve();
        await pending;
        await awaitSavedDeckLibraryIdle();
        expect(useMultiplayerDraftStore.getState().submittedDeck).toEqual([]);
        expect(loadSavedDeck("[Autosave] Premier Draft")).toBeNull();
      });

      // Shared fixture for the rows below: a drafted Plains (`dplains`) in the
      // sideboard, and a virtual Plains (`vplains`) in the main deck. Both
      // carry the same name, which is the case the workspace partition (not a
      // name subtraction) must tell apart.
      const sharedPool = [card("spell", "Spell"), card("dplains", "Plains")];
      const sharedPremierView = { ...mockView("Deckbuilding"), kind: "Premier" as const, pool: sharedPool };
      const sharedWorkspace = () => ({
        schemaVersion: 1 as const,
        placements: {
          spell: { zone: "deck" as const, row: 0, column: 0, order: 0 },
          dplains: { zone: "sideboard" as const, row: 0, column: 0, order: 0 },
          vplains: { zone: "deck" as const, row: 0, column: 0, order: 1 },
        },
        virtualBasics: [{ instanceId: "vplains", name: "Plains" }],
      });
      const expectSharedFixtureSaved = () => {
        const saved = loadSavedDeck("[Autosave] Premier Draft");
        expect(saved?.main).toEqual(expect.arrayContaining([
          { name: "Spell", count: 1 }, { name: "Plains", count: 1 },
        ]));
        expect(saved?.sideboard).toEqual([{ name: "Plains", count: 1 }]);
      };

      it("keeps a drafted sideboard card in a host Premier autosave when a virtual card of the same name is in the main deck", async () => {
        await useMultiplayerDraftStore.getState().hostDraft({
          poolInput: { type: "Set", data: { set_pool_json: "{}" } },
          kind: "Premier",
          podSize: 8,
          hostDisplayName: "Host",
          tournamentFormat: "Swiss",
          podPolicy: "Competitive",
        });
        capturedHostEventHandler!({ type: "workspaceRestored", workspaceState: sharedWorkspace() });
        capturedHostEventHandler!({ type: "viewUpdated", view: sharedPremierView });
        mockAcceptedDecks("host", sharedPremierView);

        await useMultiplayerDraftStore.getState().submitDeck();
        await awaitSavedDeckLibraryIdle();

        expectSharedFixtureSaved();
      });

      it("keeps a drafted sideboard card in a guest Premier autosave when a virtual card of the same name is in the main deck", async () => {
        await useMultiplayerDraftStore.getState().joinDraft({
          kind: "new",
          roomCode: "ABCDE",
          displayName: "Alice",
        });
        capturedGuestEventHandler!({ type: "workspaceRestored", workspaceState: sharedWorkspace() });
        capturedGuestEventHandler!({ type: "viewUpdated", view: sharedPremierView });

        mockAcceptedDecks("guest", sharedPremierView);
        await useMultiplayerDraftStore.getState().submitDeck();
        await awaitSavedDeckLibraryIdle();

        expectSharedFixtureSaved();
      });

      // Fix review F1, CR 100.4b: a revision without copies registered its
      // main deck by NAME, and the host launches it with the pool minus that
      // main deck (`sideboardFromPool`): its main-deck Plains accounts for
      // the drafted one. The saved deck is that registration, so no Plains
      // stays in its sideboard -- unlike the exact-copy rows above.
      it("saves a names-only guest revision with a same-name addition as the host registers it", async () => {
        await useMultiplayerDraftStore.getState().joinDraft({
          kind: "new",
          roomCode: "ABCDE",
          displayName: "Alice",
        });
        capturedGuestEventHandler!({ type: "workspaceRestored", workspaceState: sharedWorkspace() });
        capturedGuestEventHandler!({ type: "viewUpdated", view: sharedPremierView });

        capturedGuestEventHandler!({ type: "reconnected", seatIndex: 1 });
        capturedGuestEventHandler!({
          type: "viewUpdated", view: sharedPremierView,
          acceptedDeckOwner: {
            seat: 1, revision: 1, mainDeck: ["Spell", "Plains"], commanders: [], companion: null,
          },
        });

        await vi.waitFor(() => {
          const saved = loadSavedDeck("[Autosave] Premier Draft");
          expect(saved?.main).toEqual(expect.arrayContaining([
            { name: "Spell", count: 1 }, { name: "Plains", count: 1 },
          ]));
          expect(saved?.sideboard ?? []).toEqual([]);
        });
        expect(useMultiplayerDraftStore.getState().submittedPartition)
          .toEqual({ mainDeck: ["Spell", "Plains"], sideboard: [] });
      });

      it("writes no autosave for a recovered submission when the restored workspace no longer matches the accepted main deck", async () => {
        await writeDraftAutosaveDeck(
          "Premier", "[Autosave] Premier Draft",
          JSON.stringify({ main: [{ name: "Old", count: 1 }], sideboard: [] }),
        );
        await useMultiplayerDraftStore.getState().joinDraft({
          kind: "new",
          roomCode: "ABCDE",
          displayName: "Alice",
        });
        // No virtual Plains this time: the restored workspace projects main
        // `["Spell"]`, while the accepted event says `["Spell", "Plains"]`.
        const staleWorkspace = { ...sharedWorkspace(), virtualBasics: [] };
        delete (staleWorkspace.placements as Record<string, unknown>).vplains;
        capturedGuestEventHandler!({ type: "workspaceRestored", workspaceState: staleWorkspace });
        capturedGuestEventHandler!({ type: "viewUpdated", view: sharedPremierView });

        capturedGuestEventHandler!({
          type: "recoveredDeckSubmissionAccepted",
          mainDeck: ["Spell", "Plains"],
          commanders: [],
          view: sharedPremierView,
        });

        expect(loadSavedDeck("[Autosave] Premier Draft")?.main).toEqual([{ name: "Old", count: 1 }]);
      });

      it("writes no autosave for a recovered submission when the store holds no restored workspace", async () => {
        await useMultiplayerDraftStore.getState().joinDraft({
          kind: "new",
          roomCode: "ABCDE",
          displayName: "Alice",
        });

        capturedGuestEventHandler!({
          type: "recoveredDeckSubmissionAccepted",
          mainDeck: ["Spell", "Plains"],
          commanders: [],
          view: sharedPremierView,
        });

        expect(loadSavedDeck("[Autosave] Premier Draft")).toBeNull();
      });

      it("writes no autosave for a recovered submission when the event's pool has a card the restored workspace never placed", async () => {
        await useMultiplayerDraftStore.getState().joinDraft({
          kind: "new",
          roomCode: "ABCDE",
          displayName: "Alice",
        });
        capturedGuestEventHandler!({ type: "workspaceRestored", workspaceState: sharedWorkspace() });
        capturedGuestEventHandler!({ type: "viewUpdated", view: sharedPremierView });
        const widerView = { ...sharedPremierView, pool: [...sharedPool, card("extra", "Extra")] };

        capturedGuestEventHandler!({
          type: "recoveredDeckSubmissionAccepted",
          mainDeck: ["Spell", "Plains"],
          commanders: [],
          view: widerView,
        });

        expect(loadSavedDeck("[Autosave] Premier Draft")).toBeNull();
      });

      it("the host submission resolves while the autosave waits for the library", async () => {
        await useMultiplayerDraftStore.getState().hostDraft({
          poolInput: { type: "Set", data: { set_pool_json: "{}" } },
          kind: "Premier",
          podSize: 8,
          hostDisplayName: "Host",
          tournamentFormat: "Swiss",
          podPolicy: "Competitive",
        });
        const deckbuildingView = { ...mockView("Deckbuilding"), kind: "Premier" as const, pool: [card("spell", "Spell")] };
        capturedHostEventHandler!({
          type: "workspaceRestored",
          workspaceState: {
            schemaVersion: 1,
            placements: { spell: { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
        });
        capturedHostEventHandler!({ type: "viewUpdated", view: deckbuildingView });
        mockAcceptedDecks("host", deckbuildingView);

        let releaseHolder!: () => void;
        const held = new Promise<void>((resolve) => {
          releaseHolder = resolve;
        });
        const holder = withSavedDeckLibrary(() => held);
        await vi.waitFor(async () => {
          expect((await navigator.locks.query()).held).toHaveLength(1);
        });

        let settled = false;
        void useMultiplayerDraftStore.getState().submitDeck().then(() => {
          settled = true;
        });
        await vi.waitFor(() => expect(settled).toBe(true));
        expect((await navigator.locks.query()).pending).toHaveLength(1);

        releaseHolder();
        await holder;
        await awaitSavedDeckLibraryIdle();
        expect(loadSavedDeck("[Autosave] Premier Draft")).not.toBeNull();
      });

      it("the guest submission resolves while the autosave waits for the library", async () => {
        await useMultiplayerDraftStore.getState().joinDraft({
          kind: "new",
          roomCode: "ABCDE",
          displayName: "Alice",
        });
        const deckbuildingView = { ...mockView("Deckbuilding"), kind: "Premier" as const, pool: [card("spell", "Spell")] };
        capturedGuestEventHandler!({
          type: "workspaceRestored",
          workspaceState: {
            schemaVersion: 1,
            placements: { spell: { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
        });
        capturedGuestEventHandler!({ type: "viewUpdated", view: deckbuildingView });

        let releaseHolder!: () => void;
        const held = new Promise<void>((resolve) => {
          releaseHolder = resolve;
        });
        const holder = withSavedDeckLibrary(() => held);
        await vi.waitFor(async () => {
          expect((await navigator.locks.query()).held).toHaveLength(1);
        });

        let settled = false;
        mockAcceptedDecks("guest", deckbuildingView);
        void useMultiplayerDraftStore.getState().submitDeck().then(() => {
          settled = true;
        });
        await vi.waitFor(() => expect(settled).toBe(true));
        expect((await navigator.locks.query()).pending).toHaveLength(1);

        releaseHolder();
        await holder;
        await awaitSavedDeckLibraryIdle();
        expect(loadSavedDeck("[Autosave] Premier Draft")).not.toBeNull();
      });

      it("shows a busy toast when the host's autosave is skipped by a lock-wait timeout, and the submission still resolves", async () => {
        await useMultiplayerDraftStore.getState().hostDraft({
          poolInput: { type: "Set", data: { set_pool_json: "{}" } },
          kind: "Premier",
          podSize: 8,
          hostDisplayName: "Host",
          tournamentFormat: "Swiss",
          podPolicy: "Competitive",
        });
        const deckbuildingView = { ...mockView("Deckbuilding"), kind: "Premier" as const, pool: [card("spell", "Spell")] };
        capturedHostEventHandler!({
          type: "workspaceRestored",
          workspaceState: {
            schemaVersion: 1,
            placements: { spell: { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
        });
        capturedHostEventHandler!({ type: "viewUpdated", view: deckbuildingView });
        mockAcceptedDecks("host", deckbuildingView);

        let releaseHolder!: () => void;
        const held = new Promise<void>((resolve) => {
          releaseHolder = resolve;
        });
        const holder = withSavedDeckLibrary(() => held);
        await vi.waitFor(async () => {
          expect((await navigator.locks.query()).held).toHaveLength(1);
        });
        setSavedDeckTxnLockWaitForTests(50);

        await expect(useMultiplayerDraftStore.getState().submitDeck()).resolves.toBeUndefined();

        await vi.waitFor(() => {
          expect(useAppNotificationStore.getState().notification).toEqual({
            title: "Couldn't autosave your draft deck",
            description: "Another Phase tab is busy. Close other Phase tabs and try again.",
          });
        });

        setSavedDeckTxnLockWaitForTests(Number.POSITIVE_INFINITY);
        releaseHolder();
        await holder;
      });

      it("shows no toast when the host's autosave commits", async () => {
        await useMultiplayerDraftStore.getState().hostDraft({
          poolInput: { type: "Set", data: { set_pool_json: "{}" } },
          kind: "Premier",
          podSize: 8,
          hostDisplayName: "Host",
          tournamentFormat: "Swiss",
          podPolicy: "Competitive",
        });
        const deckbuildingView = { ...mockView("Deckbuilding"), kind: "Premier" as const, pool: [card("spell", "Spell")] };
        capturedHostEventHandler!({
          type: "workspaceRestored",
          workspaceState: {
            schemaVersion: 1,
            placements: { spell: { zone: "deck", row: 0, column: 0, order: 0 } },
            virtualBasics: [],
          },
        });
        capturedHostEventHandler!({ type: "viewUpdated", view: deckbuildingView });
        mockAcceptedDecks("host", deckbuildingView);

        await useMultiplayerDraftStore.getState().submitDeck();
        await awaitSavedDeckLibraryIdle();

        expect(loadSavedDeck("[Autosave] Premier Draft")).not.toBeNull();
        expect(useAppNotificationStore.getState().notification).toBeNull();
      });
    });

    it("submits a draft-effect pick through the host adapter", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      const deckbuildingView = { ...mockView("Deckbuilding"), pool: [] };
      capturedHostEventHandler!({ type: "workspaceRestored", workspaceState: null });
      capturedHostEventHandler!({ type: "viewUpdated", view: deckbuildingView });
      mockHostAdapter.submitDeck.mockResolvedValueOnce(deckbuildingView);

      // Core's answer: the effect card leaves the pool for the pack.
      const before = { ...mockView("Drafting"), pool: [card("cogwork-1", "Cogwork Librarian")] };
      const after = { ...mockView("Drafting"), pool: [card("card-1"), card("card-2")] };
      capturedHostEventHandler!({ type: "workspaceRestored", workspaceState: null });
      capturedHostEventHandler!({ type: "viewUpdated", view: before });
      mockHostAdapter.updateWorkspace.mockClear();
      mockHostAdapter.submitPickWithDraftEffect.mockResolvedValueOnce(after);

      const outcome = await useMultiplayerDraftStore.getState().submitPickWithDraftEffect(
        "cogwork-1",
        ["card-1", "card-2"],
        "sideboard",
      );

      expect(mockHostAdapter.submitPickWithDraftEffect).toHaveBeenCalledWith(
        "cogwork-1",
        ["card-1", "card-2"],
      );
      expect(outcome).toEqual({ status: "acknowledged" });
      expect(useMultiplayerDraftStore.getState().workspaceState?.placements["card-1"]?.zone).toBe("sideboard");
      expect(mockHostAdapter.updateWorkspace).toHaveBeenCalledTimes(1);
    });

    it("forwards_a_draft_effect_list_whole_and_refuses_a_repeated_card", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      // Core's answer: the effect card leaves the pool for the pack.
      capturedHostEventHandler!({
        type: "viewUpdated",
        view: { ...mockView("Drafting"), pool: [card("cogwork-1", "Cogwork Librarian")] },
      });
      mockHostAdapter.submitPickWithDraftEffect.mockResolvedValueOnce({
        ...mockView("Drafting"), pool: [card("card-1"), card("card-2"), card("card-3")],
      });

      await expect(useMultiplayerDraftStore.getState().submitPickWithDraftEffect(
        "cogwork-1", ["card-1", "card-2", "card-3"], "sideboard",
      )).resolves.toEqual({ status: "acknowledged" });
      expect(mockHostAdapter.submitPickWithDraftEffect).toHaveBeenCalledExactlyOnceWith(
        "cogwork-1",
        ["card-1", "card-2", "card-3"],
      );

      mockHostAdapter.submitPickWithDraftEffect.mockClear();
      await expect(useMultiplayerDraftStore.getState().submitPickWithDraftEffect(
        "cogwork-1", ["card-1", "card-2", "card-1"], "sideboard",
      )).resolves.toEqual({ status: "rejected", reason: "invalid-request" });
      expect(mockHostAdapter.submitPickWithDraftEffect).not.toHaveBeenCalled();
    });

    // The pod twin of the solo store's
    // `appends_a_hint_less_deck_draft_effect_pick_in_request_order`, and the
    // sibling above cannot stand in for it: that one sends `"sideboard"`, which
    // puts both ids in `ownPlacement` and out of the arriving pass. THIS case —
    // deck, no hint — is what `PackDisplay.request` dispatches through
    // `DraftPodPage`, and it is the one that makes the pass's position relative
    // to `applyDestination` observable: both write these two ids' placements,
    // the pass in POOL order and `applyDestination` in REQUEST order, and
    // whichever runs last decides the stack. Run the pass after
    // `applyDestination` instead and these land `first` then `second`.
    it("appends a hint-less deck draft-effect pick in request order", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      // Core's answer: the effect card is in the pre-pick pool and leaves it
      // for the pack. Keep it in the post-pick pool, or drop it from the
      // pre-pick one, and the acknowledgement fails: the pick settles
      // `rejected` `"unacknowledged"`.
      const effect = { ...card("effect"), cmc: 5 };
      capturedHostEventHandler!({
        type: "viewUpdated",
        view: { ...mockView("Drafting"), pool: [effect] },
      });
      mockHostAdapter.submitPickWithDraftEffect.mockResolvedValueOnce({
        ...mockView("Drafting"),
        pool: [card("first"), card("second")],
      });

      await expect(useMultiplayerDraftStore.getState().submitPickWithDraftEffect(
        "effect", ["second", "first"], "deck",
      )).resolves.toEqual({ status: "acknowledged" });

      const placements = useMultiplayerDraftStore.getState().workspaceState!.placements;
      expect(placements.second.order).toBe(0);
      expect(placements.first.order).toBe(1);
    });

    // Cogwork Librarian: "As you draft a card, you may draft an additional card
    // from that booster pack. If you do, put this card into that booster pack."
    // Core's legacy reducer removes the Librarian from the pool and pushes it
    // into the pack, so the acknowledged pool gains the picked pair and loses it.
    for (const role of ["host", "guest"] as const) {
      it(`acknowledges a ${role}'s Cogwork Librarian pick whose answer returns the Librarian to the pack`, async () => {
        await enterPodRole(role);
        const librarian = card("cogwork-1", "Cogwork Librarian");
        const kept = card("kept");
        const answer = (pool: DraftPlayerView["pool"]) => ({ ...mockView("Drafting"), pool });
        const submit = async (pool: DraftPlayerView["pool"]) => {
          deliverRoleView(role, answer([kept, librarian]));
          roleWorkspaceAdapter(role).submitPickWithDraftEffect.mockClear();
          if (role === "host") {
            mockHostAdapter.submitPickWithDraftEffect.mockResolvedValueOnce(answer(pool));
            return useMultiplayerDraftStore.getState().submitPickWithDraftEffect("cogwork-1", ["first", "second"]);
          }
          const outcome = useMultiplayerDraftStore.getState().submitPickWithDraftEffect("cogwork-1", ["first", "second"]);
          await vi.waitFor(() => expect(mockGuestAdapter.submitPickWithDraftEffect).toHaveBeenCalled());
          capturedGuestEventHandler!({ type: "pickAcknowledged", view: answer(pool) });
          return outcome;
        };

        // Hostile: an answer that keeps the Librarian, or adds a third card.
        await expect(submit([kept, librarian, card("first"), card("second")]))
          .resolves.toEqual({ status: "rejected", reason: "unacknowledged" });
        await expect(submit([kept, card("first"), card("second"), card("third")]))
          .resolves.toEqual({ status: "rejected", reason: "unacknowledged" });

        await expect(submit([kept, card("first"), card("second")])).resolves.toEqual({ status: "acknowledged" });
        // Reach: the pick was applied once, with the effect card and both ids.
        expect(roleWorkspaceAdapter(role).submitPickWithDraftEffect)
          .toHaveBeenCalledExactlyOnceWith("cogwork-1", ["first", "second"]);
        const state = useMultiplayerDraftStore.getState();
        expect(state.view?.pool.map((entry) => entry.instance_id)).toEqual(["kept", "first", "second"]);
        expect(Object.keys(state.workspaceState!.placements).sort()).toEqual(["first", "kept", "second"]);
      });
    }

    it("appends_an_acknowledged_host_pick_to_its_resolved_target_stack", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      const target = card("host-target");
      capturedHostEventHandler!({ type: "viewUpdated", view: { ...mockView("Drafting"), pool: [target] } });
      useMultiplayerDraftStore.getState().setWorkspacePlacement("host-target", {
        zone: "deck", column: 3, row: 1, order: 0,
      });
      mockHostAdapter.updateWorkspace.mockClear();
      mockHostAdapter.submitPick.mockResolvedValueOnce({
        ...mockView("Drafting"), pool: [target, card("host-picked")],
      });

      await expect(useMultiplayerDraftStore.getState().submitPick("host-picked", "deck", { column: 3, row: 1 }))
        .resolves.toEqual({ status: "acknowledged" });

      const placements = useMultiplayerDraftStore.getState().workspaceState!.placements;
      expect(placements["host-target"]).toEqual({ zone: "deck", column: 3, row: 1, order: 0 });
      expect(placements["host-picked"]).toEqual({ zone: "deck", column: 3, row: 1, order: 1 });
      expect(mockHostAdapter.updateWorkspace).toHaveBeenCalledTimes(1);
    });

    it("submits a re-added grant by name while retaining its separately drafted Pool copy", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { set_pool_json: "{}" } }, kind: "CommanderDraft",
        podSize: 8, hostDisplayName: "Host", tournamentFormat: "Swiss", podPolicy: "Competitive",
      });
      const name = "The Prismatic Piper";
      const draftView = {
        ...mockView("Deckbuilding"), kind: "CommanderDraft" as const, commanders_required: 1,
        pool: [card("drafted-piper", name)],
        grantable_commander_fillers: [{ card_name: name, max_copies: 1 }],
      };
      const placement = { zone: "sideboard", row: 1, column: 3, order: 4 } as const;
      capturedHostEventHandler!({ type: "workspaceRestored", workspaceState: {
        schemaVersion: 1, placements: { "drafted-piper": placement, old: { ...placement, order: 5 } },
        virtualBasics: [{ instanceId: "old", name }],
      } });
      capturedHostEventHandler!({ type: "viewUpdated", view: draftView });
      const store = useMultiplayerDraftStore.getState();
      expect(store.workspaceState?.placements).toEqual({ "drafted-piper": placement });
      expect(mockHostAdapter.updateWorkspace).toHaveBeenLastCalledWith(store.workspaceState);

      store.addBasicLand(name);
      const next = useMultiplayerDraftStore.getState().workspaceState!;
      expect(next.virtualBasics).toHaveLength(1);
      expect(next.virtualBasics[0].instanceId).not.toBe("old");
      expect(next.placements[next.virtualBasics[0].instanceId].zone).toBe("deck");
      expect(next.placements["drafted-piper"]).toEqual(placement);
      expect(projectWorkspacePartition(next, draftView.pool)).toEqual({ mainDeck: [name], sideboard: [name] });

      mockHostAdapter.submitDeck.mockResolvedValueOnce(draftView);
      await useMultiplayerDraftStore.getState().submitDeck([name]);
      expect(mockHostAdapter.submitDeck).toHaveBeenCalledWith([name], [name]);
    });

    it("forwards an ordered duplicate commander designation through the host adapter", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "CommanderDraft",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      const deckbuildingView = { ...mockView("Deckbuilding"), kind: "CommanderDraft" as const, pool: [] };
      capturedHostEventHandler!({ type: "workspaceRestored", workspaceState: null });
      capturedHostEventHandler!({ type: "viewUpdated", view: deckbuildingView });
      mockHostAdapter.submitDeck.mockResolvedValueOnce(deckbuildingView);

      // CR 903.3. The designation is deliberately NOT derivable from anything
      // else this test sets — the deck is empty here — so a body that dropped
      // the argument, or re-derived it from the deck, cannot satisfy this.
      await useMultiplayerDraftStore.getState().submitDeck([
        "The Prismatic Piper",
        "The Prismatic Piper",
      ]);

      expect(mockHostAdapter.submitDeck).toHaveBeenCalledWith(
        [],
        ["The Prismatic Piper", "The Prismatic Piper"],
      );
    });

    it("forwards an ordered duplicate commander designation through the guest adapter", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new",
        roomCode: "ABCDE",
        displayName: "Alice",
      });
      const deckbuildingView = { ...mockView("Deckbuilding"), kind: "CommanderDraft" as const, pool: [] };
      capturedGuestEventHandler!({ type: "workspaceRestored", workspaceState: null });
      capturedGuestEventHandler!({ type: "viewUpdated", view: deckbuildingView });

      await useMultiplayerDraftStore.getState().submitDeck([
        "The Prismatic Piper",
        "The Prismatic Piper",
      ]);

      expect(mockGuestAdapter.submitDeck).toHaveBeenCalledWith(
        [],
        ["The Prismatic Piper", "The Prismatic Piper"],
      );
    });

    it("selectCard and confirmPick work together", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });

      useMultiplayerDraftStore.getState().selectCard("card-123");
      expect(useMultiplayerDraftStore.getState().selectedCard).toBe("card-123");

      capturedHostEventHandler!({ type: "viewUpdated", view: mockView("Drafting") });
      mockHostAdapter.submitPick.mockResolvedValueOnce({ ...mockView("Drafting"), pool: [card("card-123")] });
      await useMultiplayerDraftStore.getState().confirmPick();
      expect(useMultiplayerDraftStore.getState().selectedCard).toBeNull();
    });

    // A PREMIER pod, deliberately — not Winston. `submitPick` is what
    // `PackDisplay.request` reaches with no placement hint at all, so before
    // `performPick` ran the arriving pass this card had only reconcile's
    // column-0 default to fall back on, in every pick-and-pass format.
    it("sorts a hint-less pick into the column the board's sort means", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      capturedHostEventHandler!({ type: "viewUpdated", view: mockView("Drafting") });
      const picked = { ...card("costly"), cmc: 5 };
      mockHostAdapter.submitPick.mockResolvedValueOnce({
        ...mockView("Drafting"),
        pool: [picked],
      });

      await expect(useMultiplayerDraftStore.getState().submitPick("costly"))
        .resolves.toEqual({ status: "acknowledged" });

      // The seeded default sort is by mana value, so a five-drop belongs in
      // column 5 rather than the first column it would otherwise land in.
      expect(useMultiplayerDraftStore.getState().workspaceState!.placements.costly.column)
        .toBe(5);
    });

    // The companion claim: a hint is a column someone chose — the drop target
    // from a drag, or `DraftPodPage.handleConfirmPick`'s resolution — and the
    // arriving pass must not re-derive over it.
    it("keeps the hint column on a pick that carries one", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      capturedHostEventHandler!({ type: "viewUpdated", view: mockView("Drafting") });
      const picked = { ...card("costly"), cmc: 5 };
      mockHostAdapter.submitPick.mockResolvedValueOnce({
        ...mockView("Drafting"),
        pool: [picked],
      });

      await expect(useMultiplayerDraftStore.getState().submitPick("costly", "deck", { column: 2 }))
        .resolves.toEqual({ status: "acknowledged" });

      expect(useMultiplayerDraftStore.getState().workspaceState!.placements.costly.column)
        .toBe(2);
    });

    // The pod half of the same seam: `performPick` reads the geometry through
    // `getArrivingCardBoardPreferences`. A six-drop clamps to column 2 under
    // three columns and column 5 under the six-column Pool default, so the
    // assertion cannot be satisfied by any default.
    it("places a pick against the columns the page published, not the module default", async () => {
      setArrivingCardBoardPreferences({
        sort: "cmc", order: "none", columnCount: 3, rows: "one", showHeaders: true,
      });
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      capturedHostEventHandler!({ type: "viewUpdated", view: mockView("Drafting") });
      mockHostAdapter.submitPick.mockResolvedValueOnce({
        ...mockView("Drafting"),
        pool: [{ ...card("costly"), cmc: 6 }],
      });

      await expect(useMultiplayerDraftStore.getState().submitPick("costly"))
        .resolves.toEqual({ status: "acknowledged" });

      expect(useMultiplayerDraftStore.getState().workspaceState!.placements.costly.column)
        .toBe(2);
    });

    it("leaves a hint-less explicit Deck pick in the first column", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      capturedHostEventHandler!({ type: "viewUpdated", view: mockView("Drafting") });
      // cmc 6, matching the solo sibling: the deck board's seven columns can hold
      // it and the sideboard's six cannot, so this is the fixture that actually
      // reaches the clamp the comment above describes. A five-drop would land in
      // sideboard column 5 unclamped and prove less.
      mockHostAdapter.submitPick.mockResolvedValueOnce({
        ...mockView("Drafting"),
        pool: [{ ...card("costly"), cmc: 6 }],
      });

      await expect(useMultiplayerDraftStore.getState().submitPick("costly", "deck"))
        .resolves.toEqual({ status: "acknowledged" });

      const placement = useMultiplayerDraftStore.getState().workspaceState!.placements.costly;
      expect(placement.zone).toBe("deck");
      expect(placement.column).toBe(0);
    });

    // The pod sibling of the solo store's
    // `leaves_a_row_less_hint_on_a_two_row_board_in_the_reconcile_default_row`.
    // `DraftPodPage`'s drop handler passes `request.placementHint` straight to
    // `submitPick`, so the pod path sends the same column-only hint shape a drag
    // produces when it misses the row bands. Without the `placementHint` arm of
    // the exclusion the arriving pass resolves that card's row from the engine
    // classification and the drop lands somewhere the player did not choose.
    it("leaves a row-less hint on a two-row board in the reconcile default row", async () => {
      setArrivingCardBoardPreferences({
        sort: "cmc", order: "none", columnCount: 7, rows: "two", showHeaders: true,
      });
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      capturedHostEventHandler!({ type: "viewUpdated", view: mockView("Drafting") });
      mockHostAdapter.submitPick.mockResolvedValueOnce({
        ...mockView("Drafting"),
        pool: [{ ...card("costly"), cmc: 5, type_line: "Creature — Bear" }],
      });

      await expect(useMultiplayerDraftStore.getState().submitPick("costly", "deck", { column: 2 }))
        .resolves.toEqual({ status: "acknowledged" });

      const placement = useMultiplayerDraftStore.getState().workspaceState!.placements.costly;
      expect(placement.column).toBe(2);
      expect(placement.row).toBe(0);
    });

    it("ignores selection replacement while pick interaction is locked", () => {
      useMultiplayerDraftStore.setState({ selectedCard: "prior", pickInteractionLocked: true });

      useMultiplayerDraftStore.getState().selectCard("replacement");
      expect(useMultiplayerDraftStore.getState().selectedCard).toBe("prior");

      useMultiplayerDraftStore.setState({ pickInteractionLocked: false });
      useMultiplayerDraftStore.getState().selectCard("replacement");
      expect(useMultiplayerDraftStore.getState().selectedCard).toBe("replacement");
    });

    it("autoPickCard submits from the visible pack without manual selection", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });

      capturedHostEventHandler!({
        type: "viewUpdated",
        view: {
          ...mockView("Drafting"),
          current_pack: [
            {
              instance_id: "card-123",
              name: "Lightning Bolt",
              set_code: "tst",
              collector_number: "1",
              rarity: "common",
              colors: ["R"],
              cmc: 1,
              type_line: "Instant",
            },
          ],
          // Premier (CR 905.1a): one card per pick step. Paired with the real
          // pack above, exactly as `filter_for_player` publishes the two.
          required_pick_count: 1,
        },
      });
      mockHostAdapter.submitPick.mockResolvedValueOnce({
        ...mockView("Drafting"),
        pool: [card("card-123", "Lightning Bolt")],
      });

      await useMultiplayerDraftStore.getState().autoPickCard({
        "card-123": { column: 3, row: 1 },
      });

      expect(mockHostAdapter.submitPick).toHaveBeenCalledWith(["card-123"]);
      expect(useMultiplayerDraftStore.getState().workspaceState?.placements["card-123"])
        .toMatchObject({ zone: "sideboard", column: 3, row: 1 });
    });

    // The pod twin of the solo store's
    // `leaves_a_row_less_auto_pick_hint_on_a_two_row_board_in_the_reconcile_default_row`.
    // Pins the `auto-pick` arm of `ownPlacement`, which filters per id on
    // `placementHints?.[id] !== undefined`: a hint naming only a column must
    // still keep the arriving pass off that card's row.
    it("leaves a row-less auto-pick hint on a two-row board in the reconcile default row", async () => {
      setArrivingCardBoardPreferences({
        sort: "cmc", order: "none", columnCount: 7, rows: "two", showHeaders: true,
      });
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      const picked = { ...card("costly"), cmc: 5, type_line: "Creature — Bear" };
      capturedHostEventHandler!({
        type: "viewUpdated",
        // `required_pick_count` drives `chooseAutoPickCards`, which slices the
        // scored pack to that length — left at `mockView`'s 0 the auto-pick
        // selects nothing and never reaches the adapter.
        view: {
          ...mockView("Drafting"), pool: [], current_pack: [picked], required_pick_count: 1,
        },
      });
      mockHostAdapter.submitPick.mockResolvedValueOnce({
        ...mockView("Drafting"),
        pool: [picked],
      });

      await useMultiplayerDraftStore.getState().autoPickCard({ costly: { column: 2 } });

      const placement = useMultiplayerDraftStore.getState().workspaceState!.placements.costly;
      expect(placement.column).toBe(2);
      expect(placement.row).toBe(0);
    });

    // The other direction of the same arm: an auto-pick carrying NO hint for a
    // card has no placement decision of its own, so the arriving pass must sort
    // it rather than leave it at reconcile's column 0.
    it("sorts an auto-picked card that carries no hint of its own", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      const picked = { ...card("costly"), cmc: 5 };
      capturedHostEventHandler!({
        type: "viewUpdated",
        // `required_pick_count` drives `chooseAutoPickCards`, which slices the
        // scored pack to that length — left at `mockView`'s 0 the auto-pick
        // selects nothing and never reaches the adapter.
        view: {
          ...mockView("Drafting"), pool: [], current_pack: [picked], required_pick_count: 1,
        },
      });
      mockHostAdapter.submitPick.mockResolvedValueOnce({
        ...mockView("Drafting"),
        pool: [picked],
      });

      await useMultiplayerDraftStore.getState().autoPickCard();

      expect(useMultiplayerDraftStore.getState().workspaceState!.placements.costly.column)
        .toBe(5);
    });

    it("applies_each_multi-card_auto-pick_placement_hint_to_its_own_card", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { set_pool_json: "{}" } },
        kind: "CommanderDraft",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });

      const first = card("auto-first", "First");
      const second = card("auto-second", "Second");
      const firstTarget = card("auto-first-target", "First target");
      const secondTarget = card("auto-second-target", "Second target");
      capturedHostEventHandler!({
        type: "viewUpdated",
        view: {
          ...mockView("Drafting"),
          kind: "CommanderDraft",
          pool: [firstTarget, secondTarget],
          current_pack: [first, second],
          required_pick_count: 2,
        },
      });
      useMultiplayerDraftStore.getState().setWorkspacePlacement("auto-first-target", {
        zone: "sideboard", column: 0, row: 0, order: 0,
      });
      useMultiplayerDraftStore.getState().setWorkspacePlacement("auto-second-target", {
        zone: "sideboard", column: 4, row: 1, order: 0,
      });
      mockHostAdapter.submitPick.mockResolvedValueOnce({
        ...mockView("Drafting"),
        kind: "CommanderDraft",
        pool: [firstTarget, secondTarget, first, second],
      });

      await useMultiplayerDraftStore.getState().autoPickCard({
        "auto-first": { column: 0, row: 0 },
        "auto-second": { column: 4, row: 1 },
      });

      const placements = useMultiplayerDraftStore.getState().workspaceState?.placements;
      expect(placements?.["auto-first-target"]).toEqual({ zone: "sideboard", column: 0, row: 0, order: 0 });
      expect(placements?.["auto-first"]).toEqual({ zone: "sideboard", column: 0, row: 0, order: 1 });
      expect(placements?.["auto-second-target"]).toEqual({ zone: "sideboard", column: 4, row: 1, order: 0 });
      expect(placements?.["auto-second"]).toEqual({ zone: "sideboard", column: 4, row: 1, order: 1 });
    });

    it("admits only published additions and counts Commander grants independently of drafted copies", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { set_pool_json: "{}" } }, kind: "CommanderDraft",
        podSize: 8, hostDisplayName: "Host", tournamentFormat: "Swiss", podPolicy: "Competitive",
      });
      const piper = "The Prismatic Piper";
      capturedHostEventHandler!({ type: "viewUpdated", view: {
        ...mockView("Deckbuilding"), kind: "CommanderDraft", commanders_required: 1,
        pool: [card("drafted-grant-name", piper), card("drafted-wastes", "Wastes")],
        addable_cards: ["Plains"], grantable_commander_fillers: [{ card_name: piper, max_copies: 2 }],
      } });
      const store = useMultiplayerDraftStore.getState();
      const before = store.workspaceState;
      mockHostAdapter.updateWorkspace.mockClear();
      store.addBasicLand("Wastes");
      expect(useMultiplayerDraftStore.getState().workspaceState).toBe(before);
      expect(mockHostAdapter.updateWorkspace).not.toHaveBeenCalled();
      store.addBasicLand("Plains");
      store.addBasicLand(piper);
      store.addBasicLand(piper);
      const accepted = useMultiplayerDraftStore.getState().workspaceState!;
      expect(accepted.placements["drafted-grant-name"].zone).toBe("sideboard");
      expect(accepted.virtualBasics.map(({ name }) => name)).toEqual(["Plains", piper, piper]);
      const publications = mockHostAdapter.updateWorkspace.mock.calls.length;
      expect(publications).toBe(3);
      store.addBasicLand(piper);
      expect(useMultiplayerDraftStore.getState().workspaceState).toBe(accepted);
      expect(mockHostAdapter.updateWorkspace).toHaveBeenCalledTimes(publications);
    });

    it("waits_for_guest_acknowledgement_before_committing_the_pick", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });
      capturedGuestEventHandler!({ type: "workspaceRestored", workspaceState: null });
      const target = card("guest-target");
      capturedGuestEventHandler!({ type: "viewUpdated", view: { ...mockView("Drafting"), pool: [target] } });
      useMultiplayerDraftStore.getState().setWorkspacePlacement("guest-target", {
        zone: "sideboard", column: 3, row: 1, order: 0,
      });
      mockGuestAdapter.updateWorkspace.mockClear();

      const outcome = useMultiplayerDraftStore.getState().submitPick("guest-card", "sideboard", { column: 3, row: 1 });
      await Promise.resolve();
      expect(useMultiplayerDraftStore.getState().pickInteractionLocked).toBe(true);
      expect(useMultiplayerDraftStore.getState().selectedCard).toBeNull();
      expect(useMultiplayerDraftStore.getState().workspaceState?.placements["guest-card"]).toBeUndefined();
      expect(useMultiplayerDraftStore.getState().workspaceState?.placements["guest-target"])
        .toEqual({ zone: "sideboard", column: 3, row: 1, order: 0 });

      capturedGuestEventHandler!({
        type: "pickAcknowledged",
        view: { ...mockView("Drafting"), pool: [target, card("guest-card")] },
      });

      await expect(outcome).resolves.toEqual({ status: "acknowledged" });
      expect(useMultiplayerDraftStore.getState().workspaceState?.placements["guest-target"])
        .toEqual({ zone: "sideboard", column: 3, row: 1, order: 0 });
      expect(useMultiplayerDraftStore.getState().workspaceState?.placements["guest-card"])
        .toEqual({ zone: "sideboard", column: 3, row: 1, order: 1 });
      expect(mockGuestAdapter.updateWorkspace).toHaveBeenCalledTimes(1);
    });

    it("settles_a_real_guest_pick_as_adapter_rejected_on_typed_terminal_incompatibility", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });
      capturedGuestEventHandler!({ type: "workspaceRestored", workspaceState: null });
      capturedGuestEventHandler!({ type: "viewUpdated", view: mockView("Drafting") });

      const rejected = useMultiplayerDraftStore.getState().submitPick("guest-card");
      await Promise.resolve();
      expect(useMultiplayerDraftStore.getState().pickInteractionLocked).toBe(true);

      // The typed outcome releases the pending pick even though retirement
      // stops delivery of the adapter's subsequent ordinary error event.
      capturedGuestEventHandler!({
        type: "reconnectFailed",
        failure: { kind: "incompatible", message: "Draft27 cannot accept FIFO delivery" },
      });
      expect(useMultiplayerDraftStore.getState()).toMatchObject({
        pendingPickIntent: null,
        pickInteractionLocked: false,
        guestRecoveryFailure: {
          kind: "incompatible",
          message: "Draft27 cannot accept FIFO delivery",
        },
      });
      await expect(rejected).resolves.toEqual({ status: "rejected", reason: "adapter" });

      // A fresh admitted owner still settles picks through their normal ACK.
      await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "ABCDE", displayName: "Alice" });
      capturedGuestEventHandler!({ type: "workspaceRestored", workspaceState: null });
      capturedGuestEventHandler!({ type: "viewUpdated", view: mockView("Drafting") });
      const acknowledged = useMultiplayerDraftStore.getState().submitPick("guest-card");
      await Promise.resolve();
      capturedGuestEventHandler!({
        type: "pickAcknowledged",
        view: { ...mockView("Drafting"), pool: [card("guest-card")] },
      });
      await expect(acknowledged).resolves.toEqual({ status: "acknowledged" });
    });

    it("rejects_a_pick_acknowledgement_with_an_unrelated_extra_addition", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { set_pool_json: "{}" } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      capturedHostEventHandler!({ type: "viewUpdated", view: mockView("Drafting") });
      mockHostAdapter.updateWorkspace.mockClear();
      mockHostAdapter.submitPick.mockResolvedValueOnce({
        ...mockView("Drafting"),
        pool: [card("requested"), card("unrelated")],
      });

      await expect(useMultiplayerDraftStore.getState().submitPick("requested"))
        .resolves.toEqual({ status: "rejected", reason: "unacknowledged" });
      expect(mockHostAdapter.submitPick).toHaveBeenCalledWith(["requested"]);
      expect(mockHostAdapter.updateWorkspace).not.toHaveBeenCalled();
      expect(useMultiplayerDraftStore.getState().workspaceState?.placements).toEqual({});
    });

    it("publishes_each_virtual_basic_addition_and_removal_once", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { set_pool_json: "{}" } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      capturedHostEventHandler!({ type: "viewUpdated", view: mockView("Deckbuilding") });
      mockHostAdapter.updateWorkspace.mockClear();

      useMultiplayerDraftStore.getState().addBasicLand("Island");
      expect(mockHostAdapter.updateWorkspace).toHaveBeenCalledTimes(1);
      expect(useMultiplayerDraftStore.getState().workspaceState?.virtualBasics).toHaveLength(1);
      useMultiplayerDraftStore.getState().removeBasicLand("Island");
      expect(mockHostAdapter.updateWorkspace).toHaveBeenCalledTimes(2);
      expect(useMultiplayerDraftStore.getState().workspaceState?.virtualBasics).toEqual([]);
    });

    it("replaces only canonical virtual basics with a sorted host suggestion", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { set_pool_json: "{}" } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      const deckbuildingView = { ...mockView("Deckbuilding"), pool: [card("spell", "Spell")] };
      capturedHostEventHandler!({
        type: "workspaceRestored",
        workspaceState: {
          schemaVersion: 1,
          placements: {
            spell: { zone: "deck", row: 0, column: 0, order: 0 },
            island: { zone: "deck", row: 0, column: 1, order: 0 },
            custom: { zone: "deck", row: 0, column: 2, order: 0 },
          },
          virtualBasics: [
            { instanceId: "island", name: "Island" },
            { instanceId: "custom", name: "Custom Basin" },
          ],
        },
      });
      capturedHostEventHandler!({ type: "viewUpdated", view: deckbuildingView });
      mockHostAdapter.updateWorkspace.mockClear();
      mockHostAdapter.suggestLands.mockResolvedValueOnce({ Mountain: 2, Island: 1, Unknown: 99 });

      await useMultiplayerDraftStore.getState().autoSuggestLands();

      const workspace = useMultiplayerDraftStore.getState().workspaceState!;
      expect(mockHostAdapter.suggestLands).toHaveBeenCalledOnce();
      expect(mockHostAdapter.updateWorkspace).toHaveBeenCalledOnce();
      expect(workspace.placements.spell?.zone).toBe("deck");
      // The unchanged Island keeps its identity; the custom addition stays;
      // only the new Mountains are materialized, in name order.
      expect(workspace.virtualBasics.map((basic) => basic.name)).toEqual([
        "Island", "Custom Basin", "Mountain", "Mountain",
      ]);
      expect(workspace.virtualBasics[0].instanceId).toBe("island");
    });

    // R11 seam: a guest's restored legacy workspace is repaired by the
    // ENGINE's answer -- whatever it names -- and published once.
    it("publishes the engine's repair of a restored guest workspace exactly once", async () => {
      workspacePolicyCourier.answer = (request) => ({
        addable: [],
        remaining_materialization: 1000 - request.virtual_copies.length,
        virtual_deck_only_ids: [],
        // An ordinary Island in the Deck: no client rule would remove it.
        remove_virtual_ids: ["island"],
      });
      try {
        await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "ABCDE", displayName: "Guest" });
        const deck = { zone: "deck", row: 0, column: 0, order: 0 } as const;
        capturedGuestEventHandler!({
          type: "workspaceRestored",
          workspaceState: {
            schemaVersion: 1,
            placements: { spell: deck, island: { ...deck, order: 1 }, kept: { ...deck, order: 2 } },
            virtualBasics: [{ instanceId: "island", name: "Island" }, { instanceId: "kept", name: "Plains" }],
          },
        });
        mockGuestAdapter.updateWorkspace.mockClear();
        workspacePolicyCourier.requests.length = 0;
        const deckbuilding = { ...mockView("Deckbuilding"), pool: [card("spell", "Spell")] };
        capturedGuestEventHandler!({ type: "viewUpdated", view: deckbuilding });

        expect(workspacePolicyCourier.requests[0]).toMatchObject({
          virtual_copies: [
            { instance_id: "island", name: "Island", zone: "deck" },
            { instance_id: "kept", name: "Plains", zone: "deck" },
          ],
        });
        const workspace = useMultiplayerDraftStore.getState().workspaceState!;
        expect(workspace.virtualBasics).toEqual([{ instanceId: "kept", name: "Plains" }]);
        expect(workspace.placements).not.toHaveProperty("island");
        expect(workspace.placements.spell.zone).toBe("deck");
        expect(mockGuestAdapter.updateWorkspace).toHaveBeenCalledOnce();
        expect(mockGuestAdapter.updateWorkspace).toHaveBeenCalledWith(workspace);

        // The same view again finds nothing to repair: no echo publication.
        workspacePolicyCourier.answer = null;
        capturedGuestEventHandler!({ type: "viewUpdated", view: { ...deckbuilding } });
        expect(mockGuestAdapter.updateWorkspace).toHaveBeenCalledOnce();
      } finally {
        workspacePolicyCourier.answer = null;
      }
    });

    // R4: a CustomOnly cube authorizes Island, not Plains; the guest's and the
    // host's suggestions install only authorized names, keeping custom copies.
    it.each(["host", "guest"] as const)("drops unauthorized suggested names as the %s", async (role) => {
      if (role === "host") {
        await useMultiplayerDraftStore.getState().hostDraft({
          poolInput: { type: "Set", data: { set_pool_json: "{}" } },
          kind: "Premier",
          podSize: 8,
          hostDisplayName: "Host",
          tournamentFormat: "Swiss",
          podPolicy: "Competitive",
        });
      } else {
        await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "ABCDE", displayName: "Guest" });
      }
      const handler = role === "host" ? capturedHostEventHandler! : capturedGuestEventHandler!;
      const adapter = role === "host" ? mockHostAdapter : mockGuestAdapter;
      handler({
        type: "workspaceRestored",
        workspaceState: {
          schemaVersion: 1,
          placements: { ruins: { zone: "deck", row: 0, column: 0, order: 0 } },
          virtualBasics: [{ instanceId: "ruins", name: "Academy Ruins" }],
        },
      });
      handler({ type: "viewUpdated", view: { ...mockView("Deckbuilding"), addable_cards: ["Island", "Academy Ruins"] } });
      adapter.updateWorkspace.mockClear();
      // Review F2: a suggestion naming a basic the event does not authorize
      // (Plains, with no Snow-Covered Plains either) has no replacement for
      // white, so the Deck keeps its lands and nothing is published.
      const before = useMultiplayerDraftStore.getState().workspaceState;
      adapter.suggestLands.mockResolvedValueOnce({ Plains: 7, Island: 9 });
      await useMultiplayerDraftStore.getState().autoSuggestLands();
      expect(useMultiplayerDraftStore.getState().workspaceState).toBe(before);
      expect(adapter.updateWorkspace).not.toHaveBeenCalled();

      // The suggester resolves against the event's authority, so it names only
      // authorized sources; those install.
      adapter.suggestLands.mockResolvedValueOnce({ Island: 9 });
      await useMultiplayerDraftStore.getState().autoSuggestLands();

      const names = useMultiplayerDraftStore.getState().workspaceState!.virtualBasics.map(({ name }) => name);
      expect(adapter.suggestLands).toHaveBeenCalledTimes(2);
      expect(names).not.toContain("Plains");
      expect(names.filter((name) => name === "Island")).toHaveLength(9);
      expect(names).toContain("Academy Ruins");
      expect(adapter.updateWorkspace).toHaveBeenCalledOnce();
      const published = (adapter.updateWorkspace.mock.calls as unknown as [DraftWorkspaceState][])[0][0];
      expect(published.virtualBasics.map(({ name }) => name)).not.toContain("Plains");
    });

    // R9: the exact-cap replacement is read on the repaired workspace and
    // published with the repair, once.
    it("publishes a grant replacement together with the repair it needed", async () => {
      const piper = "The Prismatic Piper";
      await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "ABCDE", displayName: "Guest" });
      capturedGuestEventHandler!({ type: "workspaceRestored", workspaceState: null });
      const grantView = {
        ...mockView("Deckbuilding"),
        kind: "CommanderDraft" as const,
        pool: [card("drafted", piper)],
        grantable_commander_fillers: [{ card_name: piper, max_copies: 2 }],
      };
      capturedGuestEventHandler!({ type: "viewUpdated", view: grantView });
      // An unreconciled snapshot, as a legacy store state would hold.
      useMultiplayerDraftStore.setState({
        workspaceState: {
          schemaVersion: 1,
          placements: {
            drafted: { zone: "sideboard", row: 0, column: 0, order: 0 },
            kept: { zone: "deck", row: 0, column: 0, order: 0 },
            displaced: { zone: "sideboard", row: 0, column: 0, order: 1 },
          },
          virtualBasics: [{ instanceId: "kept", name: piper }, { instanceId: "displaced", name: piper }],
        },
      });
      mockGuestAdapter.updateWorkspace.mockClear();

      useMultiplayerDraftStore.getState().addBasicLand(piper);

      const workspace = useMultiplayerDraftStore.getState().workspaceState!;
      const ids = workspace.virtualBasics.map(({ instanceId }) => instanceId);
      expect(ids).toHaveLength(2);
      expect(ids[0]).toBe("kept");
      expect(ids).not.toContain("displaced");
      expect(workspace.placements).not.toHaveProperty("displaced");
      expect(workspace.placements.drafted.zone).toBe("sideboard");
      expect(mockGuestAdapter.updateWorkspace).toHaveBeenCalledOnce();
      expect(mockGuestAdapter.updateWorkspace).toHaveBeenCalledWith(workspace);
      useMultiplayerDraftStore.getState().addBasicLand(piper);
      expect(mockGuestAdapter.updateWorkspace).toHaveBeenCalledOnce();
    });

    it("routes an Auto Lands request through the guest adapter", async () => {
      await useMultiplayerDraftStore.getState().joinDraft({ kind: "new", roomCode: "ABCDE", displayName: "Guest" });
      capturedGuestEventHandler!({ type: "workspaceRestored", workspaceState: null });
      capturedGuestEventHandler!({ type: "viewUpdated", view: mockView("Deckbuilding") });
      mockGuestAdapter.updateWorkspace.mockClear();
      mockGuestAdapter.suggestLands.mockResolvedValueOnce({ Island: 17 });

      await useMultiplayerDraftStore.getState().autoSuggestLands();

      expect(mockGuestAdapter.suggestLands).toHaveBeenCalledOnce();
      expect(mockGuestAdapter.updateWorkspace).toHaveBeenCalledOnce();
    });

    it("ignores a suggestion result after the active view leaves deckbuilding", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { set_pool_json: "{}" } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      capturedHostEventHandler!({ type: "workspaceRestored", workspaceState: null });
      capturedHostEventHandler!({ type: "viewUpdated", view: mockView("Deckbuilding") });
      mockHostAdapter.updateWorkspace.mockClear();
      let resolveSuggestion!: (lands: Record<string, number>) => void;
      mockHostAdapter.suggestLands.mockImplementationOnce(() => new Promise((resolve) => {
        resolveSuggestion = resolve;
      }));

      const suggested = useMultiplayerDraftStore.getState().autoSuggestLands();
      capturedHostEventHandler!({ type: "viewUpdated", view: mockView("Pairing") });
      resolveSuggestion({ Island: 17 });
      await suggested;

      expect(mockHostAdapter.updateWorkspace).not.toHaveBeenCalled();
      expect(useMultiplayerDraftStore.getState().workspaceState?.virtualBasics).toEqual([]);
    });

    it("keeps_local_workspace_after_sync_failure_and_clears_error_on_retry", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { set_pool_json: "{}" } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      capturedHostEventHandler!({ type: "viewUpdated", view: { ...mockView("Deckbuilding"), pool: [card("move-me")] } });
      mockHostAdapter.updateWorkspace.mockClear();
      mockHostAdapter.updateWorkspace.mockRejectedValueOnce(new Error("offline"));

      useMultiplayerDraftStore.getState().setWorkspacePlacement("move-me", {
        zone: "sideboard", row: 0, column: 0, order: 0,
      });
      await vi.waitFor(() => expect(useMultiplayerDraftStore.getState().workspaceSyncError).toBe("offline"));
      expect(useMultiplayerDraftStore.getState().workspaceState?.placements["move-me"]?.zone).toBe("sideboard");

      await useMultiplayerDraftStore.getState().retryWorkspaceSync();
      expect(useMultiplayerDraftStore.getState().workspaceSyncError).toBeNull();
      expect(mockHostAdapter.updateWorkspace).toHaveBeenCalledTimes(2);
    });

    it("ignores_a_stale_failed_publication_after_a_newer_snapshot_succeeds", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { set_pool_json: "{}" } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      capturedHostEventHandler!({ type: "viewUpdated", view: { ...mockView("Deckbuilding"), pool: [card("move-me")] } });
      mockHostAdapter.updateWorkspace.mockClear();
      let rejectOld!: (error: Error) => void;
      mockHostAdapter.updateWorkspace
        .mockImplementationOnce(() => new Promise<void>((_resolve, reject) => { rejectOld = reject; }))
        .mockResolvedValueOnce(undefined);

      useMultiplayerDraftStore.getState().setWorkspacePlacement("move-me", {
        zone: "sideboard", row: 0, column: 0, order: 0,
      });
      useMultiplayerDraftStore.getState().setWorkspacePlacement("move-me", {
        zone: "deck", row: 0, column: 0, order: 0,
      });
      await vi.waitFor(() => expect(mockHostAdapter.updateWorkspace).toHaveBeenCalledTimes(2));
      rejectOld(new Error("stale failure"));
      await Promise.resolve();

      expect(useMultiplayerDraftStore.getState().workspaceSyncError).toBeNull();
      expect(useMultiplayerDraftStore.getState().workspaceState?.placements["move-me"]?.zone).toBe("deck");
    });

  });

  describe("authorized intergame actions", () => {
    it("reports structured rejections without leaking either sideboard or play-draw submission", async () => {
      const launch: DraftMatchLaunch = {
        type: "HumanHost",
        matchId: "action-rejection-match",
        matchRoomCode: "MATCH",
        round: 1,
        localSeat: 0,
        opponentSeat: 1,
        opponentName: "Alice",
        matchHostPeerId: "peer-0",
        deckPayload: {
          player: { main_deck: [], sideboard: [], commander: [] },
          opponent: { main_deck: [], sideboard: [], commander: [] },
          ai_decks: [],
        },
        matchConfig: { match_type: "Bo3" },
        binding: {
          podId: "pod-1", matchId: "action-rejection-match", round: 1,
          sessionKey: "session", lease: "lease", nonce: "nonce",
          revision: 1, matchAuthoritySeat: 0,
        },
      };
      const rejection: ActionRejection = {
        code: "invalid_action",
        disposition: "invalid",
        message: "Engine error: ObjectId(199) cannot change deck partitions",
        related_object_ids: [199],
      };
      const adapter = {
        submitAction: vi.fn()
          .mockRejectedValueOnce(actionRejectionError(rejection))
          .mockRejectedValueOnce(actionRejectionError({
            code: "stale_action",
            disposition: "stale",
            message: "This action is no longer current",
            related_object_ids: [199],
          })),
      } as unknown as EngineAdapter;
      useMultiplayerDraftStore.setState({
        role: "host",
        seatIndex: 0,
        matchPairing: launch,
        matchAdapter: adapter,
      });
      const command = (
        commandId: string,
        payload: DraftIntergameCommand["payload"],
      ): DraftIntergameCommand => ({
        commandId,
        matchId: launch.matchId,
        gameNumber: 2,
        seat: 0,
        payload,
        launchPayload: launch,
        launchDigest: draftIntergameDigest(launch),
        payloadDigest: draftIntergameDigest(payload),
        status: "Authorized",
      });
      const sideboard = command("sideboard-rejection", {
        type: "SubmitSideboard", main: [], sideboard: [],
      });

      await expect(useMultiplayerDraftStore.getState().submitAuthorized(
        sideboard,
        commandAcknowledgement(sideboard),
      )).resolves.toBeUndefined();

      expect(adapter.submitAction).toHaveBeenCalledWith({
        type: "SubmitSideboard",
        data: { main: [], sideboard: [] },
      }, 0);
      expect(useAppNotificationStore.getState().notification).toEqual({
        title: "Action failed",
        description: rejection.message,
      });

      useAppNotificationStore.setState({ notification: null, expiresAt: 0 });
      const playDraw = command("play-draw-stale", { type: "ChoosePlayDraw", playFirst: true });

      await expect(useMultiplayerDraftStore.getState().submitAuthorized(
        playDraw,
        commandAcknowledgement(playDraw),
      )).resolves.toBeUndefined();

      expect(adapter.submitAction).toHaveBeenLastCalledWith({
        type: "ChoosePlayDraw",
        data: { play_first: true },
      }, 0);
      expect(useAppNotificationStore.getState().notification).toBeNull();
    });
  });

  describe("exact draft room recovery", () => {
    function frozenRoom(podId: string, localSeat = 0, opponentSeat = 1) {
      const matchId = "r1-t0";
      const binding = {
        podId, matchId, round: 1, sessionKey: crypto.randomUUID(),
        lease: crypto.randomUUID(), nonce: crypto.randomUUID(), revision: 0,
        matchAuthoritySeat: localSeat,
      };
      const deck = { main_deck: Array<string>(40).fill("Forest"), sideboard: [], commander: [] };
      return {
        type: "HumanHost" as const, matchId, round: 1, localSeat, opponentSeat,
        matchRoomCode: "MATCH", matchHostPeerId: "phase2-MATCH", opponentName: "Opponent",
        matchConfig: { match_type: "Bo1" as const }, binding,
        deckPayload: { player: deck, opponent: deck, ai_decks: [] },
        roomAdmission: {
          binding: {
            route: "OrdinaryLimited" as const, match: binding, roomCode: "MATCH",
            lifetime: crypto.randomUUID(), minimumDeckSize: 40,
            hostEndpoint: { roomId: `draft-endpoint-${crypto.randomUUID()}`, proofKey: crypto.randomUUID() },
            gameToPod: [localSeat, opponentSeat] as [number, number],
            podToGame: { [localSeat]: 0 as const, [opponentSeat]: 1 as const },
          },
          guestVerifier: crypto.randomUUID(),
          registrations: [null, null] as [null, null],
        },
      };
    }

    function retainedHost(launch: ReturnType<typeof frozenRoom>) {
      return {
        gameId: draftMatchGameId(launch), roomCode: launch.matchRoomCode,
        sessionKey: crypto.randomUUID(), useBroker: false, playerTokens: {}, guestDecks: {},
        kickedTokens: [], eliminatedSeats: [], playerCount: 2, hostDeckData: launch.deckPayload,
        gameStarted: true,
        draftRoom: { admission: launch.roomAdmission, recoverUntil: Date.now() + 60_000 },
      };
    }

    /** The board an engine hands a match adapter; its seat modes are the load's saved ones. */
    function matchBoard(seq: number, state: Partial<GameState>): EngineSnapshot {
      return {
        seq,
        state: { waiting_for: { type: "Priority", data: {} }, ...state },
        legalResult: {
          actions: [], autoPassRecommended: false, endContinuousEffectOffers: [],
          manaPaymentShortcutActions: [], spellCosts: {}, legalActionsByObject: {},
        },
      } as unknown as EngineSnapshot;
    }
    /** The base modes the preference sync sent to the match adapter, in order. */
    function modeSends(): Array<string | undefined> {
      return preferenceDispatch.send.mock.calls.flatMap(([action]) => {
        const preference = action as { type?: string; data?: { mode?: string } };
        return preference.type === "SetPriorityPassingMode" ? [preference.data?.mode] : [];
      });
    }
    /** Both hooks the expiry is observed through, mounted together. */
    function renderPreferenceHooks() {
      return renderHook(() => {
        useGameplayPreferencesSync();
        return useEffectivePriorityPassingMode();
      });
    }
    const holdPreference = () => {
      const priorSeq = useGameStore.getState().lastCommittedSeq;
      submissionIo.face.mockResolvedValue(null);
      submissionIo.printings.mockResolvedValue([]);
      submissionIo.bounds.mockResolvedValue(undefined);
      usePreferencesStore.setState({ priorityPassingMode: "Standard" });
      return priorSeq;
    };
    const releasePreference = async (priorSeq: number, cleanupGame: () => Promise<void> | void) => {
      cleanup();
      usePreferencesStore.setState({ priorityPassingMode: "Standard" });
      useMultiplayerStore.getState().setActivePlayerId(null);
      useGameStore.setState({ lastCommittedSeq: priorSeq });
      submissionIo.face.mockReset();
      submissionIo.printings.mockReset();
      submissionIo.bounds.mockReset();
      await cleanupGame();
    };

    it("opens the same table in a second pod and resumes its own checkpoint", async () => {
      submissionIo.face.mockResolvedValue(null);
      submissionIo.bounds.mockResolvedValue(undefined);
      const first = frozenRoom("first-pod");
      const second = frozenRoom("second-pod");
      const firstHost = retainedHost(first);
      const secondHost = retainedHost(second);
      const store = useMultiplayerDraftStore.getState();
      const recover = () => store.recoverDraftMatch(secondHost.gameId, new AbortController().signal);
      const install = async (launch: typeof first) => {
        await enterPodRole("host", launch.binding.podId);
        deliverRoleView("host", mockView("MatchInProgress"));
        capturedHostEventHandler!({ type: "matchStart", launch });
      };
      try {
        await install(first);
        expect(await store.startMatch()).toBe(firstHost.gameId);
        await saveDraftRoomHostStrict({
          ...firstHost, draftRoom: { ...firstHost.draftRoom, closed: true },
        }, () => true);
        store.reset();

        await install(second);
        expect(await store.startMatch()).toBe(secondHost.gameId);
        expect(secondHost.gameId).not.toBe(firstHost.gameId);
        expect((await loadP2PHostSessionStrict(firstHost.gameId))?.draftRoom?.closed).toBe(true);
        expect(vi.mocked(P2PHostAdapter).mock.lastCall?.[10]).toEqual({
          gameId: secondHost.gameId, roomCode: second.matchRoomCode,
          prepareDraftHostDeck: expect.any(Function),
          draftRoomClock: { monotonic: expect.any(Number), wall: expect.any(Number) },
        });

        const checkpoint = (await wasmMatchAdapterMock.adapter.getSnapshot()).state as unknown as GameState;
        await saveDraftRoomHostStrict(secondHost, () => true, checkpoint);
        store.reset();
        await install(second);
        expect(await recover()).toEqual({ status: "started", gameId: secondHost.gameId });
        expect(vi.mocked(P2PHostAdapter).mock.lastCall?.[10]).toEqual({
          gameId: secondHost.gameId, roomCode: second.matchRoomCode,
          prepareDraftHostDeck: expect.any(Function),
          draftRoomClock: { monotonic: expect.any(Number), wall: expect.any(Number) },
        });
      } finally {
        await clearGame(firstHost.gameId);
        await clearGame(secondHost.gameId);
      }
    });

    it("publishes a checkpoint recovered by the host adapter without waiting for roomFull", async () => {
      const launch = frozenRoom("late-start-pod");
      const saved = { ...retainedHost(launch), gameStarted: false };
      const store = useMultiplayerDraftStore.getState();
      await saveDraftRoomHostStrict(saved, () => true);
      try {
        await enterPodRole("host", launch.binding.podId);
        deliverRoleView("host", mockView("MatchInProgress"));
        capturedHostEventHandler!({ type: "matchStart", launch });
        // The adapter acquired the lease and restored the predecessor's start
        // commit, so it returns a resume and emits no pregame readiness event.
        hostRoomFull.mockReturnValueOnce(false);
        const abort = new AbortController();
        const timeout = setTimeout(() => abort.abort(), 500);
        try {
          expect(await store.startMatch(abort.signal)).toBe(saved.gameId);
        } finally {
          clearTimeout(timeout);
        }
        const adapter = vi.mocked(P2PHostAdapter).mock.results.at(-1)?.value;
        expect(adapter.resumeRestoredGameState).toHaveBeenCalledOnce();
        expect(adapter.startPregameGame).not.toHaveBeenCalled();
      } finally {
        await clearGame(saved.gameId);
      }
    });

    it("settles a replayed nonzero pairing from the committed game result with an empty outbox", async () => {
      const launch = frozenRoom("crashed-pod", 2, 3);
      const saved = retainedHost(launch);
      await saveDraftRoomHostStrict(saved, () => true);
      const terminalId = crypto.randomUUID();
      try {
        expect(await commitP2PTerminalResult({
          key: saved.sessionKey, lease: { sessionKey: saved.sessionKey, hostIncarnation: crypto.randomUUID() },
          recipient: 0, revision: 5, terminalId, finalStateCommitment: "sha256:checkpoint",
          display: { winner: 1, reason: "Concede" },
        })).toBe(true);
        expect(await loadDraftSettlementOutbox(launch.binding)).toBeNull();
        await enterPodRole("guest");
        capturedGuestEventHandler!({ type: "reconnected", seatIndex: 2 });
        deliverRoleView("guest", mockView("MatchInProgress"));
        capturedGuestEventHandler!({ type: "matchStart", launch });
        const expected = { binding: launch.binding, receiptId: terminalId, winnerSeat: 3 };
        await vi.waitFor(() => expect(mockGuestAdapter.sendMatchSettlement).toHaveBeenCalledExactlyOnceWith(expected));
        expect(await loadDraftSettlementOutbox(launch.binding)).toEqual(expected);
        expect(await useMultiplayerDraftStore.getState().startMatch()).toBeNull();
        expect(P2PHostAdapter).not.toHaveBeenCalled();
      } finally {
        await clearDraftSettlementOutbox(launch.binding);
        await clearP2PTerminalResult(saved.sessionKey);
        await clearGame(saved.gameId);
      }
    });

    it("adopts the saved return mode of a recovered host board for seat 0", async () => {
      const launch = frozenRoom("return-mode-pod");
      const saved = retainedHost(launch);
      const priorSeq = holdPreference();
      useMultiplayerStore.getState().setActivePlayerId(0);
      wasmMatchAdapterMock.adapter.getSnapshot.mockResolvedValueOnce(matchBoard(priorSeq + 1, {
        priority_passing_modes: { 0: "AutoPass" },
        priority_passing_returns: { 0: "FullControl" },
      }) as never);
      const view = renderPreferenceHooks();
      try {
        await saveDraftRoomHostStrict(saved, () => true);
        await enterPodRole("host", launch.binding.podId);
        deliverRoleView("host", mockView("MatchInProgress"));
        capturedHostEventHandler!({ type: "matchStart", launch });

        expect(await useMultiplayerDraftStore.getState().recoverDraftMatch(
          saved.gameId, new AbortController().signal,
        )).toEqual({ status: "started", gameId: saved.gameId });
        // The saved board holds the load's live Auto-pass until the expiry ends it.
        await waitFor(() => expect(view.result.current).toBe("AutoPass"));
        expect(usePreferencesStore.getState().priorityPassingMode).toBe("FullControl");

        act(() => {
          // The engine ended the Auto-pass at this player's next turn start and
          // gave back the saved base mode. The sync must not now install Standard.
          useGameStore.getState().commitEngineSnapshot(matchBoard(priorSeq + 2, {
            priority_passing_modes: { 0: "FullControl" },
          }), {});
        });
        await waitFor(() => expect(view.result.current).toBe("FullControl"));
        await waitFor(() => expect(modeSends()).toEqual(["FullControl"]));
        expect(modeSends()).not.toContain("Standard");
      } finally {
        await releasePreference(priorSeq, () => clearGame(saved.gameId));
      }
    });

    /** The player changes the mode and changes it back: the value is unchanged. */
    const pickAndRevert = () => {
      const { setPriorityPassingMode } = usePreferencesStore.getState();
      setPriorityPassingMode("SkipLowUseWindows");
      setPriorityPassingMode("Standard");
    };

    it.each([
      ["adopts the saved return mode of a rejoined guest board for its seat", undefined, "FullControl"],
      ["keeps a mode picked again while a guest rejoins", pickAndRevert, "Standard"],
    ] as const)("%s", async (_title, duringRejoin, expected) => {
      const hostRoom = frozenRoom("guest-return-mode-pod");
      const binding = hostRoom.roomAdmission.binding;
      const launch: DraftMatchLaunch = {
        type: "HumanGuest", matchId: hostRoom.matchId, matchRoomCode: hostRoom.matchRoomCode,
        round: hostRoom.round, localSeat: 1, opponentSeat: 0, opponentName: "Host",
        matchHostPeerId: hostRoom.matchHostPeerId, localDeck: hostRoom.deckPayload.player,
        roomAdmission: { binding, credential: crypto.randomUUID() },
        matchConfig: hostRoom.matchConfig, binding: hostRoom.binding,
      };
      const gameId = draftMatchGameId(launch);
      const session: PersistedDraftGuestSession = {
        hostPeerId: launch.matchHostPeerId, draftToken: crypto.randomUUID(), seatIndex: 1,
        draftCode: "ABCDE", roomCode: launch.matchRoomCode, displayName: "Guest",
        timestamp: Date.now(), capabilityId: crypto.randomUUID(),
      };
      const tokenKey = `${session.capabilityId}:${gameId}:${binding.lifetime}`;
      await saveP2PSessionStrict(tokenKey, {
        playerToken: "retained-player-token", playerId: 1,
        authority: { sessionKey: binding.match.sessionKey, hostIncarnation: crypto.randomUUID() },
      });
      // The retained-guest attempt reads the active locator and its own retained
      // capability; that pair is what makes `existing` find the token.
      const locator = {
        roomCode: launch.matchRoomCode, displayName: session.displayName,
        hostPeerId: session.hostPeerId, timestamp: 1,
      };
      guestRecovery.inspect.mockReturnValue({ type: "present", meta: locator, capture: locator });
      guestRecovery.loadSession.mockResolvedValue(session);
      const priorSeq = holdPreference();
      useMultiplayerStore.getState().setActivePlayerId(1);
      useMultiplayerDraftStore.setState({ matchPairing: launch, seatIndex: 1, phase: "pairing" });
      wasmMatchAdapterMock.adapter.getSnapshot.mockImplementationOnce((async () => {
        duringRejoin?.();
        return matchBoard(priorSeq + 1, {
          priority_passing_modes: { 1: "AutoPass" },
          priority_passing_returns: { 1: "FullControl" },
        });
      }) as never);
      const view = renderPreferenceHooks();
      try {
        expect(await useMultiplayerDraftStore.getState().startMatchAttempt(
          new AbortController().signal, { seat: session, source: "retainedGuest" },
        )).toEqual({ status: "started", gameId });
        await waitFor(() => expect(view.result.current).toBe("AutoPass"));
        expect(usePreferencesStore.getState().priorityPassingMode).toBe(expected);

        act(() => {
          useGameStore.getState().commitEngineSnapshot(matchBoard(priorSeq + 2, {
            priority_passing_modes: { 1: "FullControl" },
          }), {});
        });
        await waitFor(() => expect(view.result.current).toBe(expected));
        await waitFor(() => expect(modeSends()).toEqual([expected]));
      } finally {
        guestRecovery.inspect.mockReturnValue({ type: "absent" });
        guestRecovery.loadSession.mockResolvedValue(null);
        await releasePreference(priorSeq, async () => {
          await clearP2PSession(tokenKey);
          await clearGame(gameId);
        });
      }
    });

    it("leaves the preference alone when the host starts a fresh pregame", async () => {
      const launch = frozenRoom("fresh-start-pod");
      const priorSeq = holdPreference();
      hostResume.restored = false;
      useMultiplayerStore.getState().setActivePlayerId(0);
      wasmMatchAdapterMock.adapter.getSnapshot.mockResolvedValueOnce(matchBoard(priorSeq + 1, {
        priority_passing_modes: { 0: "AutoPass" },
        priority_passing_returns: { 0: "FullControl" },
      }) as never);
      const view = renderPreferenceHooks();
      try {
        await enterPodRole("host", launch.binding.podId);
        deliverRoleView("host", mockView("MatchInProgress"));
        capturedHostEventHandler!({ type: "matchStart", launch });

        expect(await useMultiplayerDraftStore.getState().startMatch()).toBe(draftMatchGameId(launch));
        // A fresh pregame is not a load: the saved return mode of a board it
        // never had is not the player's preference.
        await waitFor(() => expect(view.result.current).toBe("AutoPass"));
        expect(usePreferencesStore.getState().priorityPassingMode).toBe("Standard");
      } finally {
        hostResume.restored = true;
        await releasePreference(priorSeq, () => clearGame(draftMatchGameId(launch)));
      }
    });
  });

  describe("owner printing at the 1v1 handover (V9)", () => {
    const catalog: PrintingEntry[] = ["aaa", "bbb", "ccc", "tst"].map((set, index) => ({
      id: set, set, set_name: set, collector_number: `00${index + 1}`,
      released_at: `200${index}-01-01`, border_color: "black", frame_effects: [],
      full_art: false, faces: [],
    }));
    const deck = () => expandParsedDeck(detectAndParseDeck("Deck\n2 Forest\n1 Island\n\nSideboard\n1 Forest"));
    const rows = [
      { section: "main_deck", name: "Forest", count: 2, printing: { set_code: "aaa", collector_number: "001" } },
      { section: "main_deck", name: "Island", count: 1, printing: { set_code: "bbb", collector_number: "002" } },
      { section: "sideboard", name: "Forest", count: 1, printing: { set_code: "aaa", collector_number: "001" } },
    ];

    // The client's configured Promise library predates Promise.withResolvers.
    function held<T>() {
      let resolve!: (value: T) => void;
      const promise = new Promise<T>((done) => { resolve = done; });
      return { promise, resolve };
    }

    function pairing(type: "HumanHost" | "HumanGuest" | "Bot"): DraftMatchLaunch {
      const common = {
        matchId: "owner-art", round: 1, localSeat: 0,
        matchConfig: { match_type: "Bo1" as const },
        binding: {
          podId: "pod", matchId: "owner-art", round: 1, sessionKey: "s", lease: "l",
          nonce: "n", revision: 1, matchAuthoritySeat: 0,
        },
      };
      if (type === "Bot") return {
        ...common, type, botSeat: 1, botName: "Bot",
        deckPayload: { player: deck(), opponent: deck(), ai_decks: [deck()] },
      };
      const human = { ...common, opponentSeat: 1, opponentName: "Other", matchRoomCode: "MATCH", matchHostPeerId: "host" };
      return type === "HumanHost"
        ? { ...human, type, deckPayload: { player: deck(), opponent: deck(), ai_decks: [] } }
        : { ...human, type, localDeck: deck() };
    }

    async function install(type: "HumanHost" | "HumanGuest" | "Bot") {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier", podSize: 8, hostDisplayName: "Host", tournamentFormat: "Swiss", podPolicy: "Competitive",
      });
      const launch = pairing(type);
      useMultiplayerDraftStore.setState({
        matchPairing: launch, phase: "pairing",
        view: { ...mockView("MatchInProgress"), pool: [card("004", "Forest")] },
      });
      return launch;
    }

    function preferences() {
      const chain = { type: "set" as const, setCode: "bbb", label: "B" };
      const pin = { scryfallId: "aaa", setCode: "aaa", collectorNumber: "001" };
      usePreferencesStore.setState({
        artChain: [{ type: "source_printing" }, chain], artOverrides: { Forest: pin },
      });
      return { chain, pin };
    }

    function outgoing(type: "HumanHost" | "HumanGuest" | "Bot") {
      if (type === "HumanHost") return vi.mocked(P2PHostAdapter).mock.calls[0][0];
      if (type === "HumanGuest") return vi.mocked(P2PGuestAdapter).mock.calls[0][0];
      return wasmMatchAdapterMock.adapter.initializeGame.mock.calls[0][0];
    }

    beforeEach(() => {
      submissionIo.face.mockImplementation(async (name: string) => ({ scryfall_oracle_id: name }));
      submissionIo.printings.mockResolvedValue(catalog);
      submissionIo.bounds.mockResolvedValue(undefined);
    });

    it.each(["HumanHost", "HumanGuest", "Bot"] as const)("%s submits frozen owner choices without changing the pairing", async (type) => {
      const launch = await install(type);
      const raw = JSON.stringify(launch);
      const { chain, pin } = preferences();
      const metadata = held<PrintingEntry[]>();
      submissionIo.printings.mockReturnValue(metadata.promise);
      usePreferencesStore.setState({ defaultSleeve: { pattern: "Panel", color: "#171e2a" } });
      const started = useMultiplayerDraftStore.getState().startMatch();
      usePreferencesStore.setState({ defaultSleeve: { pattern: "Slash", color: "#763137" } });
      // Capture must precede even the transport module import, not merely metadata.
      usePreferencesStore.setState({ artChain: [{ type: "set", setCode: "ccc", label: "C" }], artOverrides: {} });
      await vi.waitFor(() => expect(submissionIo.printings).toHaveBeenCalled());
      chain.setCode = "ccc";
      pin.scryfallId = "ccc";
      metadata.resolve(catalog);

      expect(await started).toBe("draft-match-owner-art");
      // The mock handover retains the real adapter payload, including optional AI seats.
      const payload = outgoing(type) as { player: SubmissionDeck; opponent?: SubmissionDeck; ai_decks?: SubmissionDeck[] };
      expect(payload.player.printings, `${type} player owner rows`).toEqual(rows);
      expect(payload.player.sleeve).toEqual({ type: "Pattern", pattern: "Panel", color: "#171e2a" });
      expect(payload.opponent?.sleeve).toBeUndefined();
      expect(payload.ai_decks?.every((deck) => !deck.sleeve) ?? true).toBe(true);
      if (type === "HumanHost" && launch.type === "HumanHost") {
        expect(payload.opponent, "HumanHost guest payload stays name-only").toEqual(launch.deckPayload.opponent);
        expect(payload.opponent).not.toHaveProperty("printings");
      } else if (type === "HumanGuest") {
        expect(Object.keys(payload)).toEqual(["player"]);
      } else {
        expect(payload.opponent?.printings, "Bot opponent owner rows").toEqual(rows);
        expect(payload.ai_decks?.map((seat) => seat.printings), "Bot AI owner rows").toEqual([rows]);
      }
      expect(JSON.stringify(launch), "matchPairing remains name-only").toBe(raw);
      expect(JSON.stringify(useMultiplayerDraftStore.getState().matchPairing)).toBe(raw);
      expect(useMultiplayerDraftStore.getState().matchAdapter).toBe(useGameStore.getState().adapter);
      expect(matchLoopMock.controller.start).toHaveBeenCalledOnce();
      expect(useMultiplayerDraftStore.getState().phase).toBe("matchInProgress");
    });

    it.each(["HumanHost", "HumanGuest", "Bot"] as const)("%s does not infer draft-pool source printing", async (type) => {
      await install(type);
      usePreferencesStore.setState({ artChain: [{ type: "source_printing" }], artOverrides: {} });
      expect(await useMultiplayerDraftStore.getState().startMatch()).toBe("draft-match-owner-art");
      expect(submissionIo.face).toHaveBeenCalledWith("Forest");
      const payload = outgoing(type) as { player: SubmissionDeck };
      expect(payload.player).not.toHaveProperty("printings");
    });

    it.each([
      ["HumanHost", "leave"], ["HumanHost", "reset"],
      ["HumanGuest", "leave"], ["HumanGuest", "reset"],
      ["Bot", "leave"], ["Bot", "reset"],
    ] as const)("%s held preparation then %s never constructs a stale game", async (type, end) => {
      await install(type);
      preferences();
      const metadata = held<PrintingEntry[]>();
      submissionIo.printings.mockReturnValue(metadata.promise);
      const started = useMultiplayerDraftStore.getState().startMatch();
      await vi.waitFor(() => expect(submissionIo.printings).toHaveBeenCalled());
      if (end === "leave") await useMultiplayerDraftStore.getState().leave();
      else useMultiplayerDraftStore.getState().reset();
      metadata.resolve(catalog);
      expect(await started).toBeNull();
      expect(P2PHostAdapter, `${type} cancellation blocks host construction`).not.toHaveBeenCalled();
      expect(P2PGuestAdapter, `${type} cancellation blocks guest construction`).not.toHaveBeenCalled();
      expect(wasmMatchAdapterMock.WasmAdapter, `${type} cancellation blocks WASM construction`).not.toHaveBeenCalled();
      expect(wasmMatchAdapterMock.adapter.initializeGame).not.toHaveBeenCalled();
      if (type === "HumanHost") expect(submissionIo.hostDestroy).toHaveBeenCalledOnce();
      if (type === "HumanGuest") expect(submissionIo.guestDestroy).toHaveBeenCalledOnce();
      expect(useMultiplayerDraftStore.getState().matchAdapter).toBeNull();
      expect(matchLoopMock.controller.start).not.toHaveBeenCalled();
    });

    it("Bot abort after adapter initialization prevents initializeGame", async () => {
      await install("Bot");
      preferences();
      const initialization = held<void>();
      wasmMatchAdapterMock.adapter.initialize.mockReturnValueOnce(initialization.promise);
      const started = useMultiplayerDraftStore.getState().startMatch();
      await vi.waitFor(() => expect(wasmMatchAdapterMock.adapter.initialize).toHaveBeenCalledOnce());
      useMultiplayerDraftStore.getState().reset();
      initialization.resolve();
      expect(await started).toBeNull();
      expect(wasmMatchAdapterMock.adapter.initializeGame, "Bot cancellation blocks initGame").not.toHaveBeenCalled();
      expect(wasmMatchAdapterMock.adapter.dispose).toHaveBeenCalledOnce();
    });
  });

  describe("bot-match concede", () => {
    // A pod match is started from a live pod session.
    beforeEach(async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier", podSize: 8, hostDisplayName: "Host", tournamentFormat: "Swiss", podPolicy: "Competitive",
      });
    });

    it("binds the pod match concession through startMatch and concedes the local game seat", async () => {
      const dispatch = vi.fn(async () => []);
      useGameStore.setState({ dispatch });
      useMultiplayerDraftStore.setState({
        matchPairing: {
          type: "Bot",
          matchId: "bot-match-1",
          round: 1,
          localSeat: 0,
          botSeat: 4,
          botName: "Chandra",
          deckPayload: {
            player: { main_deck: [], sideboard: [], commander: [] },
            opponent: { main_deck: [], sideboard: [], commander: [] },
            ai_decks: [],
          },
          matchConfig: { match_type: "Bo1" },
          binding: {
            podId: "draft-1", matchId: "bot-match-1", round: 1,
            sessionKey: "session-1", lease: "lease-1", nonce: "nonce-1",
            revision: 0, matchAuthoritySeat: 0,
          },
        },
      });

      await expect(useMultiplayerDraftStore.getState().startMatch()).resolves.toBe("draft-match-bot-match-1");

      expect(wasmMatchAdapterMock.adapter.supportsMatchConcede).toBe(true);
      wasmMatchAdapterMock.adapter.sendMatchConcede?.();
      expect(dispatch).toHaveBeenCalledWith({ type: "Concede", data: { player_id: 0 } });
    });

    it("bot arm: leave() while initializeGame is parked disposes the adapter and publishes nothing", async () => {
      useGameStore.setState({ dispatch: vi.fn(async () => []) });
      useMultiplayerDraftStore.setState({
        matchPairing: {
          type: "Bot", matchId: "bot-match-1", round: 1, localSeat: 0, botSeat: 4, botName: "Chandra",
          deckPayload: { player: { main_deck: [], sideboard: [], commander: [] }, opponent: { main_deck: [], sideboard: [], commander: [] }, ai_decks: [] },
          matchConfig: { match_type: "Bo1" },
          binding: {
            podId: "draft-1", matchId: "bot-match-1", round: 1,
            sessionKey: "session-1", lease: "lease-1", nonce: "nonce-1",
            revision: 0, matchAuthoritySeat: 0,
          },
        },
      });
      let open!: () => void;
      const gate = new Promise<void>((resolve) => { open = resolve; });
      wasmMatchAdapterMock.adapter.initializeGame.mockImplementationOnce(async () => { await gate; return { log_entries: [] }; });
      const start = useMultiplayerDraftStore.getState().startMatch();
      await vi.waitFor(() => expect(wasmMatchAdapterMock.adapter.initializeGame).toHaveBeenCalledOnce());
      await useMultiplayerDraftStore.getState().leave();
      open();
      expect(await start).toBeNull();
      expect(useMultiplayerDraftStore.getState().matchAdapter).toBeNull();
      expect(wasmMatchAdapterMock.adapter.dispose).toHaveBeenCalledOnce();
    });
  });

  describe("leave", () => {
    it("resets state to initial", async () => {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Premier",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });

      capturedHostEventHandler!({ type: "roomCreated", roomCode: "XYZAB" });

      await useMultiplayerDraftStore.getState().leave();

      const state = useMultiplayerDraftStore.getState();
      expect(state.role).toBeNull();
      expect(state.phase).toBe("idle");
      expect(state.roomCode).toBeNull();
    });
  });

  // ── Bo3 intergame overlay lifetime ───────────────────────────────────
  //
  // The overlay is no longer a `MultiplayerDraftPhase` member. `draftPodScreen`
  // derives it from two live store fields, so a status writer cannot clobber it
  // (conjunct 1 stays true) and a prompt clear releases it (conjunct 2).
  //
  // Production precondition, reproduced by every fixture below: the phase is
  // ALREADY `matchInProgress` when a prompt arrives — the host writes it in
  // `startMatch` before the match adapter that emits the prompt exists, and the
  // guest writes it on `matchStart`. That is why the three enter sites write no
  // `phase` at all.
  describe("intergame overlay lifetime", () => {
    const SIDEBOARD_PROMPT = {
      type: "bo3SideboardPrompt",
      matchId: "bo3-1",
      gameNumber: 2,
      score: { p0_wins: 1, p1_wins: 0, draws: 0 },
      loserSeat: 1,
      timerMs: 60_000,
    };

    async function hostInMatch(): Promise<void> {
      await useMultiplayerDraftStore.getState().hostDraft({
        poolInput: { type: "Set", data: { pools: [{ code: "TST" }], sequence: ["TST"] } },
        kind: "Traditional",
        podSize: 8,
        hostDisplayName: "Host",
        tournamentFormat: "Swiss",
        podPolicy: "Competitive",
      });
      capturedHostEventHandler!({ type: "statusChanged", status: "matchInProgress" });
    }

    async function guestInMatch(): Promise<void> {
      await useMultiplayerDraftStore.getState().joinDraft({
        kind: "new",
        roomCode: "ABCDE",
        displayName: "Alice",
      });
      capturedGuestEventHandler!({ type: "statusChanged", status: "matchInProgress" });
    }

    async function enterOverlay(role: "host" | "guest"): Promise<void> {
      if (role === "host") {
        await hostInMatch();
        capturedHostEventHandler!(SIDEBOARD_PROMPT);
      } else {
        await guestInMatch();
        capturedGuestEventHandler!(SIDEBOARD_PROMPT);
      }
    }

    // S1 — the five status writers cannot clobber the overlay (host arms).
    it("holds the overlay across every host status write", async () => {
      await enterOverlay("host");

      // Reach-guard: the fixture really is in the intergame window.
      expect(useMultiplayerDraftStore.getState().sideboardPrompt).not.toBeNull();
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");

      // The nesting that licenses keying the screen on `sideboardPrompt` alone:
      // `bo3ChoosePlayDraw` sets `playDrawPrompt` and leaves `sideboardPrompt`
      // set, so a `playDrawPrompt` disjunct would be unreachable.
      capturedHostEventHandler!({
        type: "bo3ChoosePlayDraw",
        matchId: "bo3-1",
        gameNumber: 2,
        score: { p0_wins: 1, p1_wins: 0, draws: 0 },
        timerMs: 10_000,
      });
      expect(useMultiplayerDraftStore.getState().sideboardPrompt).not.toBeNull();
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");

      // The rule these rows pin — "a status write cannot clobber the overlay" —
      // is enforced by `tsc`, not by a runtime line, so restoring the BASE
      // clobber leaves S1 and S2 GREEN: the assertion is on the SCREEN, which
      // `draftPodScreen` re-derives from the still-live `sideboardPrompt`
      // regardless of what the clobber did to `phase`. (Measured.)
      // REVERT-FAILING, unique to S1+S2: add `sideboardPrompt: null` to both
      // `bo3ChoosePlayDraw` arms — that breaks the nesting invariant asserted
      // just above, which is what licenses keying the screen on one field.
      capturedHostEventHandler!({ type: "viewUpdated", view: mockView("MatchInProgress") });
      expect(useMultiplayerDraftStore.getState().phase).toBe("matchInProgress");
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");

      capturedHostEventHandler!({ type: "statusChanged", status: "matchInProgress" });
      expect(useMultiplayerDraftStore.getState().phase).toBe("matchInProgress");
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");

      capturedHostEventHandler!({ type: "draftStarted", view: mockView("MatchInProgress") });
      expect(useMultiplayerDraftStore.getState().phase).toBe("matchInProgress");
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");
    });

    // S2 — the same statement on the guest handler, which is a physically
    // separate switch a per-site guard would have had to be remembered in twice.
    // Shares S1's killer (see the annotation there); the guest `bo3ChoosePlayDraw`
    // arm is the half of it this row covers.
    it("holds the overlay across every guest status write", async () => {
      await enterOverlay("guest");

      expect(useMultiplayerDraftStore.getState().sideboardPrompt).not.toBeNull();
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");

      capturedGuestEventHandler!({
        type: "bo3ChoosePlayDraw",
        matchId: "bo3-1",
        gameNumber: 2,
        score: { p0_wins: 1, p1_wins: 0, draws: 0 },
        timerMs: 10_000,
      });
      expect(useMultiplayerDraftStore.getState().sideboardPrompt).not.toBeNull();
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");

      capturedGuestEventHandler!({ type: "viewUpdated", view: mockView("MatchInProgress") });
      expect(useMultiplayerDraftStore.getState().phase).toBe("matchInProgress");
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");

      capturedGuestEventHandler!({ type: "statusChanged", status: "matchInProgress" });
      expect(useMultiplayerDraftStore.getState().phase).toBe("matchInProgress");
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");
    });

    // S3 — the multi-authority hostile fixture: a live prompt (authority 2 says
    // "overlay") against a session that has moved on (authority 1 says
    // "tournament over" / "kicked" / "host left" / "abandoned"). Conjunct 1 wins,
    // and the prompt is asserted STILL set so the release is attributable to it.
    it.each<[string, "host" | "guest", () => void, DraftPodScreen]>([
      [
        "host viewUpdated(Complete)",
        "host",
        () => capturedHostEventHandler!({ type: "viewUpdated", view: mockView("Complete") }),
        "complete",
      ],
      [
        "host viewUpdated(Abandoned)",
        "host",
        () => capturedHostEventHandler!({ type: "viewUpdated", view: mockView("Abandoned") }),
        "error",
      ],
      [
        "guest kicked",
        "guest",
        () => capturedGuestEventHandler!({ type: "kicked", reason: "AFK" }),
        "kicked",
      ],
      [
        "guest hostLeft",
        "guest",
        () => capturedGuestEventHandler!({ type: "hostLeft", reason: "Host left the draft" }),
        "hostLeft",
      ],
    ])("releases the overlay when the pod session moves on: %s", async (_name, role, deliver, expected) => {
      await enterOverlay(role);
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");

      deliver();

      const state = useMultiplayerDraftStore.getState();
      // REVERT-FAILING: delete `state.phase === "matchInProgress" &&` from
      // `draftPodScreen` and this row answers `"betweenGames"` instead.
      expect(state.sideboardPrompt).not.toBeNull();
      expect(draftPodScreen(state)).toBe(expected);
    });

    // S4 — conjunct 2: the next Bo3 game releases the overlay, and does so
    // WITHOUT a phase move (asserted), so the release is the prompt clear.
    it.each<[string, "host" | "guest", () => void]>([
      [
        "host bo3GameStarted",
        "host",
        () => capturedHostEventHandler!({ type: "bo3GameStarted", matchId: "bo3-1", gameNumber: 2 }),
      ],
      [
        "host bo3GameStart",
        "host",
        () =>
          capturedHostEventHandler!({
            type: "bo3GameStart",
            matchId: "bo3-1",
            gameNumber: 2,
            firstPlayerSeat: 0,
          }),
      ],
      [
        "guest bo3GameStart",
        "guest",
        () =>
          capturedGuestEventHandler!({
            type: "bo3GameStart",
            matchId: "bo3-1",
            gameNumber: 2,
            firstPlayerSeat: 0,
          }),
      ],
    ])("releases the overlay when the next Bo3 game starts: %s", async (_name, role, deliver) => {
      await enterOverlay(role);
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");

      deliver();

      const state = useMultiplayerDraftStore.getState();
      // REVERT-FAILING: drop this arm's `sideboardPrompt: null` write and the
      // screen stays `"betweenGames"` forever.
      expect(state.sideboardPrompt).toBeNull();
      expect(state.playDrawPrompt).toBeNull();
      expect(state.phase).toBe("matchInProgress");
      expect(draftPodScreen(state)).toBe("matchInProgress");
    });

    // S5 — the pre-existing `roundComplete` stranding is released for free.
    // `disposeMatchAdapter` clears both prompts and writes no `phase`, so at BASE
    // the overlay's phase survived its own data.
    it("releases the overlay when roundComplete disposes the match adapter", async () => {
      await enterOverlay("host");
      useMultiplayerDraftStore.setState({ matchAdapter: { dispose() {} } });

      // Reach-guard: `disposeMatchAdapter`'s clearing `set` is inside
      // `if (state.matchAdapter)`, so without an adapter this row would measure
      // the early return instead.
      expect(useMultiplayerDraftStore.getState().matchAdapter).not.toBeNull();
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");

      capturedHostEventHandler!({ type: "roundComplete" });

      const state = useMultiplayerDraftStore.getState();
      // REVERT-FAILING: drop `sideboardPrompt: null` from `disposeMatchAdapter`.
      expect(state.sideboardPrompt).toBeNull();
      expect(state.playDrawPrompt).toBeNull();
      expect(state.phase).toBe("matchInProgress");
      expect(draftPodScreen(state)).toBe("matchInProgress");
    });

    // S6 — error lifetime at the overlay ENTER. Entering is not a phase
    // transition any more, so an unread error survives it; a real boundary still
    // retires it.
    it("keeps an unread error across the overlay enter and retires it at the real boundary", async () => {
      await hostInMatch();
      capturedHostEventHandler!({ type: "error", message: "boom" });

      // Reach-guard: the error is live and the phase is settled BEFORE the enter.
      expect(useMultiplayerDraftStore.getState().error).toBe("boom");
      expect(useMultiplayerDraftStore.getState().phase).toBe("matchInProgress");

      capturedHostEventHandler!(SIDEBOARD_PROMPT);

      // (i) REVERT-FAILING: re-add `phase: "betweenGames"` at the host enter site
      // and this clears — the enter was counted as a phase change at BASE.
      expect(useMultiplayerDraftStore.getState().error).toBe("boom");
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");

      // (ii) The paired positive: `clearErrorOnPhaseChange` still fires at a real
      // phase boundary. Note `sideboardPrompt` is still set here, so this row also
      // reddens if conjunct 1 is deleted from `draftPodScreen`.
      capturedHostEventHandler!({ type: "viewUpdated", view: mockView("RoundComplete") });
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("roundComplete");
      expect(useMultiplayerDraftStore.getState().error).toBeNull();
    });

    // S7 — accepted delta, pinned: the Bo3 game BOUNDARY no longer retires an
    // unread error, because `bo3GameStarted` writes a phase equal to the current
    // one. At BASE this was a `betweenGames → matchInProgress` transition.
    it("keeps an unread error across the Bo3 game boundary", async () => {
      await hostInMatch();
      capturedHostEventHandler!({ type: "error", message: "boom" });
      capturedHostEventHandler!(SIDEBOARD_PROMPT);

      // Reach-guards.
      expect(useMultiplayerDraftStore.getState().error).toBe("boom");
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");

      capturedHostEventHandler!({ type: "bo3GameStarted", matchId: "bo3-1", gameNumber: 2 });

      // PINNING: an equal-phase write must not retire an unread error. Drop the
      // `next.phase === state.phase` disjunct in `clearErrorOnPhaseChange` and
      // this goes red.
      expect(useMultiplayerDraftStore.getState().error).toBe("boom");
      expect(useMultiplayerDraftStore.getState().phase).toBe("matchInProgress");
    });

    // S8 — the same proposition at the entry point #7705's doc block names: a
    // `viewUpdated` broadcast DURING the window (a seat dropping mid-window is
    // enough). At BASE the broadcast flipped the phase off `betweenGames` and
    // took the banner with it.
    it("keeps an unread error across a status broadcast during the window", async () => {
      await hostInMatch();
      capturedHostEventHandler!(SIDEBOARD_PROMPT);
      capturedHostEventHandler!({ type: "error", message: "boom" });

      // Reach-guards.
      expect(useMultiplayerDraftStore.getState().error).toBe("boom");
      expect(draftPodScreen(useMultiplayerDraftStore.getState())).toBe("betweenGames");

      capturedHostEventHandler!({ type: "viewUpdated", view: mockView("MatchInProgress") });

      const state = useMultiplayerDraftStore.getState();
      // PINNING, and the overlay is asserted intact so the row cannot pass by
      // having destroyed it.
      expect(state.error).toBe("boom");
      expect(state.phase).toBe("matchInProgress");
      expect(draftPodScreen(state)).toBe("betweenGames");
    });

    // S9 — pins the safety property that a dismissable overlay depends on:
    // dismissing it routes the page back to the in-match view, whose
    // `startMatch` button is therefore reachable mid-window.
    //
    // Nothing at that call site guards it. The property is structural, in the
    // store: `matchAdapter` is written to `null` in exactly two places —
    // `disposeMatchAdapter`, whose single `set()` also nulls `matchPairing`,
    // `sideboardPrompt` and `playDrawPrompt`, and `initialState`, where the
    // prompts are null too. So a live prompt implies a live adapter, and
    // `startMatch`'s `if (matchAdapter) return gameId` short-circuits ahead of
    // every branch that could build a second adapter or send a start request.
    // The one state with `matchPairing` live and `matchAdapter` null is the
    // window before the adapter is first built, where no prompt exists.
    //
    // Two reviewers have now read this seam as a live hazard, so the
    // short-circuit is load-bearing documentation as much as code — pin it.
    it("starts no second match while a match adapter is live", async () => {
      await enterOverlay("host");
      const matchPairing: DraftMatchLaunch = {
        type: "HumanHost",
        matchId: "bo3-1",
        matchRoomCode: "MATCH",
        round: 1,
        localSeat: 0,
        opponentSeat: 1,
        opponentName: "Alice",
        matchHostPeerId: "peer-0",
        deckPayload: {
          player: { main_deck: [], sideboard: [], commander: [] },
          opponent: { main_deck: [], sideboard: [], commander: [] },
          ai_decks: [],
        },
        matchConfig: { match_type: "Bo3" },
        binding: {
          podId: "pod-1",
          matchId: "bo3-1",
          round: 1,
          sessionKey: "session",
          lease: "lease",
          nonce: "nonce",
          revision: 1,
          matchAuthoritySeat: 0,
        },
      };
      const adapter = { dispose() {} };
      useMultiplayerDraftStore.setState({ matchPairing, matchAdapter: adapter });

      // Reach-guards. `startMatch` returns `null` on `!matchPairing` one line
      // above the short-circuit, so without the first of these the row could
      // pass while measuring that early return instead; without the second it
      // would measure adapter construction.
      const before = useMultiplayerDraftStore.getState();
      expect(before.matchPairing).toBe(matchPairing);
      expect(before.matchAdapter).toBe(adapter);
      expect(before.sideboardPrompt).not.toBeNull();

      const gameId = await useMultiplayerDraftStore.getState().startMatch();

      const state = useMultiplayerDraftStore.getState();
      // REVERT-FAILING (measured): delete `if (matchAdapter) return gameId;`
      // from `startMatch` and this is the only red row in the whole client
      // suite — control falls into the HumanHost arm, tries to stand up a
      // second P2P host, and `startMatch` returns `null` out of its catch
      // instead of the id of the match already in progress.
      expect(gameId).toBe("draft-match-bo3-1");
      expect(state.matchAdapter).toBe(adapter);
      expect(state.sideboardPrompt).toBe(before.sideboardPrompt);
      expect(state.playDrawPrompt).toBeNull();
      expect(state.error).toBeNull();
    });
  });
});
